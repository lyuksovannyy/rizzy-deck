//! Shortcuts from Carbon's `RegisterEventHotKey`.
//!
//! Carbon wants to be called on the main thread, so the work is handed to the main dispatch queue.
//! Until the app's event loop runs, bindings stay in the starting state.

use super::ffi;
use crate::hub::{Backend, Hub};
use crate::router::{BackendState, Binding};
use crate::types::{BackendStatus, is_observed_only};
use crate::{BackendKind, HotkeyError};
use deck_core::injected::{Gate, InForce, KeyEffect, Keys, Lift, Lifted, Source};
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::PlatformError;
use deck_core::shortcut::Shortcut;
use parking_lot::Mutex;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;
use std::time::{Duration, Instant};

const KIND: BackendKind = BackendKind::MacHotkey;
/// Tells our hotkeys from those of other code in this process.
const SIGNATURE: u32 = ffi::code(*b"rzdk");
/// How long the deck waits for a shortcut to move to the event tap before it presses the key anyway.
const MOVES_WITHIN: Duration = Duration::from_millis(500);

struct Registered {
    token: u64,
    id: u32,
    shortcut: Shortcut,
    /// The user holds it, so its release counts.
    down: bool,
    hotkey: ffi::EventHotKeyRef,
}

#[derive(Default)]
struct Carbon {
    handler: Option<ffi::EventHandlerRef>,
    hotkeys: Vec<Registered>,
    next_id: u32,
    closed: bool,
}

// SAFETY: the references are only used on the main thread; elsewhere they are plain numbers.
unsafe impl Send for Carbon {}

struct Shared {
    hub: Arc<Hub>,
    carbon: Mutex<Carbon>,
}

pub(super) struct Hotkeys(Arc<Shared>);

impl Hotkeys {
    pub fn new(hub: &Arc<Hub>) -> Self {
        let shared = Arc::new(Shared {
            hub: Arc::clone(hub),
            carbon: Mutex::default(),
        });
        let gate: Arc<dyn Gate> = Arc::<Shared>::clone(&shared);
        hub.own_input().set_gate(Arc::downgrade(&gate));
        Self(shared)
    }
}

/// Lifting a shortcut means that it moves to the event tap for good, see the module above.
impl Gate for Shared {
    fn lift(&self, _: Key, tokens: &[u64]) -> Lift {
        let until = Instant::now() + MOVES_WITHIN;
        let tap = BackendKind::MacEventTap;
        // Without the permission it would only go there and come back.
        if !super::tap::is_trusted() || !self.hub.move_to(tap, tokens, MOVES_WITHIN) {
            return Lift::Kept;
        }
        // Carbon has been told by now. The main thread works in order, so it is done after this.
        let (done, wait) = flume::bounded(1);
        on_main(move || {
            let _ = done.send(());
        });
        match wait.recv_deadline(until) {
            Ok(()) => Lift::Lifted(Box::new(Moved)),
            Err(_) => Lift::Kept,
        }
    }

    fn effect(&self, _: Option<u64>) -> KeyEffect {
        KeyEffect::PASSES
    }
}

/// There is nothing to give back: the tap knows our keys by their mark.
struct Moved;

impl Lifted for Moved {}

/// Runs `work` on the main thread later, in order.
fn on_main(work: impl FnOnce() + Send + 'static) {
    type Work = Box<dyn FnOnce() + Send>;
    unsafe extern "C" fn run(context: *mut c_void) {
        // SAFETY: the box from below, which arrives here exactly once.
        let work = unsafe { Box::from_raw(context.cast::<Work>()) };
        work();
    }
    let work: Box<Work> = Box::new(Box::new(work));
    // SAFETY: the queue always exists, and `run` takes over the box.
    unsafe {
        let queue = &raw const ffi::_dispatch_main_q;
        ffi::dispatch_async_f(queue, Box::into_raw(work).cast(), run);
    }
}

