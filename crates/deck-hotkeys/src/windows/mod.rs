//! Windows. Not run on this OS yet; it only passed the compiler.
//!
//! One thread with a message loop does everything, as both `RegisterHotKey` and the low-level
//! hooks belong to the thread that made them.
//!
//! - `RegisterHotKey` keeps a shortcut from the focused program, but says nothing when it is
//!   released. So while one is held, a keyboard hook watches for that, and a timer asks for the
//!   state of the key, because hooks miss what happens on the secure desktop (UAC, lock screen).
//! - The hooks serve mouse buttons, lone modifiers, shortcuts that another program has already
//!   registered, recordings and raw events. They are only installed while needed: a hook sees
//!   everything the user types and makes every key wait for this process.
//! - `RegisterHotKey` does not tell the two Enter keys apart: a shortcut with the main one also
//!   fires for the one on the numpad and keeps it from other programs. One with the numpad's own
//!   Enter is therefore left to the hook. If both are bound, each key runs its own.
//! - Each further combination of a shortcut ([`Binding::also`]) is registered as a hotkey of its own with
//!   the same token, so that all of them are held and lifted as one. One that another program has is left
//!   out. If that is the shortcut's own, the hooks serve all of them.
//! - Input that the deck simulates is no input of the user ([`deck_core::injected`]): the hooks skip
//!   what has its mark, which `RegisterHotKey` does not show. It would also keep the key from the
//!   focused program. So the shortcut is given back for the moment of the press ([`HotkeyGate`]) and
//!   registered again right after it. Should its message come all the same, its time tells. Nor is
//!   text that programs insert as characters (`VK_PACKET`) input of the user.
//! - A shortcut that the user holds stays held while the deck presses and releases the same key
//!   ([`Reading`]).
//! - Neither sees keys typed into a program that runs as administrator, unless this one does too.

use crate::held::Reading;
use crate::hub::{Backend, Hub, Observe};
use crate::matcher::Matcher;
use crate::router::{BackendState, Binding, active_without};
use crate::types::{BackendStatus, is_observed_only};
use crate::{BackendKind, HotkeyConfig, HotkeyError, INJECTED_MARKER};
use deck_core::injected::{Gate, InForce, KeyEffect, Keys, Lift, Lifted, Source};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::platform::PlatformError;
use deck_core::shortcut::{Shortcut, Trigger};
use flume::{Receiver, Sender};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ptr::null_mut;
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MAPVK_VSC_TO_VK_EX, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    MapVirtualKeyW, RegisterHotKey, UnregisterHotKey, VK_PACKET,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, HHOOK, HOOKPROC, KBDLLHOOKSTRUCT, KillTimer,
    LLKHF_EXTENDED, LLKHF_UP, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WINDOWS_HOOK_ID,
    WM_APP, WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_TIMER, WM_USER, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

/// Tells the thread to look at its orders.
const WM_ORDERS: u32 = WM_APP + 1;
/// How often a held shortcut is checked, in milliseconds.
const CHECK_EVERY: u32 = 25;
/// The Ctrl that Windows makes up when AltGr is pressed.
const ALTGR_CTRL: u32 = 0x21d;
/// After an exclusive recording the hook stays until the recorded keys are up, as the focused
/// program would get their repeats. But not for longer than this after the last sign of them.
const LET_GO: Duration = Duration::from_secs(10);
/// How long the deck waits for a shortcut to be given back before it presses the key anyway.
const LIFTS_WITHIN: Duration = Duration::from_millis(50);

pub(crate) fn backends(hub: &Arc<Hub>, config: &HotkeyConfig) -> Vec<Box<dyn Backend>> {
    let kinds = match config.backends.as_slice() {
        [] => &[BackendKind::WindowsHotkey, BackendKind::WindowsHook],
        chosen => chosen,
    };
    let thread = Arc::new(MessageThread::start(hub));
    let gate: Arc<dyn Gate> = Arc::new(HotkeyGate(Arc::downgrade(&thread)));
    hub.own_input().set_gate(Arc::downgrade(&gate));
    kinds
        .iter()
        .filter(|kind| matches!(kind, BackendKind::WindowsHotkey | BackendKind::WindowsHook))
        .map(|&kind| -> Box<dyn Backend> {
            Box::new(Windows {
                kind,
                thread: Arc::clone(&thread),
                _gate: Arc::clone(&gate),
            })
        })
        .collect()
}

enum Order {
    Bind(BackendKind, Vec<Binding>),
    Observe(Observe),
    /// Give these shortcuts back to Windows, and say so.
    Lift(Vec<u64>, Sender<()>),
    /// Register them again.
    Restore(Vec<u64>),
    Stop,
}

/// The thread both backends share. It ends with the last of them.
struct MessageThread {
    orders: Sender<Order>,
    /// The thread's id, or why there is none.
    id: Result<u32, String>,
    thread: Option<JoinHandle<()>>,
}

impl MessageThread {
    fn start(hub: &Arc<Hub>) -> Self {
        let (orders, inbox) = flume::unbounded();
        let (ready, started) = flume::bounded(1);
        let hub = Arc::clone(hub);
        let thread = std::thread::Builder::new()
            .name("hotkeys-windows".to_owned())
            .spawn(move || run(State::new(hub, inbox), &ready));
        let (thread, id) = match thread {
            Ok(thread) => {
                let id = started.recv().map_err(|_| "its thread ended".to_owned());
                (Some(thread), id)
            }
            Err(error) => (None, Err(error.to_string())),
        };
        if let Err(error) = &id {
            log::error!("cannot listen for shortcuts: {error}");
        }
        Self { orders, id, thread }
    }

