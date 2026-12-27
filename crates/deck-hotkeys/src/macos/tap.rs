//! Shortcuts from a `CGEventTap`.
//!
//! The tap only exists while something needs it. It listens to the session's events on a thread
//! with a run loop. Where the permission is missing, it looks again every few seconds, so a
//! shortcut starts to work soon after the user has granted it. macOS may ask for a restart of the
//! app all the same.
//!
//! A shortcut that comes from Carbon ([`Binding::takes_keys`]) is kept from the focused program here as
//! well, which takes a tap that may swallow. Events with the deck's own mark are never looked at, so
//! they pass.

use super::ffi;
use crate::hub::{Backend, Hub, Observe};
use crate::matcher::Matcher;
use crate::router::{BackendState, Binding};
use crate::types::BackendStatus;
use crate::{BackendKind, HotkeyConfig, HotkeyError, INJECTED_MARKER};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::{Shortcut, Trigger};
use flume::{Receiver, Sender};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const KIND: BackendKind = BackendKind::MacEventTap;
const REFUSED: &str = "macOS refused the event tap.";
/// How often a missing permission is checked, in seconds.
const CHECK_EVERY: f64 = 2.0;
/// After an exclusive recording the tap keeps swallowing until the recorded keys are up, as the
/// focused program would get their repeats. But not for longer than this after the last of them.
const LET_GO: Duration = Duration::from_secs(10);

enum Order {
    Bind(Vec<Binding>),
    Observe(Observe),
    Stop,
}

/// Wakes the run loop of the thread.
struct Alarm {
    run_loop: ffi::CFRunLoopRef,
    source: ffi::CFRunLoopSourceRef,
}

// SAFETY: the two functions used on them from other threads are documented as safe for that, and
// the thread that owns them is joined before they go.
unsafe impl Send for Alarm {}

struct Worker {
    orders: Sender<Order>,
    alarm: Alarm,
    thread: JoinHandle<()>,
}

impl Worker {
    /// False if the thread is gone.
    fn order(&self, order: Order) -> bool {
        if self.thread.is_finished() || self.orders.send(order).is_err() {
            return false;
        }
        // SAFETY: both live until the thread ends, which only happens after `Order::Stop` and is
        // waited for.
        unsafe {
            ffi::CFRunLoopSourceSignal(self.alarm.source);
            ffi::CFRunLoopWakeUp(self.alarm.run_loop);
        }
        true
    }
}

/// The backend. Its thread starts with the first binding.
pub(super) struct EventTap {
    hub: Arc<Hub>,
    ask: bool,
    app_name: String,
    worker: Option<Worker>,
}

impl EventTap {
    pub fn new(hub: &Arc<Hub>, config: &HotkeyConfig) -> Self {
        Self {
            hub: Arc::clone(hub),
            ask: config.ask_for_permission,
            app_name: config.app_name.clone(),
            worker: None,
        }
    }

    /// The error is a sentence for the user.
    fn order(&mut self, order: Order) -> Result<(), String> {
        let worker = match self.worker.take() {
            Some(worker) => worker,
            None => self.start()?,
        };
        // If the thread died, the next order starts another one.
        if !worker.order(order) {
            return Err("The thread of the event tap ended.".to_owned());
        }
        self.worker = Some(worker);
        Ok(())
    }

    fn start(&self) -> Result<Worker, String> {
        let (orders, inbox) = flume::unbounded();
        let (ready, started) = flume::bounded(1);
        let (hub, app_name, ask) = (Arc::clone(&self.hub), self.app_name.clone(), self.ask);
        let thread = std::thread::Builder::new()
            .name("hotkeys-macos".to_owned())
            .spawn(move || run(State::new(hub, app_name, ask), &inbox, &ready))
            .map_err(|error| format!("The event tap's thread cannot be started: {error}."))?;
        let alarm = (started.recv()).map_err(|_| "macOS gave no run loop source.".to_owned())?;
        Ok(Worker {
            orders,
            alarm,
            thread,
        })
    }
}

