//! Finds code of Discord in memory.
//!
//! Discord's binaries have no symbols, so functions are found by the machine code they start
//! with. A pattern has to occur exactly once, and patterns contain the offsets of the fields that
//! are used later, so another version of Discord does not match instead of being misread.

use std::ffi::{CStr, c_void};

/// A program or library in this process.
pub struct Image {
    /// Path; empty for the main program.
    pub name: String,
    pub code: Vec<&'static [u8]>,
    pub constants: Vec<&'static [u8]>,
}

unsafe extern "C" fn collect(
    info: *mut libc::dl_phdr_info,
    _size: usize,
    list: *mut c_void,
) -> libc::c_int {
    // SAFETY: the loader passes a valid description, and `list` is the vector in `images`. Loaded
    // segments stay mapped: neither Discord nor its media engine is ever unloaded, and only
    // those two are kept.
    unsafe {
        let info = &*info;
        let name = if info.dlpi_name.is_null() {
            String::new()
        } else {
            CStr::from_ptr(info.dlpi_name)
                .to_string_lossy()
                .into_owned()
        };
        if !name.is_empty() && !name.contains(MEDIA_CORE) {
            return 0;
        }
        let mut image = Image {
            name,
            code: Vec::new(),
            constants: Vec::new(),
        };
        for i in 0..usize::from(info.dlpi_phnum) {
            let segment = &*info.dlpi_phdr.add(i);
            if segment.p_type != libc::PT_LOAD || segment.p_flags & libc::PF_R == 0 {
                continue;
            }
            let start = (info.dlpi_addr as usize).wrapping_add(segment.p_vaddr as usize);
            let bytes = std::slice::from_raw_parts(start as *const u8, segment.p_filesz as usize);
            if segment.p_flags & libc::PF_X != 0 {
                image.code.push(bytes);
            } else if segment.p_flags & libc::PF_W == 0 {
                image.constants.push(bytes);
            }
        }
        (*list.cast::<Vec<Image>>()).push(image);
    }
    0
}

pub const MEDIA_CORE: &str = "libdiscord_media_core.so";

fn images() -> Vec<Image> {
    let mut list: Vec<Image> = Vec::new();
    // SAFETY: `collect` gets the vector it expects, during the call.
    unsafe { libc::dl_iterate_phdr(Some(collect), (&raw mut list).cast()) };
    list
}

/// The program itself.
pub fn main_image() -> Option<Image> {
    images().into_iter().find(|i| i.name.is_empty())
}

/// Discord's media engine, if it is loaded.
pub fn media_core() -> Option<Image> {
    images().into_iter().find(|i| i.name.contains(MEDIA_CORE))
}

/// Offset of the first `needle` in `code`.
pub fn find(code: &[u8], needle: &[u8]) -> Option<usize> {
    // SAFETY: both pointers come with the length of their slice.
    let hit = unsafe {
        libc::memmem(
            code.as_ptr().cast(),
            code.len(),
            needle.as_ptr().cast(),
            needle.len(),
        )
    };
    (!hit.is_null()).then(|| hit as usize - code.as_ptr() as usize)
}

/// Offset of `needle` in `code`, only if it occurs exactly once.
pub fn find_once(code: &[u8], needle: &[u8]) -> Option<usize> {
    let first = find(code, needle)?;
    find(&code[first + 1..], needle).is_none().then_some(first)
}

/// Applies the 32-bit relative address at `at` in `code`, counted from behind it.
pub fn relative(code: &[u8], at: usize) -> Option<usize> {
    let offset = i32::from_le_bytes(code.get(at..at + 4)?.try_into().ok()?);
    (at + 4).checked_add_signed(offset as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_what_is_unique() {
        let code = b"..abc...abd..";
        assert_eq!(find(code, b"ab"), Some(2));
        assert_eq!(find_once(code, b"ab"), None);
        assert_eq!(find_once(code, b"abd"), Some(8));
        assert_eq!(find_once(code, b"x"), None);
        assert_eq!(relative(&[9, 0xFD, 0xFF, 0xFF, 0xFF], 1), Some(2));
        assert_eq!(relative(&[1, 2], 0), None);
    }

    #[test]
    fn sees_the_running_program() {
        let here = sees_the_running_program as *const () as *const u8;
        let main = main_image().unwrap();
        assert!(main.code.iter().any(|c| c.as_ptr_range().contains(&here)));
        assert!(!main.constants.is_empty());
    }
}
