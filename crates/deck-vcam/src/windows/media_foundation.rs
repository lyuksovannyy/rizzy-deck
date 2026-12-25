//! The app's side of the Windows 11 virtual camera: registers it with the system for as long as it
//! is open, and passes frames to the media source (`media_source`) in the camera service.
//!
//! Every function of Media Foundation is looked up at run time. A program that imports one does not
//! start on the N editions of Windows, which come without the libraries.

use super::mapping::Mapping;
use super::{TimerPrecision, component, registry};
use crate::backend::{Negotiated, Output};
use crate::shared_memory::{FrameChannel, ReadWatch};
use crate::{BackendKind, CameraDevice, OutputFormat, Setup, VcamConfig, VcamError};
use deck_core::platform::PlatformError;
use std::ffi::c_void;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Media::MediaFoundation::{
    IMFAsyncCallback, IMFVirtualCamera, MF_VERSION, MFSTARTUP_FULL, MFVirtualCameraAccess,
    MFVirtualCameraAccess_CurrentUser, MFVirtualCameraLifetime, MFVirtualCameraLifetime_Session,
    MFVirtualCameraType, MFVirtualCameraType_SoftwareCameraSource,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{GUID, HRESULT, HSTRING, Interface, PCSTR, PCWSTR, s, w};

/// How often to look whether the camera service wants frames.
const ATTACH_INTERVAL: Duration = Duration::from_millis(100);

/// `MFCreateVirtualCamera`, only in Windows 11.
type Create = unsafe extern "system" fn(
    MFVirtualCameraType,
    MFVirtualCameraLifetime,
    MFVirtualCameraAccess,
    PCWSTR,
    PCWSTR,
    *const GUID,
    u32,
    *mut *mut c_void,
) -> HRESULT;
type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type Shutdown = unsafe extern "system" fn() -> HRESULT;

/// A function of a system library, if this Windows has it.
fn function(library: PCWSTR, name: PCSTR) -> Option<unsafe extern "system" fn() -> isize> {
    // SAFETY: both are strings that end with a zero, and the libraries asked for here are system
    // libraries, which are safe to load. They stay loaded.
    unsafe {
        let library = LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        GetProcAddress(library, name)
    }
}

fn create_function() -> Option<Create> {
    let create = function(w!("mfsensorgroup.dll"), s!("MFCreateVirtualCamera"))?;
    // SAFETY: the function has this type since it exists.
    Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Create>(create) })
}

/// `MFStartup` and `MFShutdown`.
fn runtime_functions() -> Option<(Startup, Shutdown)> {
    let startup = function(w!("mfplat.dll"), s!("MFStartup"))?;
    let shutdown = function(w!("mfplat.dll"), s!("MFShutdown"))?;
    // SAFETY: the types are those of the documentation.
    Some(unsafe {
        (
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Startup>(startup),
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Shutdown>(shutdown),
        )
    })
}

/// Whether Windows can do it, and the media source is registered.
pub(super) fn check() -> Result<(), VcamError> {
    if runtime_functions().is_none() {
        return Err(PlatformError::unsupported(
            "the Media Foundation virtual camera",
            "this edition of Windows has no Media Foundation; install the Media Feature Pack under \
             Settings > System > Optional features and restart, or use the camera of OBS Studio",
        )
        .into());
    }
    if create_function().is_none() {
        return Err(PlatformError::unsupported(
            "the Media Foundation virtual camera",
            "it needs Windows 11; on Windows 10, install OBS Studio and use its virtual camera",
        )
        .into());
    }
    match registry::registered_dll(component::CLSID_TEXT) {
        Some(dll) if dll.exists() => Ok(()),
        Some(dll) => Err(unavailable(format!(
            "the camera component is registered, but {} is missing",
            dll.display()
        ))),
        None if component().is_some() => Err(unavailable("the camera component is not registered")),
        None => Err(unavailable(format!(
            "this build does not include the camera component, {} next to the program",
            component::DLL_NAME
        ))),
    }
}

/// The DLL to register, if there is one and what is registered does not work.
pub(crate) fn unregistered_component() -> Option<PathBuf> {
    let is_registered = registry::registered_dll(component::CLSID_TEXT)
        .is_some_and(|registered| registered.exists());
    (!is_registered).then(component).flatten()
}

/// The DLL that came with this program, if it did.
fn component() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dll = exe.parent()?.join(component::DLL_NAME);
    dll.is_file().then_some(dll)
}

/// The error with the way to register the component, if there is one to register.
fn unavailable(reason: impl Into<String>) -> VcamError {
    let setup = component().map(|dll| {
        Box::new(Setup {
            summary:
                "Register it in a terminal that runs as administrator. The file must be where \
                      all users can read it, such as below C:\\Program Files, because the camera \
                      service of Windows loads it:"
                    .to_owned(),
            commands: vec![format!("regsvr32 \"{}\"", dll.display())],
            files: Vec::new(),
        })
    });
    VcamError::Unavailable {
        backend: BackendKind::MediaFoundation,
        reason: reason.into(),
        setup,
    }
}

/// COM and Media Foundation, started for this thread.
struct Runtime(Shutdown);

impl Runtime {
    fn start() -> windows::core::Result<Self> {
        let (startup, shutdown) = runtime_functions().ok_or(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_NOTIMPL,
        ))?;
        // SAFETY: balanced in `drop`, on the same thread, because the value never leaves it.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(error) = startup(MF_VERSION, MFSTARTUP_FULL).ok() {
                CoUninitialize();
                return Err(error);
            }
        }
        Ok(Self(shutdown))
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: see `start`.
        unsafe {
            let _ = (self.0)();
            CoUninitialize();
        }
    }
}