impl Backend for EventTap {
    fn kind(&self) -> BackendKind {
        KIND
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        match shortcut.trigger {
            Trigger::Mouse(button) => button.to_macos().is_some(),
            Trigger::Key(key) => key.to_macos().is_some() || key.to_macos_media().is_some(),
        }
    }

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) -> Result<(), String> {
        if self.worker.is_none() && bindings.is_empty() {
            return Ok(());
        }
        self.order(Order::Bind(bindings))
    }

    fn status(&self) -> BackendStatus {
        let access = access(&self.app_name);
        BackendStatus {
            backend: KIND,
            available: access.is_ok(),
            message: match access {
                Ok(()) => "Watches keys and mouse buttons.".to_owned(),
                Err(error) => error.to_string(),
            },
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        access(&self.app_name)
    }

    fn ask_to_observe(&self) {
        if self.ask && access(&self.app_name).is_err() {
            request_access();
        }
    }

    fn observe(&mut self, observe: Observe) -> Result<(), String> {
        if self.worker.is_none() && !observe.all {
            return Ok(());
        }
        self.order(Order::Observe(observe))
    }
}

impl Drop for EventTap {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.order(Order::Stop);
            let _ = worker.thread.join();
        }
    }
}

/// Whether the tap may swallow keys, and the deck press some.
pub(super) fn is_trusted() -> bool {
    // SAFETY: takes nothing and only answers.
    unsafe { ffi::AXIsProcessTrusted() != 0 }
}

/// Whether macOS lets this process watch input, or what to do about it.
fn access(app: &str) -> Result<(), HotkeyError> {
    // SAFETY: as above.
    if is_trusted() || unsafe { ffi::CGPreflightListenEventAccess() } {
        return Ok(());
    }
    Err(HotkeyError::Permission {
        problem: format!("{app} may not watch the keyboard and mouse"),
        fix: format!(
            "Open System Settings, Privacy & Security, Input Monitoring, and turn on {app}. If it \
             is on already, restart {app}."
        ),
    })
}

/// Shows the prompt of macOS, which comes only once per app.
fn request_access() {
    // SAFETY: takes nothing and returns at once.
    unsafe { ffi::CGRequestListenEventAccess() };
}

thread_local! {
    /// Where the callback finds it. It runs inside the run loop, when nothing else uses it.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(run: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

fn run(state: State, orders: &Receiver<Order>, ready: &Sender<Alarm>) {
    /// The source only has to end the wait.
    unsafe extern "C" fn nothing(_: *mut c_void) {}
    let mut context = ffi::CFRunLoopSourceContext {
        version: 0,
        info: null_mut(),
        retain: null(),
        release: null(),
        copy_description: null(),
        equal: null(),
        hash: null(),
        schedule: null(),
        cancel: null(),
        perform: nothing,
    };
    // SAFETY: the context is copied. The source belongs to this function, and the run loop to this
    // thread.
    let source = unsafe {
        let run_loop = ffi::CFRunLoopGetCurrent();
        let source = ffi::CFRunLoopSourceCreate(null(), 0, &raw mut context);
        if source.is_null() {
            log::error!("cannot create a run loop source");
            return;
        }
        ffi::CFRunLoopAddSource(run_loop, source, ffi::kCFRunLoopCommonModes);
        let _ = ready.send(Alarm { run_loop, source });
        source
    };
    STATE.set(Some(state));
    'running: loop {
        // SAFETY: runs the run loop of this thread, and the tap's callback in it.
        unsafe { ffi::CFRunLoopRunInMode(ffi::kCFRunLoopDefaultMode, CHECK_EVERY, 1) };
        while let Ok(order) = orders.try_recv() {
            match order {
                Order::Stop => break 'running,
                Order::Bind(bindings) => with_state(|state| state.bind(bindings)),
                Order::Observe(observe) => with_state(|state| state.watch(observe)),
            };
        }
        with_state(|state| {
            state.let_go();
            state.retry();
        });
    }
    STATE.set(None);
    // SAFETY: created above and released once. The other end waits for this thread before it lets
    // go of its copies.
    unsafe {
        ffi::CFRunLoopSourceInvalidate(source);
        ffi::CFRelease(source);
    }
}

