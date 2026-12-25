//! Asks macOS to install the camera extension that is inside of the application.
//!
//! Not run on this OS yet.

use crate::camera_identity as identity;
use crate::{BackendKind, Setup, VcamError};
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, define_class, msg_send};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString};
use objc2_system_extensions::{
    OSSystemExtensionManager, OSSystemExtensionProperties, OSSystemExtensionReplacementAction,
    OSSystemExtensionRequest, OSSystemExtensionRequestDelegate, OSSystemExtensionRequestResult,
};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// How far the installation is.
enum State {
    NotAsked,
    Asked,
    /// The user has to allow it in the system settings.
    WaitsForUser,
    Installed,
    AfterRestart,
    Refused(String),
}

static STATE: Mutex<State> = Mutex::new(State::NotAsked);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether this application has the extension inside.
fn is_bundled() -> bool {
    let Ok(program) = std::env::current_exe() else {
        return false;
    };
    // Rizzy Deck.app/Contents/MacOS/rizzy-deck
    let contents = program.parent().and_then(Path::parent);
    let name = format!("{}.systemextension", identity::EXTENSION);
    contents.is_some_and(|it| it.join("Library/SystemExtensions").join(name).is_dir())
}

define_class!(
    // SAFETY: NSObject has no requirements for subclasses, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "RizzyDeckCameraRequest"]
    struct Delegate;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the signatures are those of the protocol.
    unsafe impl OSSystemExtensionRequestDelegate for Delegate {
        #[unsafe(method(request:actionForReplacingExtension:withExtension:))]
        fn replace(
            &self,
            _request: &OSSystemExtensionRequest,
            old: &OSSystemExtensionProperties,
            new: &OSSystemExtensionProperties,
        ) -> OSSystemExtensionReplacementAction {
            // SAFETY: getters of valid objects.
            let (old, new) = unsafe { (old.bundleVersion(), new.bundleVersion()) };
            log::info!("replacing the camera extension {old} with {new}");
            OSSystemExtensionReplacementAction::Replace
        }

        #[unsafe(method(requestNeedsUserApproval:))]
        fn needs_approval(&self, _request: &OSSystemExtensionRequest) {
            *state() = State::WaitsForUser;
        }

        #[unsafe(method(request:didFinishWithResult:))]
        fn finished(
            &self,
            _request: &OSSystemExtensionRequest,
            result: OSSystemExtensionRequestResult,
        ) {
            *state() = match result {
                OSSystemExtensionRequestResult::WillCompleteAfterReboot => State::AfterRestart,
                _ => State::Installed,
            };
        }

        #[unsafe(method(request:didFailWithError:))]
        fn failed(&self, _request: &OSSystemExtensionRequest, error: &NSError) {
            let text = error.localizedDescription().to_string();
            log::warn!("the camera extension: error {}: {text}", error.code());
            *state() = State::Refused(identity::refusal(error.code(), &text));
        }
    }
);

impl Delegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

/// Makes macOS replace an installed extension that is not the one in this application. Once per run,
/// as neither changes while it runs. macOS compares the versions itself, and does nothing if they are
/// the same.
pub(super) fn update() {
    let is_first = matches!(*state(), State::NotAsked);
    if is_first {
        request();
    }
}

/// Asks macOS to install the extension or to replace an older one, unless that is under way.
pub(super) fn request() {
    if !is_bundled() {
        return;
    }
    {
        let mut state = state();
        if matches!(*state, State::Asked | State::WaitsForUser) {
            return;
        }
        *state = State::Asked;
    }
    let queue = DispatchQueue::new("rizzy-deck.camera-request", DispatchQueueAttr::SERIAL);
    let delegate = Delegate::new();
    // SAFETY: valid objects. The request only has a weak reference to the delegate, which is
    // therefore never freed; this happens once per attempt of the user.
    unsafe {
        let name = NSString::from_str(identity::EXTENSION);
        let request = OSSystemExtensionRequest::activationRequestForExtension_queue(&name, &queue);
        request.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        OSSystemExtensionManager::sharedManager().submitRequest(&request);
    }
    std::mem::forget(delegate);
}

/// Why our camera is not there.
pub(super) fn problem() -> VcamError {
    let (reason, summary) = if is_bundled() {
        match &*state() {
            State::NotAsked => (
                "its extension is not installed yet".to_owned(),
                "Start the virtual camera. macOS then asks whether Rizzy Deck may install it.",
            ),
            State::Asked | State::WaitsForUser => (
                "macOS waits for your permission to install it".to_owned(),
                "In System Settings, open General > Login Items & Extensions > Camera Extensions \
                 (before macOS 15: Privacy & Security), allow Rizzy Deck, and start the virtual \
                 camera again.",
            ),
            State::Installed => (
                "macOS has installed it and is about to start it".to_owned(),
                "Start the virtual camera again in a moment.",
            ),
            State::AfterRestart => (
                "macOS finishes the installation when it starts the next time".to_owned(),
                "Restart the Mac.",
            ),
            State::Refused(reason) => (reason.clone(), ""),
        }
    } else {
        let reason = "this build comes without the camera extension, which only a copy that is \
                      signed with a paid Apple developer account can have";
        (reason.to_owned(), "")
    };
    // Without steps to take, those for the camera of OBS are shown.
    let setup = (!summary.is_empty()).then(|| {
        Box::new(Setup {
            summary: summary.to_owned(),
            ..Setup::default()
        })
    });
    VcamError::Unavailable {
        backend: BackendKind::MacCamera,
        reason,
        setup,
    }
}
