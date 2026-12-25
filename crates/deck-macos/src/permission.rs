//! What the user has to allow.

/// Something that macOS lets a program do only after the user has agreed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    /// Recording from microphones and other inputs, virtual ones included.
    Microphone,
    /// Pictures from cameras.
    Camera,
    /// Pictures of displays and windows, and the names of the windows.
    ScreenRecording,
    /// Recording what other applications play.
    SystemAudio,
    /// Sending keys and clicks to other applications, and the titles of their windows.
    Accessibility,
    /// Seeing keys that are pressed in other applications.
    InputMonitoring,
}

/// Whether the user has agreed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// They have, or this system does not ask.
    Granted,
    /// Nobody has asked them yet.
    NotAsked,
    /// They have not. For the screen, the keyboard and Accessibility this also stands for
    /// [`Self::NotAsked`], which macOS does not tell apart.
    Denied,
    /// macOS does not say. What follows from trying is the only answer.
    Unknown,
}

impl Permission {
    /// Every permission there is.
    pub const ALL: [Self; 6] = [
        Self::Microphone,
        Self::Camera,
        Self::ScreenRecording,
        Self::SystemAudio,
        Self::Accessibility,
        Self::InputMonitoring,
    ];

    /// The name of its page under Privacy & Security in System Settings.
    pub const fn page(self) -> &'static str {
        match self {
            Self::Microphone => "Microphone",
            Self::Camera => "Camera",
            // Named "Screen Recording" before macOS 15.
            Self::ScreenRecording | Self::SystemAudio => "Screen & System Audio Recording",
            Self::Accessibility => "Accessibility",
            Self::InputMonitoring => "Input Monitoring",
        }
    }

    /// The address that opens this page.
    pub const fn address(self) -> &'static str {
        match self {
            Self::Microphone => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
            }
            Self::Camera => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera"
            }
            Self::ScreenRecording | Self::SystemAudio => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Self::InputMonitoring => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
            }
        }
    }

    /// What to do in System Settings, as a sentence without its period.
    pub fn advice(self) -> String {
        format!(
            "allow it in System Settings > Privacy & Security > {}",
            self.page()
        )
    }

    /// The permission whose page a text such as [`Self::advice`] sends the user to, for a button
    /// next to the text.
    pub fn mentioned_in(text: &str) -> Option<Self> {
        let (_, path) = text.split_once("System Settings")?;
        let (_, page) = path.split_once("Privacy & Security")?;
        let page = page.trim_start_matches([' ', ',', '>']);
        // The name of this page before macOS 15.
        if page.starts_with("Screen Recording") {
            return Some(Self::ScreenRecording);
        }
        let mut all = Self::ALL.into_iter();
        all.find(|permission| page.starts_with(permission.page()))
    }

    /// The entry in `Info.plist` without which macOS ends a program that asks.
    pub const fn description_key(self) -> Option<&'static str> {
        match self {
            Self::Microphone => Some("NSMicrophoneUsageDescription"),
            Self::Camera => Some("NSCameraUsageDescription"),
            Self::SystemAudio => Some("NSAudioCaptureUsageDescription"),
            Self::ScreenRecording | Self::Accessibility | Self::InputMonitoring => None,
        }
    }

    /// Whether the user has agreed. Quick, and shows nothing. Other systems than macOS have no such
    /// permissions, so there it is [`Access::Granted`].
    pub fn access(self) -> Access {
        platform::access(self)
    }

    /// Asks the user, who sees the question once per program; after that this does nothing but
    /// enter the program in the list in System Settings. Returns at once: look at
    /// [`Self::access`] for the answer.
    ///
    /// The answer about the screen counts from the next start of the program on, in general. An
    /// error is a sentence about what this build lacks.
    pub fn request(self) -> Result<(), String> {
        platform::request(self)
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::{Access, Permission};

    pub fn access(_: Permission) -> Access {
        Access::Granted
    }

    pub fn request(_: Permission) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{Access, Permission};
    use block2::{DynBlock, RcBlock};
    use objc2::runtime::Bool;
    use objc2_av_foundation::{
        AVAuthorizationStatus, AVCaptureDevice, AVMediaType, AVMediaTypeAudio, AVMediaTypeVideo,
    };
    use objc2_core_foundation::{CFDictionary, CFString};
    use objc2_core_graphics::{
        CGPreflightListenEventAccess, CGPreflightPostEventAccess, CGPreflightScreenCaptureAccess,
        CGRequestListenEventAccess, CGRequestPostEventAccess, CGRequestScreenCaptureAccess,
    };
    use objc2_foundation::{NSBundle, NSString};
    use std::ffi::{CStr, c_int, c_void};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU8, Ordering};

    pub fn access(permission: Permission) -> Access {
        let known = |granted| match granted {
            true => Access::Granted,
            false => Access::Denied,
        };
        match permission {
            Permission::Microphone | Permission::Camera => media_access(permission),
            Permission::ScreenRecording => known(CGPreflightScreenCaptureAccess()),
            Permission::Accessibility => known(CGPreflightPostEventAccess()),
            Permission::InputMonitoring => known(CGPreflightListenEventAccess()),
            Permission::SystemAudio => Tcc::get().map_or(Access::Unknown, Tcc::access),
        }
    }

    pub fn request(permission: Permission) -> Result<(), String> {
        if let Some(key) = permission.description_key() {
            require_description(key)?;
            // Whoever waits for the answer comes here again and again, and the question stays on
            // the screen until it is answered.
            static ASKED: AtomicU8 = AtomicU8::new(0);
            let bit = 1 << permission as u8;
            if ASKED.fetch_or(bit, Ordering::Relaxed) & bit != 0 {
                return Ok(());
            }
        }
        match permission {
            Permission::Microphone | Permission::Camera => {
                if let Some(kind) = media_type(permission) {
                    let handler = RcBlock::new(|_: Bool| {});
                    // SAFETY: a valid media type and a handler of the right signature.
                    unsafe {
                        AVCaptureDevice::requestAccessForMediaType_completionHandler(
                            kind, &handler,
                        );
                    }
                }
            }
            Permission::ScreenRecording => drop(CGRequestScreenCaptureAccess()),
            Permission::Accessibility => drop(CGRequestPostEventAccess()),
            Permission::InputMonitoring => drop(CGRequestListenEventAccess()),
            // Without the function macOS asks by itself when the first tap is read.
            Permission::SystemAudio => {
                if let Some(tcc) = Tcc::get() {
                    tcc.request();
                }
            }
        }
        Ok(())
    }

    /// macOS would end the process if the entry were missing. A program without any `Info.plist`
    /// is asked for in the name of the terminal it was started from, which has the entry.
    fn require_description(key: &str) -> Result<(), String> {
        let bundle = NSBundle::mainBundle();
        let is_missing = bundle
            .objectForInfoDictionaryKey(&NSString::from_str(key))
            .is_none();
        if bundle.bundleIdentifier().is_some() && is_missing {
            return Err(format!(
                "this build has no {key} in its Info.plist, so macOS does not let it ask; build it \
                 with scripts/bundle-macos.sh"
            ));
        }
        Ok(())
    }

    fn media_type(permission: Permission) -> Option<&'static AVMediaType> {
        // SAFETY: constants of the framework.
        unsafe {
            match permission {
                Permission::Microphone => AVMediaTypeAudio,
                _ => AVMediaTypeVideo,
            }
        }
    }

    fn media_access(permission: Permission) -> Access {
        let Some(kind) = media_type(permission) else {
            return Access::Unknown;
        };
        // SAFETY: a valid media type.
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(kind) } {
            AVAuthorizationStatus::Authorized => Access::Granted,
            AVAuthorizationStatus::NotDetermined => Access::NotAsked,
            _ => Access::Denied,
        }
    }

    type Preflight = unsafe extern "C" fn(&CFString, Option<&CFDictionary>) -> c_int;
    type Request =
        unsafe extern "C" fn(&CFString, Option<&CFDictionary>, &DynBlock<dyn Fn(Bool)>) -> ();

    /// The part of macOS that keeps the permissions.
    ///
    /// There is no public function that tells whether recording other applications is allowed: a
    /// tap without the permission delivers silence. These two are not documented, so they are looked
    /// up at run time, and nothing depends on finding them.
    struct Tcc {
        preflight: Preflight,
        request: Request,
    }

    impl Tcc {
        fn get() -> Option<&'static Self> {
            static TCC: OnceLock<Option<Tcc>> = OnceLock::new();
            TCC.get_or_init(Self::load).as_ref()
        }

        fn load() -> Option<Self> {
            const PATH: &CStr = c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC";
            // SAFETY: valid strings. The library is part of macOS and never unloaded. The two
            // functions have had these signatures since taps exist.
            unsafe {
                let library = libc::dlopen(PATH.as_ptr(), libc::RTLD_NOW);
                if library.is_null() {
                    log::debug!("the permission for system audio cannot be looked up");
                    return None;
                }
                let find = |name: &CStr| {
                    let found = libc::dlsym(library, name.as_ptr());
                    (!found.is_null()).then_some(found)
                };
                let preflight = find(c"TCCAccessPreflight")?;
                let request = find(c"TCCAccessRequest")?;
                Some(Self {
                    preflight: std::mem::transmute::<*mut c_void, Preflight>(preflight),
                    request: std::mem::transmute::<*mut c_void, Request>(request),
                })
            }
        }

        fn service() -> objc2_core_foundation::CFRetained<CFString> {
            CFString::from_static_str("kTCCServiceAudioCapture")
        }

        fn access(&self) -> Access {
            // SAFETY: the signature is that of the function; no options are allowed.
            match unsafe { (self.preflight)(&Self::service(), None) } {
                0 => Access::Granted,
                1 => Access::Denied,
                2 => Access::NotAsked,
                _ => Access::Unknown,
            }
        }

        fn request(&self) {
            let handler = RcBlock::new(|_: Bool| {});
            // SAFETY: as above. The function copies the block.
            unsafe { (self.request)(&Self::service(), None, &handler) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_advice_leads_to_the_page() {
        for permission in Permission::ALL {
            let found = Permission::mentioned_in(&permission.advice()).unwrap();
            assert_eq!(found.address(), permission.address(), "{permission:?}");
        }
        let of = Permission::mentioned_in;
        assert_eq!(
            of("Open System Settings, Privacy & Security, Input Monitoring, and turn it on"),
            Some(Permission::InputMonitoring)
        );
        assert_eq!(
            of("in System Settings > Privacy & Security > Screen Recording, then restart"),
            Some(Permission::ScreenRecording)
        );
        // Windows has settings of nearly the same name.
        assert_eq!(of("in Settings, Privacy & security, Microphone"), None);
        assert_eq!(of("plug it in"), None);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn other_systems_do_not_ask() {
        for permission in Permission::ALL {
            assert_eq!(permission.access(), Access::Granted);
            assert_eq!(permission.request(), Ok(()));
        }
    }
}