/// An open tap on this thread's run loop.
struct Tap {
    port: ffi::CFMachPortRef,
    source: ffi::CFRunLoopSourceRef,
    /// Whether it can swallow keys.
    exclusive: bool,
}

impl Tap {
    fn open(exclusive: bool) -> Option<Self> {
        let events = [
            ffi::kCGEventLeftMouseDown,
            ffi::kCGEventLeftMouseUp,
            ffi::kCGEventRightMouseDown,
            ffi::kCGEventRightMouseUp,
            ffi::kCGEventOtherMouseDown,
            ffi::kCGEventOtherMouseUp,
            ffi::kCGEventKeyDown,
            ffi::kCGEventKeyUp,
            ffi::kCGEventFlagsChanged,
            ffi::NX_SYSDEFINED,
        ];
        let events = events.iter().fold(0, |mask, kind| mask | (1 << kind));
        let options = if exclusive {
            ffi::kCGEventTapOptionDefault
        } else {
            ffi::kCGEventTapOptionListenOnly
        };
        // SAFETY: the callback has the right signature and uses no context. Both objects are
        // checked and released when this is dropped.
        unsafe {
            let port = ffi::CGEventTapCreate(
                ffi::kCGSessionEventTap,
                ffi::kCGHeadInsertEventTap,
                options,
                events,
                on_event,
                null_mut(),
            );
            if port.is_null() {
                return None;
            }
            let source = ffi::CFMachPortCreateRunLoopSource(null(), port, 0);
            if source.is_null() {
                ffi::CFMachPortInvalidate(port);
                ffi::CFRelease(port);
                return None;
            }
            let run_loop = ffi::CFRunLoopGetCurrent();
            ffi::CFRunLoopAddSource(run_loop, source, ffi::kCFRunLoopCommonModes);
            ffi::CGEventTapEnable(port, true);
            Some(Self {
                port,
                source,
                exclusive,
            })
        }
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: both are ours and released once.
        unsafe {
            ffi::CGEventTapEnable(self.port, false);
            ffi::CFRunLoopSourceInvalidate(self.source);
            ffi::CFMachPortInvalidate(self.port);
            ffi::CFRelease(self.source);
            ffi::CFRelease(self.port);
        }
    }
}

unsafe extern "C" fn on_event(
    _proxy: *mut c_void,
    kind: u32,
    event: ffi::CGEventRef,
    _context: *mut c_void,
) -> ffi::CGEventRef {
    // SAFETY: macOS passes a valid event, which lives during the call.
    let swallow = with_state(|state| unsafe { state.event(kind, event) });
    if swallow == Some(true) {
        null_mut()
    } else {
        event
    }
}

struct State {
    hub: Arc<Hub>,
    app_name: String,
    /// Whether the user may still be asked for the permission.
    ask: bool,
    bindings: Vec<Binding>,
    observe: Observe,
    matcher: Matcher,
    /// Keys whose press was kept from the other programs, which must not see the release either.
    swallowed: BTreeSet<Trigger>,
    /// When to give up on their releases, once the recording is over.
    let_go: Option<Instant>,
    tap: Option<Tap>,
}

impl State {
    fn new(hub: Arc<Hub>, app_name: String, ask: bool) -> Self {
        Self {
            hub,
            app_name,
            ask,
            bindings: Vec::new(),
            observe: Observe::default(),
            matcher: Matcher::default(),
            swallowed: BTreeSet::new(),
            let_go: None,
            tap: None,
        }
    }

    fn bind(&mut self, bindings: Vec<Binding>) {
        let list = (bindings.iter()).flat_map(|it| it.all_keys().map(|keys| (keys, it.token)));
        self.matcher.set_bindings(list);
        self.bindings = bindings;
        self.update();
        self.take_over();
    }