impl Backend for Hotkeys {
    fn kind(&self) -> BackendKind {
        KIND
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        // Media keys have no code here.
        let code = shortcut.key().and_then(|key| key.to_macos());
        code.is_some() && !is_observed_only(shortcut)
    }

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) -> Result<(), String> {
        let shared = Arc::clone(&self.0);
        on_main(move || shared.apply(&bindings));
        Ok(())
    }

    fn status(&self) -> BackendStatus {
        BackendStatus {
            backend: KIND,
            available: true,
            message: "Registers keys with macOS. It has no mouse buttons or media keys.".to_owned(),
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        Err(PlatformError::unsupported(
            "Watching the keyboard",
            "RegisterEventHotKey only reports registered shortcuts",
        )
        .into())
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        // SAFETY: always succeeds.
        if unsafe { ffi::pthread_main_np() } != 0 {
            self.0.close();
            return;
        }
        let (done, wait) = flume::bounded(1);
        let shared = Arc::clone(&self.0);
        on_main(move || {
            shared.close();
            let _ = done.send(());
        });
        // Not for long: the main thread may be waiting for this one.
        if wait.recv_timeout(Duration::from_secs(1)).is_err() {
            log::debug!("the main thread is busy; the hotkeys are given back later");
        }
    }
}

impl Shared {
    /// On the main thread.
    fn apply(self: &Arc<Self>, bindings: &[Binding]) {
        let mut reports = Vec::new();
        {
            let mut carbon = self.carbon.lock();
            if carbon.closed {
                return;
            }
            let installed = self.install(&mut carbon);
            carbon.hotkeys.retain(|hotkey| {
                let keep = bindings.iter().any(|it| it.token == hotkey.token);
                if !keep {
                    // SAFETY: registered by us, on this thread, and forgotten here.
                    unsafe { ffi::UnregisterEventHotKey(hotkey.hotkey) };
                }
                keep
            });
            for binding in bindings {
                if carbon.hotkeys.iter().any(|it| it.token == binding.token) {
                    continue;
                }
                let result = installed.clone().and_then(|()| {
                    carbon.next_id = carbon.next_id.wrapping_add(1);
                    register(binding, carbon.next_id)
                });
                let state = match result {
                    Ok(hotkey) => {
                        carbon.hotkeys.push(hotkey);
                        BackendState::Active(None)
                    }
                    Err(why) => BackendState::Failed(why),
                };
                reports.push((binding.token, state));
            }
            let in_force = carbon.hotkeys.iter().map(|hotkey| InForce {
                token: hotkey.token,
                keys: Keys::Known(vec![hotkey.shortcut]),
            });
            (self.hub.own_input()).set_in_force(Source::MacHotkey, in_force.collect());
        }
        for (token, state) in reports {
            self.hub.report(KIND, token, state);
        }
    }

    fn install(self: &Arc<Self>, carbon: &mut Carbon) -> Result<(), String> {
        if carbon.handler.is_some() {
            return Ok(());
        }
        let types = [ffi::kEventHotKeyPressed, ffi::kEventHotKeyReleased].map(|event_kind| {
            ffi::EventTypeSpec {
                event_class: ffi::kEventClassKeyboard,
                event_kind,
            }
        });
        // One reference for the handler, given back when it is removed.
        let context = Arc::into_raw(Arc::clone(self));
        let mut handler = null_mut();
        // SAFETY: `types` outlives the call, and `context` the handler.
        let status = unsafe {
            ffi::InstallEventHandler(
                ffi::GetApplicationEventTarget(),
                on_event,
                types.len(),
                types.as_ptr(),
                context.cast_mut().cast(),
                &raw mut handler,
            )
        };
        if status != ffi::noErr {
            // SAFETY: the reference from above, which nothing uses.
            drop(unsafe { Arc::from_raw(context) });
            return Err(format!("macOS refused the event handler (error {status})."));
        }
        carbon.handler = Some(handler);
        Ok(())
    }

