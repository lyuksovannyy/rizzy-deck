//! The pretended pointer of radial menus.

use crate::services::radial::RadialSystem;
use crate::services::state::lock;
use deck_core::flume::Receiver;
use deck_radial::capture::fake::{FakeCapture, FakePointer};
use deck_radial::{CaptureOptions, Located};
use std::sync::{Arc, Mutex};

/// The pointer of radial menus. No device is opened for it. Clones share it.
#[derive(Clone, Default)]
pub struct FakeRadial(Arc<Mutex<FakeRadialState>>);

#[derive(Default)]
struct FakeRadialState {
    pointer: Option<FakePointer>,
    options: Vec<CaptureOptions>,
    at: Option<Located>,
    held: Option<Receiver<()>>,
}

impl FakeRadial {
    /// The mouse. `None` until the service has opened a capture, which it does once there is a
    /// menu.
    pub fn pointer(&self) -> Option<FakePointer> {
        lock(&self.0).pointer.clone()
    }

    /// What each capture so far was opened with.
    pub fn options(&self) -> Vec<CaptureOptions> {
        lock(&self.0).options.clone()
    }

    /// What the desktop says from now on when it is asked for the pointer. At first it does not
    /// know.
    pub fn put_pointer(&self, at: Option<Located>) {
        lock(&self.0).at = at;
    }

    /// The desktop does not answer until the other end is dropped.
    pub fn hold_pointer(&self, until: Option<Receiver<()>>) {
        lock(&self.0).held = until;
    }

    pub(super) fn system(&self) -> RadialSystem {
        let (capture, locator) = (self.clone(), self.clone());
        RadialSystem {
            capture: Arc::new(move |options| {
                let (fake, pointer) = FakeCapture::new();
                let mut state = lock(&capture.0);
                state.pointer = Some(pointer);
                state.options.push(options);
                Box::new(fake)
            }),
            locator: Arc::new(move || {
                let state = locator.clone();
                Box::new(move || {
                    let held = lock(&state.0).held.clone();
                    if let Some(held) = held {
                        let _ = held.recv();
                    }
                    lock(&state.0).at.clone()
                })
            }),
        }
    }
}