/// The connection to the media source while a program watches.
struct Attached {
    channel: FrameChannel,
    /// What `channel` points into.
    _memory: Mapping,
}

pub(super) struct MediaFoundation {
    camera: IMFVirtualCamera,
    device: CameraDevice,
    config: Negotiated,
    attached: Option<Attached>,
    watch: ReadWatch,
    looked: Option<Instant>,
    _precision: TimerPrecision,
    // Last, so that everything else is released before COM ends.
    _runtime: Runtime,
}

impl MediaFoundation {
    pub fn open(config: &VcamConfig) -> Result<Self, VcamError> {
        check()?;
        if !FrameChannel::fits(config.width, config.height) {
            return Err(VcamError::BadConfig(format!(
                "the Windows camera cannot have {}x{}, at most as many pixels as 3840x2160",
                config.width, config.height
            )));
        }
        let failed = |error: windows::core::Error| {
            if error.code() == E_ACCESSDENIED {
                return unavailable(
                    "Windows refused the camera: either cameras are switched off in the privacy \
                     settings, or its service cannot read the camera component",
                );
            }
            VcamError::backend("cannot make the Windows camera", error)
        };
        let runtime = Runtime::start().map_err(failed)?;
        let camera = Self::create(config).map_err(failed)?;
        Ok(Self {
            camera,
            device: CameraDevice {
                name: config.name.clone(),
                path: PathBuf::new(),
                free: None,
                exclusive_caps: None,
            },
            config: Negotiated {
                format: OutputFormat::Nv12,
                width: config.width,
                height: config.height,
                fps: config.fps,
            },
            attached: None,
            watch: ReadWatch::default(),
            looked: None,
            _precision: TimerPrecision::new(),
            _runtime: runtime,
        })
    }

    fn create(config: &VcamConfig) -> windows::core::Result<IMFVirtualCamera> {
        let create = create_function().ok_or(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_NOTIMPL,
        ))?;
        let name = HSTRING::from(&config.name);
        let clsid = HSTRING::from(component::CLSID_TEXT);
        // SAFETY: the strings are valid for the calls, and on success the pointer is an owned
        // interface. Without categories the camera gets all that programs look into.
        unsafe {
            let mut camera = std::ptr::null_mut();
            create(
                MFVirtualCameraType_SoftwareCameraSource,
                // Gone when this program is, even if it crashes.
                MFVirtualCameraLifetime_Session,
                MFVirtualCameraAccess_CurrentUser,
                PCWSTR(name.as_ptr()),
                PCWSTR(clsid.as_ptr()),
                std::ptr::null(),
                0,
                &mut camera,
            )
            .ok()?;
            let camera = IMFVirtualCamera::from_raw(camera);
            // Attributes of the camera arrive at the media source.
            let size = u64::from(config.width) << 32 | u64::from(config.height);
            camera.SetUINT64(&component::ATTRIBUTE_SIZE, size)?;
            camera.SetUINT32(&component::ATTRIBUTE_FPS, config.fps)?;
            if let Err(error) = camera.Start(None::<&IMFAsyncCallback>) {
                let _ = camera.Shutdown();
                return Err(error);
            }
            Ok(camera)
        }
    }

    /// Follows the media source coming and going with the programs that watch.
    fn look(&mut self, now: Instant) {
        if let Some(attached) = &self.attached {
            if !self.watch.update(attached.channel.reads(), now) {
                // Letting go frees the memory if the source is gone; when it comes back, there is
                // new one.
                self.attached = None;
            }
            return;
        }
        if self
            .looked
            .is_some_and(|looked| now - looked < ATTACH_INTERVAL)
        {
            return;
        }
        self.looked = Some(now);
        // An error means that there is no source now.
        if let Ok(memory) = Mapping::open(component::CHANNEL_NAME, FrameChannel::SIZE) {
            // SAFETY: the mapping has the size asked for, is aligned to 64 KiB, and lives in the
            // same value as the channel.
            let channel = unsafe { FrameChannel::new(memory.base()) };
            // A paused source still has the memory, but nobody watches.
            if self.watch.update(channel.reads(), now) {
                self.attached = Some(Attached {
                    channel,
                    _memory: memory,
                });
            }
        }
    }
}

impl Output for MediaFoundation {
    fn kind(&self) -> BackendKind {
        BackendKind::MediaFoundation
    }

    fn device(&self) -> CameraDevice {
        self.device.clone()
    }

    fn negotiated(&self) -> Negotiated {
        let requested = self
            .attached
            .as_ref()
            .and_then(|attached| attached.channel.requested());
        match requested {
            Some((width, height, fps)) => Negotiated {
                format: OutputFormat::Nv12,
                width,
                height,
                fps,
            },
            None => self.config,
        }
    }

    fn consumers(&mut self) -> Result<Option<u32>, VcamError> {
        self.look(Instant::now());
        // The camera service reads once for all programs.
        Ok(Some(u32::from(self.attached.is_some())))
    }

    fn write(&mut self, data: &[u8], made_for: Negotiated) -> Result<(), VcamError> {
        // The channel stores the size with the frame. If the source has asked for another one since
        // then, it ignores this frame, and the next one will be right.
        if let Some(attached) = &self.attached {
            attached
                .channel
                .write(made_for.width, made_for.height, data);
        }
        Ok(())
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        // SAFETY: the camera was started, and is not used afterwards.
        unsafe {
            if let Err(error) = self.camera.Remove() {
                log::warn!("the Windows camera cannot be removed: {error}");
            }
            let _ = self.camera.Shutdown();
        }
    }
}