    /// The error is a sentence for the user.
    fn order(&self, order: Order) -> Result<(), String> {
        let id = (self.id.as_ref()).map_err(|error| cannot_listen(error))?;
        let is_over = self.thread.as_ref().is_none_or(JoinHandle::is_finished);
        if is_over || self.orders.send(order).is_err() {
            return Err(cannot_listen("its thread ended"));
        }
        // SAFETY: plain numbers. The thread made its message queue before it gave its id.
        unsafe { PostThreadMessageW(*id, WM_ORDERS, 0, 0) };
        Ok(())
    }
}

fn cannot_listen(why: &str) -> String {
    format!("Cannot listen for shortcuts: {why}.")
}

impl Drop for MessageThread {
    fn drop(&mut self) {
        let _ = self.order(Order::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Gives registered shortcuts back while the deck presses their key.
struct HotkeyGate(Weak<MessageThread>);

impl Gate for HotkeyGate {
    fn lift(&self, _: Key, tokens: &[u64]) -> Lift {
        let Some(thread) = self.0.upgrade() else {
            return Lift::Kept;
        };
        let (done, wait) = flume::bounded(1);
        if thread.order(Order::Lift(tokens.to_vec(), done)).is_err() {
            return Lift::Kept;
        }
        // Dropped in any case: an order that is late is still carried out.
        let away = Away {
            thread: Weak::clone(&self.0),
            tokens: tokens.to_vec(),
        };
        match wait.recv_timeout(LIFTS_WITHIN) {
            Ok(()) => Lift::Lifted(Box::new(away)),
            Err(_) => Lift::Kept,
        }
    }

    fn effect(&self, _: Option<u64>) -> KeyEffect {
        KeyEffect::PASSES
    }
}

/// Shortcuts that are given back.
struct Away {
    thread: Weak<MessageThread>,
    tokens: Vec<u64>,
}

impl Away {
    fn restore(&mut self) {
        let tokens = std::mem::take(&mut self.tokens);
        if !tokens.is_empty()
            && let Some(thread) = self.thread.upgrade()
        {
            // Without the thread there is nothing to restore either.
            let _ = thread.order(Order::Restore(tokens));
        }
    }
}

impl Lifted for Away {
    /// A key that is down does not run a shortcut that is registered now.
    fn pressed(&mut self) {
        self.restore();
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        self.restore();
    }
}

struct Windows {
    kind: BackendKind,
    thread: Arc<MessageThread>,
    /// Known to [`deck_core::injected::OwnInput`] for as long as a backend has it.
    _gate: Arc<dyn Gate>,
}

impl Backend for Windows {
    fn kind(&self) -> BackendKind {
        self.kind
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        let is_hook = self.kind == BackendKind::WindowsHook;
        match shortcut.trigger {
            Trigger::Mouse(button) => is_hook && button.to_windows_vk().is_some(),
            Trigger::Key(_) if is_observed_only(shortcut) => is_hook,
            // Only the hook can tell it from the main Enter.
            Trigger::Key(Key::NumpadEnter) => is_hook,
            Trigger::Key(key) => is_hook || key.to_windows_vk().is_some(),
        }
    }

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) -> Result<(), String> {
        self.thread.order(Order::Bind(self.kind, bindings))
    }

    fn status(&self) -> BackendStatus {
        BackendStatus {
            backend: self.kind,
            available: self.thread.id.is_ok(),
            message: match (&self.thread.id, self.kind) {
                (Err(error), _) => cannot_listen(error),
                (Ok(_), BackendKind::WindowsHotkey) => {
                    "Registers keys with Windows. It has no mouse buttons.".to_owned()
                }
                (Ok(_), _) => {
                    "Watches keys and mouse buttons. It does not see what is typed into programs \
                     that run as administrator."
                        .to_owned()
                }
            },
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        match (&self.thread.id, self.kind) {
            (Err(error), _) => Err(HotkeyError::System(error.clone())),
            (Ok(_), BackendKind::WindowsHook) => Ok(()),
            (Ok(_), _) => Err(PlatformError::unsupported(
                "Watching the keyboard",
                "RegisterHotKey only reports registered shortcuts",
            )
            .into()),
        }
    }

    fn observe(&mut self, observe: Observe) -> Result<(), String> {
        if self.kind == BackendKind::WindowsHook {
            self.thread.order(Order::Observe(observe))?;
        }
        Ok(())
    }
}

/// A shortcut from `RegisterHotKey`. Given back when dropped, on the same thread.
struct Hotkey {
    id: i32,
    token: u64,
    shortcut: Shortcut,
    key: Key,
    vk: u16,
    /// Given back for a moment. It stays in the list with its id, as a press may be in the queue.
    is_away: bool,
}

impl Hotkey {
    /// `shortcut` is one of the combinations of the binding with this token.
    fn register(id: i32, token: u64, shortcut: Shortcut) -> Result<Self, Refused> {
        let key = shortcut.key();
        let Some((key, vk)) = key.and_then(|key| Some((key, vk_of(key)?))) else {
            return Err(Refused::Other(
                "Windows has no code for this key.".to_owned(),
            ));
        };
        let mut hotkey = Self {
            id,
            token,
            shortcut,
            key,
            vk,
            is_away: true,
        };
        hotkey.take()?;
        Ok(hotkey)
    }

    /// Asks Windows for it.
    fn take(&mut self) -> Result<(), Refused> {
        let modifiers = [
            (Modifiers::CTRL, MOD_CONTROL),
            (Modifiers::ALT, MOD_ALT),
            (Modifiers::SHIFT, MOD_SHIFT),
            (Modifiers::META, MOD_WIN),
        ];
        let modifiers = (modifiers.iter())
            .filter(|(one, _)| self.shortcut.modifiers.contains(*one))
            .fold(MOD_NOREPEAT, |all, (_, bit)| all | bit);
        // SAFETY: plain numbers; without a window the message goes to this thread.
        if unsafe { RegisterHotKey(null_mut(), self.id, modifiers, self.vk.into()) } == 0 {
            let error = io::Error::last_os_error();
            let taken = ERROR_HOTKEY_ALREADY_REGISTERED as i32;
            return Err(if error.raw_os_error() == Some(taken) {
                Refused::Taken
            } else {
                Refused::Other(format!("Windows refused it: {error}."))
            });
        }
        self.is_away = false;
        Ok(())
    }

    fn give_back(&mut self) {
        if !std::mem::replace(&mut self.is_away, true) {
            // SAFETY: gives back what `take` got on this thread.
            unsafe { UnregisterHotKey(null_mut(), self.id) };
        }
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        self.give_back();
    }
}

/// Why Windows did not register a shortcut.
enum Refused {
    Taken,
    /// A sentence for the user.
    Other(String),
}

impl Refused {
    /// For the shortcut's own keys.
    fn sentence(self) -> String {
        match self {
            Self::Taken => {
                "Another program or Windows itself already has this shortcut.".to_owned()
            }
            Self::Other(why) => why,
        }
    }

    /// For one of its further combinations, as the end of a sentence.
    fn reason(self) -> String {
        match self {
            Self::Taken => "another program or Windows itself has it".to_owned(),
            Self::Other(why) => {
                log::info!("a combination is left out: {why}");
                "Windows refused it".to_owned()
            }
        }
    }
}

/// Every shortcut that runs this one: Windows only sees the virtual-key code, which some keys share.
fn same_for_windows(shortcut: Shortcut) -> Vec<Shortcut> {
    /// What the numpad sends without Num Lock.
    const TWINS: [(Key, Key); 11] = [
        (Key::Enter, Key::NumpadEnter),
        (Key::Insert, Key::Numpad0),
        (Key::End, Key::Numpad1),
        (Key::Down, Key::Numpad2),
        (Key::PageDown, Key::Numpad3),
        (Key::Left, Key::Numpad4),
        (Key::Right, Key::Numpad6),
        (Key::Home, Key::Numpad7),
        (Key::Up, Key::Numpad8),
        (Key::PageUp, Key::Numpad9),
        (Key::Delete, Key::NumpadDecimal),
    ];
    let twin = TWINS
        .iter()
        .find(|(key, _)| shortcut.key() == Some(*key))
        .map(|(_, twin)| Shortcut::new(shortcut.modifiers, *twin));
    std::iter::once(shortcut).chain(twin).collect()
}

/// The virtual-key code of a key in the user's layout.
fn vk_of(key: Key) -> Option<u16> {
    // Letters and punctuation move with the layout; the numpad changes with Num Lock, where the
    // table is right.
    if matches!(key.to_keysym(), 0x21..=0xff)
        && let Some((code, extended)) = key.to_windows_scancode()
    {
        let code = u32::from(code) | if extended { 0xe000 } else { 0 };
        // SAFETY: plain numbers.
        let vk = unsafe { MapVirtualKeyW(code, MAPVK_VSC_TO_VK_EX) };
        if let Ok(vk @ 1..) = u16::try_from(vk) {
            return Some(vk);
        }
    }
    key.to_windows_vk()
}

fn is_down(vk: u16) -> bool {
    // SAFETY: a plain number. The sign bit says that it is down now.
    unsafe { GetAsyncKeyState(vk.into()) < 0 }
}

/// Whether the hooks hear of the keys. They do not on the lock screen and the one of UAC.
fn is_desktop_ours() -> bool {
    // SAFETY: plain numbers, and the handle is closed once.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return false;
        }
        CloseDesktop(desktop);
    }
    true
}

/// Removed when dropped.
struct Hook(HHOOK);

impl Hook {
    fn install(kind: WINDOWS_HOOK_ID, procedure: HOOKPROC) -> Result<Self, String> {
        // SAFETY: the procedure has the signature of both kinds, lives as long as the program, and
        // is called on this thread, which has a message loop.
        let hook = unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            SetWindowsHookExW(kind, procedure, module, 0)
        };
        if hook.is_null() {
            let error = io::Error::last_os_error();
            log::error!("cannot install an input hook: {error}");
            return Err(format!("Windows refused the input hook: {error}."));
        }
        Ok(Self(hook))
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the hook is ours and is removed once.
        unsafe { UnhookWindowsHookEx(self.0) };
    }
}