    /// On the main thread.
    fn close(self: &Arc<Self>) {
        let mut carbon = self.carbon.lock();
        carbon.closed = true;
        (self.hub.own_input()).set_in_force(Source::MacHotkey, Vec::new());
        for hotkey in carbon.hotkeys.drain(..) {
            // SAFETY: registered by us and forgotten here.
            unsafe { ffi::UnregisterEventHotKey(hotkey.hotkey) };
        }
        if let Some(handler) = carbon.handler.take() {
            // SAFETY: the handler is ours. It cannot be running, since this is its thread, so its
            // reference can go. `self` holds another one.
            unsafe {
                ffi::RemoveEventHandler(handler);
                Arc::decrement_strong_count(Arc::as_ptr(self));
            }
        }
    }

    /// The binding that a press or release is for. `None` if it is not one of ours, or a release
    /// without a press.
    fn token_of(&self, id: u32, down: bool) -> Option<u64> {
        let mut carbon = self.carbon.lock();
        let hotkey = carbon.hotkeys.iter_mut().find(|hotkey| hotkey.id == id)?;
        let was_down = std::mem::replace(&mut hotkey.down, down);
        (down || was_down).then_some(hotkey.token)
    }
}

fn register(binding: &Binding, id: u32) -> Result<Registered, String> {
    let key = binding.shortcut.key().and_then(|key| key.to_macos());
    let key = key.ok_or("macOS has no code for this key.")?;
    let modifiers = [
        (Modifiers::CTRL, ffi::controlKey),
        (Modifiers::ALT, ffi::optionKey),
        (Modifiers::SHIFT, ffi::shiftKey),
        (Modifiers::META, ffi::cmdKey),
    ];
    let modifiers = (modifiers.iter())
        .filter(|(one, _)| binding.shortcut.modifiers.contains(*one))
        .fold(0, |all, (_, bit)| all | bit);
    let mut hotkey = null_mut();
    let name = ffi::EventHotKeyID {
        signature: SIGNATURE,
        id,
    };
    // SAFETY: plain numbers, and a place for the result.
    let status = unsafe {
        let target = ffi::GetApplicationEventTarget();
        ffi::RegisterEventHotKey(key.into(), modifiers, name, target, 0, &raw mut hotkey)
    };
    match status {
        ffi::noErr => Ok(Registered {
            token: binding.token,
            id,
            shortcut: binding.shortcut,
            down: false,
            hotkey,
        }),
        ffi::eventHotKeyExistsErr => Err("This shortcut is already taken.".to_owned()),
        status => Err(format!("macOS refused it (error {status}).")),
    }
}

unsafe extern "C" fn on_event(
    _next: ffi::EventHandlerCallRef,
    event: ffi::EventRef,
    context: *mut c_void,
) -> ffi::OSStatus {
    // SAFETY: the reference made in `install`, which lives as long as the handler.
    let shared = unsafe { &*context.cast_const().cast::<Shared>() };
    let mut id = ffi::EventHotKeyID::default();
    // SAFETY: the event is valid during the call, and `id` has the size and type asked for.
    let (status, kind) = unsafe {
        let status = ffi::GetEventParameter(
            event,
            ffi::kEventParamDirectObject,
            ffi::typeEventHotKeyID,
            null_mut(),
            size_of::<ffi::EventHotKeyID>(),
            null_mut(),
            (&raw mut id).cast(),
        );
        (status, ffi::GetEventKind(event))
    };
    if status != ffi::noErr || id.signature != SIGNATURE {
        return ffi::eventNotHandledErr;
    }
    let down = kind == ffi::kEventHotKeyPressed;
    if let Some(token) = shared.token_of(id.id, down) {
        shared.hub.input(KIND, token, down, Instant::now());
    }
    ffi::noErr
}
