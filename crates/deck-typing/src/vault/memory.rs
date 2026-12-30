//! Memory for secrets. All that is `unsafe` about it is here.

use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;
use std::sync::atomic::{Ordering, compiler_fence};

/// Something that has a value without content.
pub(crate) trait Blank: Sized {
    const BLANK: Self;
}

/// A value that the system never writes to the disk: not when memory is short, and not into a crash
/// dump. It is overwritten when it is [wiped](Self::wipe) and when it is dropped.
///
/// | System | Not swapped out | Not in dumps |
/// |---|---|---|
/// | Linux | `mlock` | `MADV_DONTDUMP` |
/// | Windows | `VirtualLock` | `WerRegisterExcludedMemoryBlock` (Windows 10 1703) |
/// | macOS | `mlock` | crash reports of macOS have no memory |
///
/// The pages belong to it alone. Hibernation does save locked memory, so whoever has one wipes it before
/// the computer sleeps.
pub(crate) struct Protected<T: Blank> {
    at: NonNull<T>,
}

// SAFETY: it owns the value, as a `Box` does.
unsafe impl<T: Blank + Send> Send for Protected<T> {}
// SAFETY: as above.
unsafe impl<T: Blank + Sync> Sync for Protected<T> {}

/// The system did not give such memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refused;

impl<T: Blank> Protected<T> {
    pub(crate) fn new() -> Result<Self, Refused> {
        // Pages are aligned to at least 4096 bytes everywhere.
        const { assert!(align_of::<T>() <= 4096 && size_of::<T>() > 0) };
        let at = pages::take(size_of::<T>()).ok_or(Refused)?.cast::<T>();
        // SAFETY: the pages are new, writable, aligned and large enough.
        unsafe { at.write(T::BLANK) };
        Ok(Self { at })
    }

    /// Overwrites everything.
    pub(crate) fn wipe(&mut self) {
        self.overwrite();
        // SAFETY: as in `new`. The value that was there has nothing to drop.
        unsafe { self.at.write(T::BLANK) };
    }

    /// Fills every byte with zeros, the ones between two fields too. The compiler may not leave it out.
    fn overwrite(&mut self) {
        const { assert!(!std::mem::needs_drop::<T>()) };
        let bytes = self.at.cast::<u8>();
        for index in 0..size_of::<T>() {
            // SAFETY: the pages are writable, ours alone, and at least as long as the value.
            unsafe { bytes.add(index).write_volatile(0) };
        }
        compiler_fence(Ordering::SeqCst);
    }

    /// Whether there is no byte left of anything.
    #[cfg(test)]
    pub(crate) fn is_blank(&mut self) -> bool {
        let bytes = self.at.cast::<u8>();
        // SAFETY: the pages came filled with zeros, and are at least as long as the value. All blank
        // values here are zeros.
        (0..size_of::<T>()).all(|index| unsafe { bytes.add(index).read_volatile() } == 0)
    }
}

impl<T: Blank> Deref for Protected<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: valid from `new` on, and borrowed as `self` is.
        unsafe { self.at.as_ref() }
    }
}

impl<T: Blank> DerefMut for Protected<T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as above.
        unsafe { self.at.as_mut() }
    }
}

impl<T: Blank> Drop for Protected<T> {
    fn drop(&mut self) {
        self.overwrite();
        // SAFETY: from `take` with the same size, and not used again.
        unsafe { pages::give_back(self.at.cast(), size_of::<T>()) };
    }
}

#[cfg(unix)]
mod pages {
    use std::ffi::c_void;
    use std::ptr::{NonNull, null_mut};