/// A registered shortcut that the user holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeldKey {
    token: u64,
    key: Key,
    vk: u16,
    reading: Reading,
}

struct State {
    hub: Arc<Hub>,
    orders: Receiver<Order>,
    is_stopped: bool,
    hotkeys: Vec<Hotkey>,
    /// What the hotkeys are for.
    registered: Vec<Binding>,
    /// The further combinations that Windows did not give, by token.
    missing: BTreeMap<u64, Vec<(Shortcut, String)>>,
    next_id: i32,
    /// The registered shortcuts that are down.
    held: Vec<HeldKey>,
    /// Those whose key was already down when they were registered. Its repeats are no press.
    held_before: Vec<(u64, u16)>,
    /// Runs while something is held.
    timer: usize,
    /// Served by the hooks.
    watched: Vec<Binding>,
    matcher: Matcher,
    observe: Observe,
    keyboard: Option<Hook>,
    mouse: Option<Hook>,
    /// Keys whose press was kept from the other programs, which must not see the release either.
    swallowed: BTreeSet<Trigger>,
    /// When to give up on their releases, once the recording is over.
    let_go: Option<Instant>,
    /// The Ctrl that comes with AltGr is down.
    altgr_ctrl: bool,
}

thread_local! {
    /// Where the hook procedures find it: Windows calls them without any context.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// `None` when it is in use, which means that Windows called back from within a call of ours.
fn with_state<R>(run: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

fn run(state: State, ready: &Sender<u32>) {
    STATE.set(Some(state));
    // SAFETY: an all-zero MSG is valid, and it outlives the calls that write to it.
    let mut message: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: as above. This call makes the message queue.
    unsafe { PeekMessageW(&raw mut message, null_mut(), WM_USER, WM_USER, PM_NOREMOVE) };
    // SAFETY: always succeeds.
    let _ = ready.send(unsafe { GetCurrentThreadId() });
    // The hook procedures run inside GetMessageW.
    // SAFETY: as above.
    while unsafe { GetMessageW(&raw mut message, null_mut(), 0, 0) } > 0 {
        let go_on = with_state(|state| match message.message {
            WM_ORDERS => state.obey(),
            WM_HOTKEY => {
                state.hotkey(message.wParam, message.time);
                true
            }
            WM_TIMER => {
                state.check_held();
                true
            }
            _ => true,
        });
        if go_on == Some(false) {
            break;
        }
    }
    with_state(State::give_up);
    // Drops the hooks and hotkeys on this thread.
    STATE.set(None);
}

unsafe extern "system" fn on_key(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: with this code, Windows passes a KBDLLHOOKSTRUCT that lives during the call.
        let event = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        if with_state(|state| state.key(event)) == Some(true) {
            return 1;
        }
    }
    // SAFETY: passes on what we got. The first argument is ignored.
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

unsafe extern "system" fn on_mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: with this code, Windows passes an MSLLHOOKSTRUCT that lives during the call.
        let event = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        with_state(|state| state.click(message as u32, event));
    }
    // SAFETY: as above.
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

/// Whether an event is no key of the user: the deck sent it, or it is a character that a program
/// inserts, whose code is then in place of the scan code.
fn is_foreign(event: &KBDLLHOOKSTRUCT) -> bool {
    event.dwExtraInfo == INJECTED_MARKER || event.vkCode == u32::from(VK_PACKET)
}

/// The key of a hook event.
fn key_of(event: &KBDLLHOOKSTRUCT) -> Option<Key> {
    let extended = event.flags & LLKHF_EXTENDED != 0;
    let code = u16::try_from(event.scanCode).ok()?;
    let vk = u16::try_from(event.vkCode).ok()?;
    // Simulated keys often have no scan code.
    let by_code = (code != 0).then(|| Key::from_windows_scancode(code, extended));
    by_code
        .flatten()
        .or_else(|| Key::from_windows_vk_extended(vk, extended))
}

/// The button of a hook event, and whether it went down.
fn button_of(message: u32, data: u32) -> Option<(MouseButton, bool)> {
    let extra = match data >> 16 {
        1 => Some(MouseButton::Back),
        2 => Some(MouseButton::Forward),
        _ => None,
    };
    Some(match message {
        WM_LBUTTONDOWN => (MouseButton::Left, true),
        WM_LBUTTONUP => (MouseButton::Left, false),
        WM_RBUTTONDOWN => (MouseButton::Right, true),
        WM_RBUTTONUP => (MouseButton::Right, false),
        WM_MBUTTONDOWN => (MouseButton::Middle, true),
        WM_MBUTTONUP => (MouseButton::Middle, false),
        WM_XBUTTONDOWN => (extra?, true),
        WM_XBUTTONUP => (extra?, false),
        _ => return None,
    })
}

impl State {
    fn new(hub: Arc<Hub>, orders: Receiver<Order>) -> Self {
        Self {
            hub,
            orders,
            is_stopped: false,
            hotkeys: Vec::new(),
            registered: Vec::new(),
            missing: BTreeMap::new(),
            next_id: 0,
            held: Vec::new(),
            held_before: Vec::new(),
            timer: 0,
            watched: Vec::new(),
            matcher: Matcher::default(),
            observe: Observe::default(),
            keyboard: None,
            mouse: None,
            swallowed: BTreeSet::new(),
            let_go: None,
            altgr_ctrl: false,
        }
    }

    /// False to stop.
    fn obey(&mut self) -> bool {
        while let Ok(order) = self.orders.try_recv() {
            match order {
                Order::Stop => {
                    self.is_stopped = true;
                    return false;
                }
                Order::Observe(observe) => {
                    self.observe = observe;
                    let is_over = !observe.exclusive && !self.swallowed.is_empty();
                    self.let_go = is_over.then(|| Instant::now() + LET_GO);
                    if let Err(why) = self.update_hooks()
                        && observe.all
                    {
                        self.hub.cannot_observe(BackendKind::WindowsHook, &why);
                    }
                    self.start_timer();
                }
                Order::Bind(BackendKind::WindowsHotkey, bindings) => self.register(&bindings),
                Order::Lift(tokens, done) => {
                    let hotkeys = self.hotkeys.iter_mut();
                    for hotkey in hotkeys.filter(|it| tokens.contains(&it.token)) {
                        hotkey.give_back();
                    }
                    let _ = done.send(());
                }
                Order::Restore(tokens) => self.restore(&tokens),
                Order::Bind(_, bindings) => {
                    let list =
                        (bindings.iter()).flat_map(|it| it.all_keys().map(|keys| (keys, it.token)));
                    self.matcher.set_bindings(list);
                    self.watched = bindings;
                    let state = match self.update_hooks() {
                        Ok(()) => BackendState::Active(None),
                        Err(why) => BackendState::Failed(why),
                    };
                    for binding in &self.watched {
                        (self.hub).report(BackendKind::WindowsHook, binding.token, state.clone());
                    }
                }
            }
        }
        true
    }

    /// Says that nothing works any more, unless the thread was told to stop.
    fn give_up(&mut self) {
        if self.is_stopped {
            return;
        }
        let why = cannot_listen("its thread ended");
        log::error!("{why}");
        (self.hub.own_input()).set_in_force(Source::WindowsHotkey, Vec::new());
        let fail = |kind, token| (self.hub).report(kind, token, BackendState::Failed(why.clone()));
        self.hub.cannot_observe(BackendKind::WindowsHook, &why);
        for binding in &self.registered {
            fail(BackendKind::WindowsHotkey, binding.token);
        }
        for binding in &self.watched {
            fail(BackendKind::WindowsHook, binding.token);
        }
        // Orders that came in meanwhile, not least because of the above.
        while let Ok(order) = self.orders.try_recv() {
            match order {
                Order::Bind(kind, bindings) => {
                    bindings.iter().for_each(|it| fail(kind, it.token));
                }
                Order::Observe(observe) if observe.all => {
                    self.hub.cannot_observe(BackendKind::WindowsHook, &why);
                }
                Order::Observe(_) | Order::Lift(..) | Order::Restore(_) => {}
                Order::Stop => return,
            }
        }
    }

    fn register(&mut self, bindings: &[Binding]) {
        self.hotkeys
            .retain(|hotkey| bindings.iter().any(|it| it.token == hotkey.token));
        self.held
            .retain(|held| bindings.iter().any(|it| it.token == held.token));
        self.held_before
            .retain(|(token, _)| bindings.iter().any(|it| it.token == *token));
        self.missing
            .retain(|token, _| bindings.iter().any(|it| it.token == *token));
        self.registered = bindings.to_vec();
        let mut reports = Vec::new();
        for binding in bindings {
            if self.hotkeys.iter().any(|it| it.token == binding.token) {
                continue;
            }
            let mut state = None;
            let mut missing = Vec::new();
            for keys in binding.all_keys() {
                // Programs may use the ids up to 0xBFFF.
                self.next_id = self.next_id % 0xbfff + 1;
                match Hotkey::register(self.next_id, binding.token, keys) {
                    Ok(hotkey) => {
                        let held = (hotkey.token, hotkey.vk);
                        if is_down(hotkey.vk) && !self.held_before.contains(&held) {
                            self.held_before.push(held);
                        }
                        self.hotkeys.push(hotkey);
                    }
                    Err(why) if keys == binding.shortcut => {
                        // The hook gets the binding, with all its combinations.
                        state = Some(BackendState::Failed(why.sentence()));
                        break;
                    }
                    Err(why) => missing.push((keys, why.reason())),
                }
            }
            let state = state.unwrap_or_else(|| {
                self.missing.insert(binding.token, missing.clone());
                active_without(binding, missing)
            });
            reports.push((binding.token, state));
        }
        self.say_what_is_in_force();
        for (token, state) in reports {
            (self.hub).report(BackendKind::WindowsHotkey, token, state);
        }
        let _ = self.update_hooks();
        self.start_timer();
    }

    fn say_what_is_in_force(&self) {
        let mut keys: BTreeMap<u64, Vec<Shortcut>> = BTreeMap::new();
        for hotkey in &self.hotkeys {
            let keys = keys.entry(hotkey.token).or_default();
            keys.extend(same_for_windows(hotkey.shortcut));
        }
        let known = |(token, keys)| InForce {
            token,
            keys: Keys::Known(keys),
        };
        let hotkeys = keys.into_iter().map(known).collect();
        (self.hub.own_input()).set_in_force(Source::WindowsHotkey, hotkeys);
    }

    /// Registers shortcuts again that were given back.
    fn restore(&mut self, tokens: &[u64]) {
        let mut lost = Vec::new();
        let mut partly = BTreeSet::new();
        let (registered, missing) = (&self.registered, &mut self.missing);
        self.hotkeys.retain_mut(|hotkey| {
            if !hotkey.is_away || !tokens.contains(&hotkey.token) {
                return true;
            }
            match hotkey.take() {
                Ok(()) => true,
                Err(why) => {
                    log::warn!("{} did not come back", hotkey.shortcut);
                    let is_own =
                        |it: &Binding| it.token == hotkey.token && it.shortcut == hotkey.shortcut;
                    if registered.iter().any(is_own) {
                        lost.push((hotkey.token, why.sentence()));
                    } else {
                        let missing = missing.entry(hotkey.token).or_default();
                        missing.push((hotkey.shortcut, why.reason()));
                        partly.insert(hotkey.token);
                    }
                    false
                }
            }
        });
        if lost.is_empty() && partly.is_empty() {
            return;
        }
        // Without its own keys, none of a shortcut's other combinations stays.
        self.hotkeys
            .retain(|hotkey| !lost.iter().any(|(token, _)| *token == hotkey.token));
        partly.retain(|token| !lost.iter().any(|(gone, _)| gone == token));
        self.held
            .retain(|held| !lost.iter().any(|(token, _)| *token == held.token));
        self.say_what_is_in_force();
        for (token, why) in lost {
            let state = BackendState::Failed(why);
            (self.hub).report(BackendKind::WindowsHotkey, token, state);
        }
        for binding in (self.registered.iter()).filter(|it| partly.contains(&it.token)) {
            let missing = self.missing.get(&binding.token).cloned();
            let state = active_without(binding, missing.unwrap_or_default());
            (self.hub).report(BackendKind::WindowsHotkey, binding.token, state);
        }
        let _ = self.update_hooks();
    }

    /// Installs and removes the hooks as they are needed.
    fn update_hooks(&mut self) -> Result<(), String> {
        let has_mouse = |it: &Binding| it.shortcut.mouse().is_some();
        let keyboard = self.observe.all
            || !self.held.is_empty()
            || !self.swallowed.is_empty()
            || self.watched.iter().any(|it| !has_mouse(it));
        let mouse = self.observe.all || self.watched.iter().any(has_mouse);
        // The releases of what is held go unseen without the hook, so it must not count as held
        // when the hook is back.
        let lost = self.matcher.forget(|trigger| match trigger {
            Trigger::Key(_) => !keyboard,
            Trigger::Mouse(_) => !mouse,
        });
        for (token, down) in lost {
            (self.hub).input(BackendKind::WindowsHook, token, down, Instant::now());
        }
        if keyboard && self.keyboard.is_none() {
            self.altgr_ctrl = false;
            // The next repeat of a key that is already down must not look like a press.
            let is_held = |key: &Key| key.to_windows_vk().is_some_and(is_down);
            // The release of a key of ours will not be looked at.
            let is_ours = |key: &Key| self.hub.own_input().holds(*key);
            for key in Key::all().filter(|key| is_held(key) && !is_ours(key)) {
                self.matcher.assume_held(key.into());
            }
        }
        let mut result = Ok(());
        let hooks = [
            (
                &mut self.keyboard,
                keyboard,
                WH_KEYBOARD_LL,
                on_key as Procedure,
            ),
            (&mut self.mouse, mouse, WH_MOUSE_LL, on_mouse as Procedure),
        ];
        for (hook, wanted, kind, procedure) in hooks {
            if !wanted {
                *hook = None;
            } else if hook.is_none() {
                match Hook::install(kind, Some(procedure)) {
                    Ok(installed) => *hook = Some(installed),
                    Err(why) => result = Err(why),
                }
            }
        }
        result
    }

    /// `WM_HOTKEY`, sent at `tick`.
    fn hotkey(&mut self, id: WPARAM, tick: u32) {
        let hotkey = self
            .hotkeys
            .iter()
            .find(|it| usize::try_from(it.id) == Ok(id));
        let Some(&Hotkey { token, key, vk, .. }) = hotkey else {
            return;
        };
        let is_repeat = self.held.iter().any(|held| held.token == token)
            || self.held_before.iter().any(|(held, _)| *held == token);
        // The hook, which comes first, has seen which Enter it is.
        let numpad = Trigger::Key(Key::NumpadEnter);
        let is_other_enter = key == Key::Enter
            && self.matcher.is_held(numpad)
            && (self.watched.iter()).any(|it| it.shortcut.trigger == numpad);
        if is_repeat || is_other_enter {
            return;
        }
        let kind = BackendKind::WindowsHotkey;
        if !(self.hub).reported(kind, token, true, Instant::now(), Some(tick)) {
            return;
        }
        self.held.push(HeldKey {
            token,
            key,
            vk,
            reading: Reading::default(),
        });
        let _ = self.update_hooks();
        self.start_timer();
    }

    fn needs_timer(&self) -> bool {
        !self.held.is_empty() || !self.held_before.is_empty() || self.let_go.is_some()
    }

    fn start_timer(&mut self) {
        if self.timer == 0 && self.needs_timer() {
            // SAFETY: plain numbers; without a window the message goes to this thread.
            self.timer = unsafe { SetTimer(null_mut(), 0, CHECK_EVERY, None) };
        }
    }

    /// Releases the registered shortcuts for which `is_up` holds.
    fn release(&mut self, mut is_up: impl FnMut(&mut HeldKey) -> bool) {
        let hub = &self.hub;
        self.held.retain_mut(|held| {
            let up = is_up(held);
            if up {
                let kind = BackendKind::WindowsHotkey;
                hub.input(kind, held.token, false, Instant::now());
            }
            !up
        });
    }

    /// `WM_TIMER`: finds the releases that the hook missed, and puts the hook away.
    fn check_held(&mut self) {
        let is_sure = |held: &HeldKey| held.reading == Reading::Sure;
        // Only asked where it matters.
        let hears_releases =
            self.held.iter().all(is_sure) || (self.keyboard.is_some() && is_desktop_ours());
        let now = Instant::now();
        self.release(|held| {
            let is_down = is_down(held.vk);
            held.reading.is_over(is_down, hears_releases, now)
        });
        self.held_before.retain(|&(_, vk)| is_down(vk));
        if self.let_go.is_some_and(|at| at <= Instant::now()) {
            self.swallowed.clear();
        }
        if self.swallowed.is_empty() {
            self.let_go = None;
        }
        if !self.needs_timer() {
            if self.timer != 0 {
                // SAFETY: the timer is ours.
                unsafe { KillTimer(null_mut(), self.timer) };
                self.timer = 0;
            }
            // Not in the hook procedure, which must not remove its own hook.
            let _ = self.update_hooks();
        }
    }

    /// True to keep the key from the other programs.
    fn key(&mut self, event: &KBDLLHOOKSTRUCT) -> bool {
        if is_foreign(event) {
            if event.dwExtraInfo == INJECTED_MARKER {
                self.sent(event);
            }
            return false;
        }
        if event.scanCode == ALTGR_CTRL {
            self.altgr_ctrl = event.flags & LLKHF_UP == 0;
            return false;
        }
        let Some(key) = key_of(event) else {
            return false;
        };
        let down = event.flags & LLKHF_UP == 0;
        if !down {
            self.release(|held| held.key == key);
            // They share a code, so a new hook takes one that is down for both.
            let twin = match key {
                Key::Enter => Some(Trigger::Key(Key::NumpadEnter)),
                Key::NumpadEnter => Some(Trigger::Key(Key::Enter)),
                _ => None,
            };
            for (token, down) in self.matcher.forget(|held| Some(held) == twin) {
                (self.hub).input(BackendKind::WindowsHook, token, down, Instant::now());
            }
        }
        let trigger = Trigger::Key(key);
        let taken = self.input(trigger, down);
        if down {
            // A repeat follows what happened to the press.
            if taken && self.observe.exclusive {
                self.swallowed.insert(trigger);
            }
            let is_swallowed = self.swallowed.contains(&trigger);
            if is_swallowed && let Some(at) = &mut self.let_go {
                *at = Instant::now() + LET_GO;
            }
            is_swallowed
        } else {
            self.swallowed.remove(&trigger)
        }
    }

    /// The deck pressed or released a key. The one of the user may be down as well.
    fn sent(&mut self, event: &KBDLLHOOKSTRUCT) {
        let (down, now) = (event.flags & LLKHF_UP == 0, Instant::now());
        let key = key_of(event);
        for held in &mut self.held {
            if Some(held.key) == key || u32::from(held.vk) == event.vkCode {
                held.reading.sent(down, now);
            }
        }
    }

    fn click(&mut self, message: u32, event: &MSLLHOOKSTRUCT) {
        if event.dwExtraInfo == INJECTED_MARKER {
            return;
        }
        if let Some((button, down)) = button_of(message, event.mouseData) {
            self.input(button.into(), down);
        }
    }

    /// True if a recording took it.
    fn input(&mut self, trigger: Trigger, down: bool) -> bool {
        let at = Instant::now();
        let modifiers = self.modifiers(trigger);
        let Some(hits) = self.matcher.input(trigger, down, Some(modifiers)) else {
            return false;
        };
        let kind = BackendKind::WindowsHook;
        let taken = self.observe.all && self.hub.observed(kind, trigger, down, at, modifiers);
        for (token, down) in hits {
            if !(taken && down) {
                self.hub.input(kind, token, down, at);
            }
        }
        taken
    }

    /// The modifiers held besides `except`. Windows is asked, as the hooks can miss a release;
    /// but it does not know of the keys that were swallowed.
    fn modifiers(&self, except: Trigger) -> Modifiers {
        // A Ctrl that the user holds as well was seen on its own.
        let is_fake = self.altgr_ctrl && !self.matcher.is_held(Key::ControlLeft.into());
        modifiers_besides(except, is_fake, |key| {
            self.swallowed.contains(&Trigger::Key(key)) || key.to_windows_vk().is_some_and(is_down)
        })
    }
}

/// The modifiers that are down besides `except`. With `altgr_ctrl` the left Ctrl is the one that
/// Windows makes up for AltGr. It belongs to shortcuts typed with AltGr, which for Windows is
/// Ctrl+Alt, but AltGr itself is pressed alone.
fn modifiers_besides(
    except: Trigger,
    altgr_ctrl: bool,
    is_down: impl Fn(Key) -> bool,
) -> Modifiers {
    let is_altgr = except == Trigger::Key(Key::AltRight);
    Key::all()
        .filter(|key| key.as_modifier().is_some())
        .filter(|&key| Trigger::Key(key) != except)
        .filter(|&key| !(altgr_ctrl && is_altgr && key == Key::ControlLeft))
        .filter(|&key| is_down(key))
        .collect()
}

type Procedure = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;

impl Drop for State {
    fn drop(&mut self) {
        if self.timer != 0 {
            // SAFETY: the timer is ours, and this is its thread.
            unsafe { KillTimer(null_mut(), self.timer) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::injected::OwnInput;

    fn event(vk: u32, code: u32, flags: u32) -> KBDLLHOOKSTRUCT {
        KBDLLHOOKSTRUCT {
            vkCode: vk,
            scanCode: code,
            flags,
            time: 0,
            dwExtraInfo: 0,
        }
    }

    #[test]
    fn reads_hook_events() {
        // On AZERTY the key right of Tab is VK_A, but still the same key.
        assert_eq!(key_of(&event(0x41, 0x10, 0)), Some(Key::Q));
        assert_eq!(
            key_of(&event(0x0d, 0x1c, LLKHF_EXTENDED)),
            Some(Key::NumpadEnter)
        );
        assert_eq!(key_of(&event(0x78, 0, 0)), Some(Key::F9));
        // The characters "A", which has the scan code of F7, and "*", that of the left Shift.
        assert!(is_foreign(&event(VK_PACKET.into(), 0x41, 0)));
        assert!(is_foreign(&event(VK_PACKET.into(), 0x2a, LLKHF_UP)));
        let marked = KBDLLHOOKSTRUCT {
            dwExtraInfo: INJECTED_MARKER,
            ..event(0x41, 0x1e, 0)
        };
        assert!(is_foreign(&marked) && !is_foreign(&event(0x41, 0x1e, 0)));
        let back = Some((MouseButton::Back, true));
        assert_eq!(button_of(WM_XBUTTONDOWN, 1 << 16), back);
        assert_eq!(button_of(WM_XBUTTONUP, 3 << 16), None);
        assert_eq!(button_of(0x0200, 0), None);
    }

    #[test]
    fn altgr_alone_is_a_lone_modifier() {
        use crate::matcher::{CaptureFilter, CaptureStep};
        let altgr = Trigger::Key(Key::AltRight);
        // What GetAsyncKeyState says after the made-up Ctrl.
        let ctrl = |key| key == Key::ControlLeft;
        let held = modifiers_besides(altgr, true, ctrl);
        assert_eq!(held, Modifiers::NONE);
        let mut filter = CaptureFilter::new(true);
        filter.input(altgr, true, held);
        let done = CaptureStep::Done(Shortcut::new(Modifiers::NONE, Key::AltRight));
        assert_eq!(filter.input(altgr, false, Modifiers::NONE), done);

        // A real Ctrl counts, and so does either for a key typed with AltGr.
        assert_eq!(modifiers_besides(altgr, false, ctrl), Modifiers::CTRL);
        let both = |key| matches!(key, Key::ControlLeft | Key::AltRight);
        let held = modifiers_besides(Key::Q.into(), true, both);
        assert_eq!(held, Modifiers::CTRL | Modifiers::ALT);
    }

    #[test]
    fn the_numpads_enter_is_left_to_the_hook() {
        let hub = Arc::new(Hub::new());
        let thread = Arc::new(MessageThread::start(&hub));
        let backend = |kind| Windows {
            kind,
            thread: Arc::clone(&thread),
            _gate: Arc::new(HotkeyGate(Arc::downgrade(&thread))),
        };
        let (hotkey, hook) = (
            backend(BackendKind::WindowsHotkey),
            backend(BackendKind::WindowsHook),
        );
        let numpad = Shortcut::new(Modifiers::CTRL, Key::NumpadEnter);
        assert!(!hotkey.supports(numpad) && hook.supports(numpad));
        assert!(hotkey.supports(Shortcut::new(Modifiers::CTRL, Key::Enter)));
    }

    /// A thread's state that registers nothing with Windows.
    fn state(keys: &[&str]) -> (State, Vec<u64>, flume::Receiver<crate::HotkeyEvent>) {
        let own = OwnInput::with_clock(|| 5_000);
        let hub = Arc::new(Hub::with_own_input(own));
        hub.set_backends(Vec::new());
        let kind = BackendKind::WindowsHotkey;
        let events = hub.events();
        let (_, orders) = flume::unbounded();
        let mut state = State::new(Arc::clone(&hub), orders);
        for (keys, id) in keys.iter().zip(1..) {
            let shortcut: Shortcut = keys.parse().unwrap();
            let spec = crate::HotkeySpec::new(*keys, shortcut, "");
            let _ = hub.update(false, |router, _| router.insert(spec, vec![kind]));
            let key = shortcut.key().unwrap();
            let vk = key.to_windows_vk().unwrap();
            let token = u64::try_from(id).unwrap();
            state.hotkeys.push(Hotkey {
                id,
                token,
                shortcut,
                key,
                vk,
                is_away: true,
            });
            hub.report(kind, token, BackendState::Active(None));
        }
        state.say_what_is_in_force();
        let tokens = state.hotkeys.iter().map(|it| it.token).collect();
        (state, tokens, events)
    }

    /// The keys of a binding, which all have the same token.
    #[test]
    fn all_combinations_of_a_shortcut_are_one_for_the_decks_own_keys() {
        let (mut state, tokens, _) = state(&["F13", "F14"]);
        let own = &state.hotkeys[0];
        let more = Hotkey {
            id: 9,
            token: own.token,
            shortcut: "Ctrl+F13".parse().unwrap(),
            key: own.key,
            vk: own.vk,
            is_away: true,
        };
        state.hotkeys.push(more);
        state.say_what_is_in_force();
        let keys = state.hub.own_input().keys_of(tokens[0]);
        let expected = ["F13", "Ctrl+F13"].map(|keys| keys.parse().unwrap());
        assert_eq!(keys, Some(Keys::Known(expected.to_vec())));
    }

    fn marked(vk: u32, flags: u32) -> KBDLLHOOKSTRUCT {
        KBDLLHOOKSTRUCT {
            dwExtraInfo: INJECTED_MARKER,
            ..event(vk, 0, flags)
        }
    }

    #[test]
    #[ignore = "installs an input hook: run only when asked by the user"]
    fn a_press_that_was_queued_before_the_lift_counts() {
        let (mut state, _, events) = state(&["F13"]);
        // It is away, as after `Order::Lift`, and the message comes only now.
        assert!(state.hotkeys[0].is_away);
        state.hotkey(1, 4_000);
        assert_eq!(events.drain().count(), 1);
        assert_eq!(state.held.len(), 1);
    }

    #[test]
    fn our_own_key_up_does_not_end_a_hold() {
        let (mut state, tokens, _) = state(&["F13"]);
        state.held.push(HeldKey {
            token: tokens[0],
            key: Key::F13,
            vk: 0x7c,
            reading: Reading::default(),
        });
        assert!(!state.key(&marked(0x7c, 0)));
        assert_eq!(state.held[0].reading, Reading::Ours);
        assert!(!state.key(&marked(0x7c, LLKHF_UP)));
        assert!(matches!(state.held[0].reading, Reading::LetGo(_)));
        // The user's own does.
        state.key(&event(0x7c, 0, LLKHF_UP));
        assert!(state.held.is_empty());
    }

    #[test]
    fn keys_that_windows_takes_for_one_are_all_named() {
        let names = |keys: &str| same_for_windows(keys.parse().unwrap());
        assert_eq!(names("F13").len(), 1);
        let enter = names("Ctrl+Enter");
        assert_eq!(enter[1], Shortcut::new(Modifiers::CTRL, Key::NumpadEnter));
    }
}