    /// Goes on with what the user already held when the binding came here. Only now that the tap is
    /// open, so that a release is either seen by it or shows here.
    fn take_over(&mut self) {
        let bindings = self.bindings.iter().filter(|it| it.is_handed_over);
        let handed_over: Vec<(u64, Key)> = bindings
            .filter_map(|it| Some((it.token, it.shortcut.key()?)))
            .collect();
        if !self.can_swallow() {
            // Reported as failed, which releases it.
            return;
        }
        for (token, key) in handed_over {
            if key.to_macos().is_some_and(is_down) {
                self.matcher.take_over(key.into(), token);
                // Its repeats and release go nowhere either.
                self.swallowed.insert(key.into());
            } else {
                self.hub.input(KIND, token, false, Instant::now());
            }
        }
    }

    fn can_swallow(&self) -> bool {
        self.tap.as_ref().is_some_and(|tap| tap.exclusive)
    }

    fn watch(&mut self, observe: Observe) {
        self.observe = observe;
        let is_over = !observe.exclusive && !self.swallowed.is_empty();
        self.let_go = is_over.then(|| Instant::now() + LET_GO);
        self.update();
        if observe.all && self.tap.is_none() && access(&self.app_name).is_ok() {
            self.hub.cannot_observe(KIND, REFUSED);
        }
    }

    /// Ends the swallowing after a recording. Not in the callback, which must not close its tap.
    fn let_go(&mut self) {
        let is_late = self.let_go.is_some_and(|at| at <= Instant::now());
        if is_late || (self.let_go.is_some() && self.swallowed.is_empty()) {
            self.swallowed.clear();
            self.let_go = None;
            self.update();
        }
    }

    /// Looks again for a permission that was missing.
    fn retry(&mut self) {
        let is_needed = self.observe.all || !self.bindings.is_empty();
        if self.tap.is_none() && is_needed && access(&self.app_name).is_ok() {
            self.update();
        }
    }

    /// Opens or closes the tap as it is needed, and reports.
    fn update(&mut self) {
        if !self.observe.all && self.bindings.is_empty() && self.let_go.is_none() {
            self.close();
            return;
        }
        let takes_keys = self.bindings.iter().any(|it| it.takes_keys);
        let wants_all = self.observe.exclusive || self.let_go.is_some() || takes_keys;
        let exclusive = wants_all && is_trusted();
        if (self.tap.as_ref()).is_some_and(|tap| tap.exclusive != exclusive) {
            self.tap = None;
        }
        let mut result = Ok(());
        if self.tap.is_none() {
            result = access(&self.app_name).map_err(|error| error.to_string());
            if result.is_err() && std::mem::take(&mut self.ask) {
                request_access();
            }
            if result.is_ok() {
                self.tap = Tap::open(exclusive);
                if self.tap.is_none() {
                    result = Err(REFUSED.to_owned());
                }
            }
        }
        for binding in &self.bindings {
            let state = match &result {
                // Carbon can do that without a permission.
                Ok(()) if binding.takes_keys && !self.can_swallow() => {
                    BackendState::Failed("The event tap may not keep keys from programs.".into())
                }
                Ok(()) => BackendState::Active(None),
                Err(why) => BackendState::Failed(why.clone()),
            };
            self.hub.report(KIND, binding.token, state);
        }
    }

    fn close(&mut self) {
        self.tap = None;
        self.swallowed.clear();
        for (token, down) in self.matcher.reset() {
            self.hub.input(KIND, token, down, Instant::now());
        }
    }