    /// Pages of zeros with room for so many bytes.
    pub(super) fn take(size: usize) -> Option<NonNull<c_void>> {
        // SAFETY: new private memory at a place of the kernel's choice. It is given back if it cannot
        // be protected.
        unsafe {
            let at = libc::mmap(
                null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            if at == libc::MAP_FAILED {
                return None;
            }
            if !protect(at, size) {
                libc::munmap(at, size);
                return None;
            }
            NonNull::new(at)
        }
    }

    /// # Safety
    ///
    /// The memory has to be mapped.
    unsafe fn protect(at: *mut c_void, size: usize) -> bool {
        // SAFETY: up to the caller. Neither changes the content.
        unsafe {
            #[cfg(target_os = "linux")]
            // Nor is it copied into a child that is about to run another program.
            for advice in [libc::MADV_DONTDUMP, libc::MADV_DONTFORK] {
                if libc::madvise(at, size, advice) != 0 {
                    return false;
                }
            }
            libc::mlock(at, size) == 0
        }
    }

    /// # Safety
    ///
    /// Both from [`take`], once.
    pub(super) unsafe fn give_back(at: NonNull<c_void>, size: usize) {
        // SAFETY: up to the caller. This also unlocks it.
        unsafe { libc::munmap(at.as_ptr(), size) };
    }
}

#[cfg(windows)]
mod pages {
    use std::ffi::c_void;
    use std::ptr::{NonNull, null};
    use windows_sys::Win32::System::ErrorReporting::{
        WerRegisterExcludedMemoryBlock, WerUnregisterExcludedMemoryBlock,
    };
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        VirtualLock,
    };

    /// Pages of zeros with room for so many bytes.
    pub(super) fn take(size: usize) -> Option<NonNull<c_void>> {
        // SAFETY: new memory at a place of the system's choice. It is given back if it cannot be
        // protected.
        unsafe {
            let at = VirtualAlloc(null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            let at = NonNull::new(at)?;
            let is_protected = VirtualLock(at.as_ptr(), size) != 0
                && u32::try_from(size)
                    .is_ok_and(|size| WerRegisterExcludedMemoryBlock(at.as_ptr(), size) >= 0);
            if !is_protected {
                VirtualFree(at.as_ptr(), 0, MEM_RELEASE);
                return None;
            }
            Some(at)
        }
    }

    /// # Safety
    ///
    /// Both from [`take`], once.
    pub(super) unsafe fn give_back(at: NonNull<c_void>, _size: usize) {
        // SAFETY: up to the caller. This also unlocks it.
        unsafe {
            WerUnregisterExcludedMemoryBlock(at.as_ptr());
            VirtualFree(at.as_ptr(), 0, MEM_RELEASE);
        }
    }
}

/// Lets this process lock more memory. By default that is a few pages, enough for one reader but not for one in
/// each of many tests at the same time.
#[cfg(all(test, windows))]
pub(crate) fn make_room_for_tests() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        const MIB: usize = 1024 * 1024;
        // SAFETY: the handle of this process is always valid, and nothing else is passed.
        let is_done = unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), 16 * MIB, 256 * MIB) };
        assert!(is_done != 0, "{}", std::io::Error::last_os_error());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Blank for [u8; 5000] {
        const BLANK: Self = [0; 5000];
    }

    #[test]
    fn it_is_blank_at_first_and_after_a_wipe() {
        let mut memory = Protected::<[u8; 5000]>::new().unwrap();
        assert!(memory.is_blank());
        memory[4999] = 7;
        assert!(!memory.is_blank());
        memory.wipe();
        assert!(memory.is_blank());
    }

    /// Reads what the kernel says about our own pages.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_kernel_keeps_it_off_the_disk() {
        let memory = Protected::<[u8; 5000]>::new().unwrap();
        let at = memory.at.as_ptr() as usize;
        let maps = std::fs::read_to_string("/proc/self/smaps").unwrap();
        let mut is_ours = false;
        let mut flags = Vec::new();
        for line in maps.lines() {
            let range = line.split(' ').next().and_then(|it| it.split_once('-'));
            let range = range.and_then(|(from, to)| {
                let number = |text| usize::from_str_radix(text, 16).ok();
                Some(number(from)?..number(to)?)
            });
            if let Some(range) = range {
                is_ours = range.contains(&at);
            } else if is_ours && let Some(found) = line.strip_prefix("VmFlags:") {
                flags = found.split_whitespace().collect();
            }
        }
        // Locked, left out of dumps, and not copied into children.
        for flag in ["lo", "dd", "dc"] {
            assert!(flags.contains(&flag), "{flag} is missing");
        }
    }
}
