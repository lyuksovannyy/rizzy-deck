//! The COM server of the Windows 11 camera, `rizzy_deck_camera_source.dll`. An installer puts it
//! next to the program and registers it with `regsvr32`. On other systems it is empty.
//!
//! See `deck_vcam::media_source`. Not run on this OS yet.

#[cfg(windows)]
mod exports {
    use deck_vcam::media_source;
    use std::ffi::c_void;
    use windows_core::{GUID, HRESULT};

    /// # Safety
    ///
    /// Called by COM, which passes valid pointers.
    #[unsafe(no_mangle)]
    unsafe extern "system" fn DllGetClassObject(
        clsid: *const GUID,
        iid: *const GUID,
        object: *mut *mut c_void,
    ) -> HRESULT {
        // SAFETY: the same contract.
        unsafe { media_source::get_class_object(clsid, iid, object) }
    }

    /// Never: a delivery thread may still be on its way out.
    #[unsafe(no_mangle)]
    extern "system" fn DllCanUnloadNow() -> HRESULT {
        // S_FALSE
        HRESULT(1)
    }

    #[unsafe(no_mangle)]
    extern "system" fn DllRegisterServer() -> HRESULT {
        media_source::register()
    }

    #[unsafe(no_mangle)]
    extern "system" fn DllUnregisterServer() -> HRESULT {
        media_source::unregister()
    }
}