    /// True to keep the event from the other programs.
    ///
    /// # Safety
    ///
    /// `event` must be valid, unless `kind` says that the tap was disabled.
    unsafe fn event(&mut self, kind: u32, event: ffi::CGEventRef) -> bool {
        if matches!(
            kind,
            ffi::kCGEventTapDisabledByTimeout | ffi::kCGEventTapDisabledByUserInput
        ) {
            if let Some(tap) = &self.tap {
                // SAFETY: the tap is open.
                unsafe { ffi::CGEventTapEnable(tap.port, true) };
            }
            // Whatever is held may have been released meanwhile.
            for (token, down) in self.matcher.reset() {
                self.hub.input(KIND, token, down, Instant::now());
            }
            return false;
        }
        // SAFETY: the caller vouches for the event.
        let field = |field| unsafe { ffi::CGEventGetIntegerValueField(event, field) };
        if usize::try_from(field(ffi::kCGEventSourceUserData)) == Ok(INJECTED_MARKER) {
            return false;
        }
        // SAFETY: as above.
        let flags = unsafe { ffi::CGEventGetFlags(event) };
        let button = |down| {
            let number = u8::try_from(field(ffi::kCGMouseEventButtonNumber)).ok();
            let button = number.and_then(MouseButton::from_macos)?;
            Some((Trigger::Mouse(button), down))
        };
        let key = || {
            let code = u16::try_from(field(ffi::kCGKeyboardEventKeycode)).ok();
            code.and_then(Key::from_macos)
        };
        let input = match kind {
            ffi::kCGEventLeftMouseDown => Some((MouseButton::Left.into(), true)),
            ffi::kCGEventLeftMouseUp => Some((MouseButton::Left.into(), false)),
            ffi::kCGEventRightMouseDown => Some((MouseButton::Right.into(), true)),
            ffi::kCGEventRightMouseUp => Some((MouseButton::Right.into(), false)),
            ffi::kCGEventOtherMouseDown => button(true),
            ffi::kCGEventOtherMouseUp => button(false),
            ffi::kCGEventKeyDown if field(ffi::kCGKeyboardEventAutorepeat) != 0 => {
                // A repeat follows what happened to the press.
                let is_swallowed = key().is_some_and(|key| self.swallowed.contains(&key.into()));
                if is_swallowed && let Some(at) = &mut self.let_go {
                    *at = Instant::now() + LET_GO;
                }
                return is_swallowed;
            }
            ffi::kCGEventKeyDown => key().map(|key| (key.into(), true)),
            ffi::kCGEventKeyUp => key().map(|key| (key.into(), false)),
            ffi::kCGEventFlagsChanged => match key() {
                Some(Key::CapsLock) => {
                    // It only reports that the lock changed, not when the key comes up.
                    let modifiers = modifiers_in(flags);
                    let taken = self.input(Key::CapsLock.into(), true, modifiers);
                    self.input(Key::CapsLock.into(), false, modifiers);
                    return taken == Taken::ByRecording && self.is_exclusive()
                        || taken == Taken::ByShortcut;
                }
                key => key.map(|key| (key.into(), self.is_modifier_down(key, flags))),
            },
            // SAFETY: a valid event of this kind.
            ffi::NX_SYSDEFINED => unsafe { media_key(event) }.map(|(key, down)| (key.into(), down)),
            _ => None,
        };
        let Some((trigger, down)) = input else {
            return false;
        };
        let mut modifiers = modifiers_in(flags);
        if let Trigger::Key(key) = trigger
            && let Some(own) = key.as_modifier()
        {
            // The flags include the key itself.
            modifiers = modifiers.difference(own);
        }
        let taken = self.input(trigger, down, modifiers);
        if matches!(trigger, Trigger::Mouse(_)) {
            return false;
        }
        if !down {
            return self.swallowed.remove(&trigger);
        }
        let is_ours = match taken {
            Taken::ByRecording => self.is_exclusive(),
            Taken::ByShortcut => true,
            Taken::No => false,
        };
        if is_ours {
            self.swallowed.insert(trigger);
        }
        self.swallowed.contains(&trigger)
    }

    fn is_exclusive(&self) -> bool {
        self.observe.exclusive && self.can_swallow()
    }

    /// The flags do not tell left from right: if one is held, the other key's event looks alike.
    fn is_modifier_down(&self, key: Key, flags: u64) -> bool {
        let is_set = (key.as_modifier()).is_some_and(|own| modifiers_in(flags).contains(own));
        is_set && !self.matcher.is_held(key.into())
    }

