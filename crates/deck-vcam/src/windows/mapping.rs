//! Named shared memory.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows::core::{PCWSTR, Result};

/// Shared memory, mapped for reading and writing until it is dropped.
pub(super) struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

impl Mapping {
    /// Makes new shared memory, filled with zeros. `None` if the name is taken.
    pub fn create(name: PCWSTR, size: usize) -> Result<Option<Self>> {
        let (mapping, existed) = Self::create_with(name, size, None)?;
        Ok((!existed).then_some(mapping))
    }

    /// Makes shared memory that programs of the logged-in user may write to, or opens what is there.
    ///
    /// The access list: everything for the system, its camera service (local service) and
    /// administrators, reading and writing for whoever sits at the computer.
    #[cfg(feature = "camera-source")]
    pub fn create_for_users(name: PCWSTR, size: usize) -> Result<Self> {
        use windows::Win32::Foundation::{HLOCAL, LocalFree};
        use windows::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows::Win32::Security::PSECURITY_DESCRIPTOR;
        use windows::core::w;

        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the string is valid, and the result is freed below.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;BA)(A;;GRGW;;;IU)"),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let result = Self::create_with(name, size, Some(&attributes));
        // SAFETY: allocated by the conversion, which wants it freed this way; no longer used.
        unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
        Ok(result?.0)
    }

    fn create_with(
        name: PCWSTR,
        size: usize,
        attributes: Option<&SECURITY_ATTRIBUTES>,
    ) -> Result<(Self, bool)> {
        let size = size as u64;
        // SAFETY: the name and the attributes are valid for the call. The last error is read at
        // once, because success with an existing object is only told there.
        let (handle, existed) = unsafe {
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                attributes.map(std::ptr::from_ref),
                PAGE_READWRITE,
                (size >> 32) as u32,
                size as u32,
                name,
            )?;
            (handle, GetLastError() == ERROR_ALREADY_EXISTS)
        };
        Ok((Self::map(handle, size as usize)?, existed))
    }

    /// Opens shared memory that another process made, of at least this size.
    pub fn open(name: PCWSTR, size: usize) -> Result<Self> {
        // SAFETY: the name is valid for the call.
        let handle = unsafe { OpenFileMappingW((FILE_MAP_READ | FILE_MAP_WRITE).0, false, name) }?;
        Self::map(handle, size)
    }

    /// Whether something has this name.
    pub fn exists(name: PCWSTR) -> bool {
        // SAFETY: the name is valid for the call, and the handle is closed.
        unsafe {
            match OpenFileMappingW(FILE_MAP_READ.0, false, name) {
                Ok(handle) => {
                    let _ = CloseHandle(handle);
                    true
                }
                Err(_) => false,
            }
        }
    }

    /// Takes ownership of the handle.
    fn map(handle: HANDLE, size: usize) -> Result<Self> {
        // SAFETY: a handle of a mapping. Asking for more than it has fails.
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, size) };
        if view.Value.is_null() {
            let error = windows::core::Error::from_thread();
            // SAFETY: ours, and not used again.
            let _ = unsafe { CloseHandle(handle) };
            return Err(error);
        }
        Ok(Self { handle, view })
    }

    /// The first byte, aligned to 64 KiB.
    pub fn base(&self) -> *mut u8 {
        self.view.Value.cast()
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: mapped and opened by this value, and not used after it.
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}
