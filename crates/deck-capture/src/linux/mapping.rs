//! Shared memory mapped into this process.

use rustix::fd::AsFd;
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use std::ffi::c_void;
use std::io;
use std::ptr::NonNull;

/// A mapping of a file descriptor, for memory that a device or another process writes.
pub(super) struct Mapping {
    address: NonNull<c_void>,
    len: usize,
}

// SAFETY: the mapping belongs to this value alone and is not tied to a thread.
unsafe impl Send for Mapping {}

impl Mapping {
    pub(super) fn new(fd: impl AsFd, offset: u64, len: usize) -> io::Result<Self> {
        // Some drivers refuse a mapping that is only readable.
        let access = ProtFlags::READ | ProtFlags::WRITE;
        // SAFETY: a new mapping at an address the kernel chooses cannot affect existing memory.
        let address = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                access,
                MapFlags::SHARED,
                fd,
                offset,
            )?
        };
        let address = NonNull::new(address).ok_or(io::ErrorKind::OutOfMemory)?;
        Ok(Self { address, len })
    }

    /// The contents.
    ///
    /// # Safety
    ///
    /// The other side must not write while the slice lives: call this between the messages that
    /// hand the memory over and back.
    pub(super) unsafe fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping is `len` bytes long and lives as long as `self`; the caller makes
        // sure that nobody writes.
        unsafe { std::slice::from_raw_parts(self.address.as_ptr().cast(), self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: made by `mmap` with this length, and no slice of it outlives `self`.
        let _ = unsafe { munmap(self.address.as_ptr(), self.len) };
    }
}