    fn input(&mut self, trigger: Trigger, down: bool, modifiers: Modifiers) -> Taken {
        let at = Instant::now();
        let Some(hits) = self.matcher.input(trigger, down, Some(modifiers)) else {
            return Taken::No;
        };
        let recorded = self.observe.all && self.hub.observed(KIND, trigger, down, at, modifiers);
        let takes = |token| {
            let mut bindings = self.bindings.iter();
            bindings.any(|it| it.token == token && it.takes_keys)
        };
        let is_taken = down && hits.iter().any(|(token, _)| takes(*token));
        for (token, down) in hits {
            if !(recorded && down) {
                self.hub.input(KIND, token, down, at);
            }
        }
        match (recorded, is_taken) {
            (true, _) => Taken::ByRecording,
            (_, true) => Taken::ByShortcut,
            _ => Taken::No,
        }
    }
}

/// Who a key was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taken {
    No,
    /// Kept from other programs if the recording is exclusive.
    ByRecording,
    /// By one that keeps its keys from other programs.
    ByShortcut,
}

/// Whether the user holds the key with this code.
fn is_down(code: u16) -> bool {
    // SAFETY: plain numbers.
    unsafe { ffi::CGEventSourceKeyState(ffi::kCGEventSourceStateHIDSystemState, code) }
}

fn modifiers_in(flags: u64) -> Modifiers {
    let has = |bit| flags & bit != 0;
    Modifiers::new(
        has(ffi::kCGEventFlagMaskControl),
        has(ffi::kCGEventFlagMaskShift),
        has(ffi::kCGEventFlagMaskAlternate),
        has(ffi::kCGEventFlagMaskCommand),
    )
}

/// The media key in a system-defined event, and whether it went down.
///
/// Only `NSEvent` can read these.
///
/// # Safety
///
/// `event` must be valid.
unsafe fn media_key(event: ffi::CGEventRef) -> Option<(Key, bool)> {
    /// `NX_SUBTYPE_AUX_CONTROL_BUTTONS`
    const MEDIA_KEYS: i16 = 8;
    type Convert = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void;
    type Short = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i16;
    type Long = unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize;
    // SAFETY: `+[NSEvent eventWithCGEvent:]`, `-[NSEvent subtype]` and `-[NSEvent data1]` have
    // these signatures. The event is only used before the pool that owns it is drained.
    let (subtype, data) = unsafe {
        let send = ffi::objc_msgSend as unsafe extern "C" fn();
        let select = |name: &std::ffi::CStr| ffi::sel_registerName(name.as_ptr());
        let pool = ffi::objc_autoreleasePoolPush();
        let class = ffi::objc_getClass(c"NSEvent".as_ptr());
        let converted = if class.is_null() {
            null_mut()
        } else {
            let convert = std::mem::transmute::<unsafe extern "C" fn(), Convert>(send);
            convert(class, select(c"eventWithCGEvent:"), event)
        };
        let content = (!converted.is_null()).then(|| {
            let subtype = std::mem::transmute::<unsafe extern "C" fn(), Short>(send);
            let data = std::mem::transmute::<unsafe extern "C" fn(), Long>(send);
            (
                subtype(converted, select(c"subtype")),
                data(converted, select(c"data1")),
            )
        });
        ffi::objc_autoreleasePoolPop(pool);
        content?
    };
    (subtype == MEDIA_KEYS)
        .then(|| read_media_key(data))
        .flatten()
}

/// The key code is in the high half; the state, 10 for down and 11 for up, in the second byte.
fn read_media_key(data: isize) -> Option<(Key, bool)> {
    let key = u8::try_from((data >> 16) & 0xffff).ok()?;
    let key = Key::from_macos_media(key)?;
    match (data >> 8) & 0xff {
        10 => Some((key, true)),
        11 => Some((key, false)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_media_keys_and_flags() {
        assert_eq!(read_media_key(0x10_0a00), Some((Key::MediaPlayPause, true)));
        assert_eq!(
            read_media_key(0x10_0b00),
            Some((Key::MediaPlayPause, false))
        );
        assert_eq!(read_media_key(0x10_0000), None);
        let flags = ffi::kCGEventFlagMaskControl | ffi::kCGEventFlagMaskCommand | 0x100;
        assert_eq!(modifiers_in(flags), Modifiers::CTRL | Modifiers::META);
    }
}
