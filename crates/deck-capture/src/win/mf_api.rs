//! The functions of Media Foundation, looked up at run time.
//!
//! A program that imports them does not start on the N editions of Windows, which come without the
//! libraries. Not run on this OS yet.

use crate::error::CaptureError;
use deck_core::platform::PlatformError;
use std::ffi::c_void;
use std::sync::OnceLock;
use windows::Win32::Foundation::E_UNEXPECTED;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSourceReader, MF_VERSION,
    MFSTARTUP_NOSOCKET,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{HRESULT, Interface, PCSTR, PCWSTR, Result, s, w};

type Object = *mut c_void;

type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type Shutdown = unsafe extern "system" fn() -> HRESULT;
type CreateAttributes = unsafe extern "system" fn(*mut Object, u32) -> HRESULT;
type CreateMediaType = unsafe extern "system" fn(*mut Object) -> HRESULT;
type EnumDeviceSources =
    unsafe extern "system" fn(Object, *mut *mut Option<IMFActivate>, *mut u32) -> HRESULT;
type CreateSourceReader = unsafe extern "system" fn(Object, Object, *mut Object) -> HRESULT;

/// All of them, or none is of use.
pub(super) struct Api {
    startup: Startup,
    shutdown: Shutdown,
    create_attributes: CreateAttributes,
    create_media_type: CreateMediaType,
    enum_device_sources: EnumDeviceSources,
    create_source_reader: CreateSourceReader,
}

/// Media Foundation, or the error that says how to get it. The libraries stay loaded.
pub(super) fn api() -> std::result::Result<&'static Api, CaptureError> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(Api::load).as_ref().ok_or_else(|| {
        PlatformError::unsupported(
            "capturing cameras",
            "this edition of Windows has no Media Foundation; install the Media Feature Pack under \
             Settings > System > Optional features and restart",
        )
        .into()
    })
}

type Function = unsafe extern "system" fn() -> isize;

fn function(library: PCWSTR, name: PCSTR) -> Option<Function> {
    // SAFETY: both are strings that end with a zero, and the libraries asked for here are system
    // libraries, which are safe to load.
    unsafe {
        let library = LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        GetProcAddress(library, name)
    }
}

/// A pointer that the system wrote, as the interface it is.
///
/// # Safety
///
/// `object` is null or an owned pointer to a `T`.
unsafe fn owned<T: Interface>(object: Object) -> Result<T> {
    if object.is_null() {
        return Err(E_UNEXPECTED.into());
    }
    // SAFETY: not null, and otherwise as the caller promised.
    Ok(unsafe { T::from_raw(object) })
}

impl Api {
    fn load() -> Option<Self> {
        let platform = w!("mfplat.dll");
        let startup = function(platform, s!("MFStartup"))?;
        let shutdown = function(platform, s!("MFShutdown"))?;
        let create_attributes = function(platform, s!("MFCreateAttributes"))?;
        let create_media_type = function(platform, s!("MFCreateMediaType"))?;
        let enum_device_sources = function(w!("mf.dll"), s!("MFEnumDeviceSources"))?;
        let create_source_reader = function(
            w!("mfreadwrite.dll"),
            s!("MFCreateSourceReaderFromMediaSource"),
        )?;
        // SAFETY: function pointers become function pointers, with the types of the documentation.
        // An interface argument is a pointer, and `Option` of an interface has its layout.
        unsafe {
            Some(Self {
                startup: std::mem::transmute::<Function, Startup>(startup),
                shutdown: std::mem::transmute::<Function, Shutdown>(shutdown),
                create_attributes: std::mem::transmute::<Function, CreateAttributes>(
                    create_attributes,
                ),
                create_media_type: std::mem::transmute::<Function, CreateMediaType>(
                    create_media_type,
                ),
                enum_device_sources: std::mem::transmute::<Function, EnumDeviceSources>(
                    enum_device_sources,
                ),
                create_source_reader: std::mem::transmute::<Function, CreateSourceReader>(
                    create_source_reader,
                ),
            })
        }
    }

    /// Starts Media Foundation. Every success needs one [`shut_down`](Self::shut_down).
    pub(super) fn start(&self) -> Result<()> {
        // SAFETY: no pointers.
        unsafe { (self.startup)(MF_VERSION, MFSTARTUP_NOSOCKET) }.ok()
    }

    /// Ends what one [`start`](Self::start) began, after everything made since then was dropped.
    pub(super) fn shut_down(&self) {
        // SAFETY: no pointers.
        let _ = unsafe { (self.shutdown)() };
    }

    pub(super) fn attributes(&self, size: u32) -> Result<IMFAttributes> {
        let mut object = std::ptr::null_mut();
        // SAFETY: on success, an owned interface of this type is written to the local variable.
        unsafe {
            (self.create_attributes)(&mut object, size).ok()?;
            owned(object)
        }
    }

    pub(super) fn media_type(&self) -> Result<IMFMediaType> {
        let mut object = std::ptr::null_mut();
        // SAFETY: see `attributes`.
        unsafe {
            (self.create_media_type)(&mut object).ok()?;
            owned(object)
        }
    }

    /// The devices that `filter` lets through: an array of the system's, and its length. The
    /// caller takes the interfaces out and frees it with `CoTaskMemFree`.
    pub(super) fn device_sources(
        &self,
        filter: &IMFAttributes,
    ) -> Result<(*mut Option<IMFActivate>, u32)> {
        let mut array = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: `filter` is valid for the call, and the results have valid places.
        unsafe { (self.enum_device_sources)(filter.as_raw(), &mut array, &mut count) }.ok()?;
        Ok((array, count))
    }

    pub(super) fn source_reader(
        &self,
        source: &IMFMediaSource,
        options: &IMFAttributes,
    ) -> Result<IMFSourceReader> {
        let mut object = std::ptr::null_mut();
        // SAFETY: the arguments are valid for the call; for the result see `attributes`.
        unsafe {
            (self.create_source_reader)(source.as_raw(), options.as_raw(), &mut object).ok()?;
            owned(object)
        }
    }
}
