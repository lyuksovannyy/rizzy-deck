//! Shortcuts from an X11 server.
//!
//! Keys are grabbed (`XGrabKey`), so the focused program does not get them. Mouse buttons and lone
//! modifiers are only watched, through the raw events of XInput 2, which also serve recordings
//! and [`raw_events`](crate::HotkeyManager::raw_events). None of this needs a permission.
//!
//! Under Wayland the X11 server only hears of input while one of its own windows has the focus, so
//! this backend is not used there unless the configuration asks for it.

use super::sys::{self, Waker};
use crate::hub::{Backend, Hub, Observe};
use crate::matcher::Matcher;
use crate::router::{BackendState, Binding};
use crate::types::{BackendStatus, is_observed_only};
use crate::{BackendKind, HotkeyError};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::{Shortcut, Trigger};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use x11rb::connection::Connection as _;
use x11rb::errors::ReplyError;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, GrabStatus, ModMask, Window};
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::RustConnection;

const KIND: BackendKind = BackendKind::X11;
/// X11 counts evdev codes from 8.
const CODE_OFFSET: u16 = 8;
const RECONNECT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Orders {
    stop: bool,
    bindings: Option<Vec<Binding>>,
    observe: Observe,
}

struct Worker {
    waker: Waker,
    orders: Arc<Mutex<Orders>>,
    thread: JoinHandle<()>,
}

/// The backend. Its thread and connection start with the first binding.
pub(super) struct X11 {
    hub: Arc<Hub>,
    worker: Option<Worker>,
    /// Why there is no server to talk to.
    problem: Option<String>,
}

impl X11 {
    pub fn new(hub: &Arc<Hub>) -> Self {
        let problem = Server::connect().err();
        Self {
            hub: Arc::clone(hub),
            worker: None,
            problem: problem.map(|error| format!("The X11 server cannot be used: {error}.")),
        }
    }

    fn order(&mut self, change: impl FnOnce(&mut Orders)) {
        if self.worker.is_none() {
            match self.start() {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => log::error!("cannot start the X11 thread: {error}"),
            }
        }
        if let Some(worker) = &self.worker {
            change(&mut worker.orders.lock());
            worker.waker.wake();
        }
    }

    fn start(&self) -> io::Result<Worker> {
        let (waker, wake) = Waker::new()?;
        let orders = Arc::new(Mutex::new(Orders::default()));
        let client = Client {
            hub: Arc::clone(&self.hub),
            orders: Arc::clone(&orders),
            wake,
            bindings: Vec::new(),
            observe: Observe::default(),
            matcher: Matcher::default(),
        };
        let thread = std::thread::Builder::new()
            .name("hotkeys-x11".to_owned())
            .spawn(move || client.run())?;
        Ok(Worker {
            waker,
            orders,
            thread,
        })
    }
}

impl Backend for X11 {
    fn kind(&self) -> BackendKind {
        KIND
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        match shortcut.trigger {
            Trigger::Key(key) => keycode(key).is_some(),
            Trigger::Mouse(button) => button.to_x11().is_some(),
        }
    }

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) {
        if self.worker.is_some() || !bindings.is_empty() {
            self.order(|orders| orders.bindings = Some(bindings));
        }
    }

    fn status(&self) -> BackendStatus {
        BackendStatus {
            backend: KIND,
            available: self.problem.is_none(),
            message: self.problem.clone().unwrap_or_else(|| {
                "Grabs keys from the X11 server and watches mouse buttons.".to_owned()
            }),
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        match &self.problem {
            None => Ok(()),
            Some(problem) => Err(HotkeyError::System(
                problem.trim_end_matches('.').to_owned(),
            )),
        }
    }

    fn observe(&mut self, observe: Observe) {
        if self.worker.is_some() || observe.all {
            self.order(|orders| orders.observe = observe);
        }
    }
}

impl Drop for X11 {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.orders.lock().stop = true;
            worker.waker.wake();
            let _ = worker.thread.join();
        }
    }
}

fn keycode(key: Key) -> Option<u8> {
    u8::try_from(key.to_evdev() + CODE_OFFSET).ok()
}

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Which bits of the modifier state mean what on this server.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModifierBits {
    bits: [(Modifiers, u16); 4],
    /// Num Lock, Scroll Lock and Caps Lock, which must not matter.
    locks: Vec<u16>,
}

impl ModifierBits {
    /// `keycodes` lists `per_modifier` keys for each of Shift, Lock, Control and Mod1 to Mod5.
    fn new(keycodes: &[u8], per_modifier: u8) -> Self {
        let bit_of = |keys: &[Key]| {
            (keycodes
                .chunks(usize::from(per_modifier.max(1)))
                .zip(0u16..8))
            .filter(|(codes, _)| {
                let mut wanted = keys.iter().filter_map(|key| keycode(*key));
                wanted.any(|code| codes.contains(&code))
            })
            .map(|(_, index)| 1 << index)
            // Shift, Lock and Control always have the same bits.
            .find(|bit| *bit > u16::from(ModMask::CONTROL))
        };
        let locks = [bit_of(&[Key::NumLock]), bit_of(&[Key::ScrollLock])];
        Self {
            bits: [
                (Modifiers::SHIFT, u16::from(ModMask::SHIFT)),
                (Modifiers::CTRL, u16::from(ModMask::CONTROL)),
                (
                    Modifiers::ALT,
                    bit_of(&[Key::AltLeft]).unwrap_or(u16::from(ModMask::M1)),
                ),
                (
                    Modifiers::META,
                    bit_of(&[Key::MetaLeft, Key::MetaRight]).unwrap_or(u16::from(ModMask::M4)),
                ),
            ],
            locks: std::iter::once(u16::from(ModMask::LOCK))
                .chain(locks.into_iter().flatten())
                .collect(),
        }
    }

    fn mask_of(&self, modifiers: Modifiers) -> u16 {
        let held = self.bits.iter().filter(|(one, _)| modifiers.contains(*one));
        held.fold(0, |mask, (_, bit)| mask | bit)
    }

    fn modifiers_in(&self, state: u16) -> Modifiers {
        let held = self.bits.iter().filter(|(_, bit)| state & bit != 0);
        held.fold(Modifiers::NONE, |all, (one, _)| all | *one)
    }

    /// Every way the locks can be on. A grab is for one exact state.
    fn lock_states(&self) -> Vec<u16> {
        self.locks.iter().fold(vec![0], |states, lock| {
            let with = states.iter().map(|state| state | lock);
            let mut all: Vec<u16> = states.iter().copied().chain(with).collect();
            all.sort_unstable();
            all.dedup();
            all
        })
    }
}

struct Server {
    connection: RustConnection,
    /// For the raw events. The server keeps them from a client while that client has a key or the
    /// keyboard grabbed, so this must not be the connection that grabs.
    raw: RustConnection,
    roots: Vec<Window>,
    modifiers: ModifierBits,
}

impl Server {
    fn connect() -> Result<Self, Error> {
        let (connection, _) = x11rb::connect(None)?;
        let roots = connection.setup().roots.iter().map(|screen| screen.root);
        let roots = roots.collect();
        connection.xkb_use_extension(1, 0)?.reply()?;
        // Without it, a held key looks as if it were released before every repeat.
        let repeat = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let keyboard = u16::from(xkb::ID::USE_CORE_KBD);
        let none = xkb::BoolCtrl::default();
        connection
            .xkb_per_client_flags(keyboard, repeat, repeat, none, none, none)?
            .reply()?;
        let (raw, _) = x11rb::connect(None)?;
        // Since 2.1, raw events also come while another client has a grab.
        raw.xinput_xi_query_version(2, 2)?.reply()?;
        let modifiers = Self::read_modifiers(&connection)?;
        Ok(Self {
            connection,
            raw,
            roots,
            modifiers,
        })
    }

    fn read_modifiers(connection: &RustConnection) -> Result<ModifierBits, Error> {
        let mapping = connection.get_modifier_mapping()?.reply()?;
        let per_modifier = mapping.keycodes_per_modifier();
        Ok(ModifierBits::new(&mapping.keycodes, per_modifier))
    }

    /// Takes a key on every screen. The error is for the user.
    fn grab(&self, code: u8, mask: u16) -> Result<(), String> {
        for &root in &self.roots {
            for locks in self.modifiers.lock_states() {
                let mask = ModMask::from(mask | locks);
                let result = (self.connection)
                    .grab_key(false, root, mask, code, GrabMode::ASYNC, GrabMode::ASYNC)
                    .map_err(ReplyError::from)
                    .and_then(|cookie| cookie.check());
                match result {
                    Ok(()) => {}
                    Err(ReplyError::X11Error(error)) if error.error_kind == ErrorKind::Access => {
                        return Err("Another program already has this shortcut.".to_owned());
                    }
                    Err(error) => return Err(format!("The X11 server refused it: {error}.")),
                }
            }
        }
        Ok(())
    }

    fn ungrab(&self, code: u8, mask: u16) -> Result<(), Error> {
        for &root in &self.roots {
            for locks in self.modifiers.lock_states() {
                let mask = ModMask::from(mask | locks);
                self.connection.ungrab_key(code, root, mask)?;
            }
        }
        Ok(())
    }

    fn watch(&self, on: bool) -> Result<(), Error> {
        use xinput::XIEventMask as Mask;
        let mask = if on {
            Mask::RAW_KEY_PRESS
                | Mask::RAW_KEY_RELEASE
                | Mask::RAW_BUTTON_PRESS
                | Mask::RAW_BUTTON_RELEASE
        } else {
            Mask::default()
        };
        for &root in &self.roots {
            let masks = [xinput::EventMask {
                deviceid: xinput::Device::ALL_MASTER.into(),
                mask: vec![mask],
            }];
            self.raw.xinput_xi_select_events(root, &masks)?;
        }
        Ok(())
    }

    fn keys_down(&self) -> Result<Vec<Key>, Error> {
        let map = self.connection.query_keymap()?.reply()?.keys;
        let is_down = |code: &u16| map[usize::from(code / 8)] & (1 << (code % 8)) != 0;
        let codes = (CODE_OFFSET..256).filter(is_down);
        Ok(codes
            .filter_map(|code| Key::from_evdev(code - CODE_OFFSET))
            .collect())
    }
}

struct Grab {
    code: u8,
    mask: u16,
    modifiers: Modifiers,
    token: u64,
}

/// The thread's side.
struct Client {
    hub: Arc<Hub>,
    orders: Arc<Mutex<Orders>>,
    wake: UnixStream,
    bindings: Vec<Binding>,
    observe: Observe,
    /// For what is watched rather than grabbed.
    matcher: Matcher,
}

/// What belongs to one connection.
struct Session {
    server: Server,
    grabs: Vec<Grab>,
    /// The binding each grabbed key pressed.
    pressed: HashMap<u8, u64>,
    watching: bool,
    keyboard_grabbed: bool,
}

impl Client {
    fn run(mut self) {
        loop {
            match Server::connect() {
                Ok(server) => match self.serve(server) {
                    Ok(()) => return,
                    Err(error) => self.fail(&format!("The X11 server is gone: {error}.")),
                },
                Err(error) => {
                    self.fail(&format!("The X11 server cannot be used: {error}."));
                }
            }
            // Orders wait in their place until the server is back.
            let deadline = Instant::now() + RECONNECT;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                if sys::poll(&[self.wake.as_fd()], Some(left)).is_err() {
                    return;
                }
                sys::drain(&self.wake);
                let mut orders = self.orders.lock();
                if orders.stop {
                    return;
                }
                if let Some(bindings) = orders.bindings.take() {
                    drop(orders);
                    self.bindings = bindings;
                    self.fail("The X11 server cannot be used.");
                }
            }
        }
    }

    fn fail(&mut self, why: &str) {
        for binding in &self.bindings {
            (self.hub).report(KIND, binding.token, BackendState::Failed(why.to_owned()));
        }
        self.matcher.reset();
    }

    /// Runs until it is stopped, which is no error, or the connection ends.
    fn serve(&mut self, server: Server) -> Result<(), Error> {
        let mut session = Session {
            server,
            grabs: Vec::new(),
            pressed: HashMap::new(),
            watching: false,
            keyboard_grabbed: false,
        };
        self.grab_all(&mut session)?;
        self.watch(&mut session)?;
        loop {
            // Handled before every wait: events can already be read while the socket is empty.
            // Raw events first, so that a recording gets a key before the binding it may have.
            while let Some(event) = session.server.raw.poll_for_event()? {
                self.handle(&mut session, &event)?;
            }
            while let Some(event) = session.server.connection.poll_for_event()? {
                self.handle(&mut session, &event)?;
            }
            session.server.raw.flush()?;
            session.server.connection.flush()?;
            let ready = {
                let raw = session.server.raw.stream().as_fd();
                let socket = session.server.connection.stream().as_fd();
                sys::poll(&[self.wake.as_fd(), socket, raw], None)?
            };
            if ready[0] {
                sys::drain(&self.wake);
                let (bindings, observe) = {
                    let mut orders = self.orders.lock();
                    if orders.stop {
                        // Closing the connection gives everything back.
                        return Ok(());
                    }
                    (orders.bindings.take(), orders.observe)
                };
                if let Some(bindings) = bindings {
                    self.bindings = bindings;
                    self.grab_all(&mut session)?;
                }
                self.observe = observe;
                self.watch(&mut session)?;
            }
        }
    }

    /// Brings the grabs in line with the bindings.
    fn grab_all(&mut self, session: &mut Session) -> Result<(), Error> {
        let Session { server, grabs, .. } = session;
        let is_wanted = |grab: &Grab| self.bindings.iter().any(|it| it.token == grab.token);
        for grab in grabs.iter().filter(|grab| !is_wanted(grab)) {
            server.ungrab(grab.code, grab.mask)?;
        }
        grabs.retain(is_wanted);
        for binding in &self.bindings {
            let shortcut = binding.shortcut;
            let state = match shortcut.key().and_then(keycode) {
                Some(code) if !is_observed_only(shortcut) => {
                    if grabs.iter().any(|grab| grab.token == binding.token) {
                        continue;
                    }
                    let mask = server.modifiers.mask_of(shortcut.modifiers);
                    match server.grab(code, mask) {
                        Ok(()) => {
                            grabs.push(Grab {
                                code,
                                mask,
                                modifiers: shortcut.modifiers,
                                token: binding.token,
                            });
                            BackendState::Active(None)
                        }
                        Err(why) => {
                            // Some of the lock states may have worked.
                            server.ungrab(code, mask)?;
                            BackendState::Failed(why)
                        }
                    }
                }
                _ => BackendState::Active(None),
            };
            self.hub.report(KIND, binding.token, state);
        }
        let watched = self
            .bindings
            .iter()
            .filter(|it| is_observed_only(it.shortcut));
        self.matcher
            .set_bindings(watched.map(|it| (it.shortcut, it.token)));
        Ok(())
    }

    /// Turns the raw events on while something needs them.
    fn watch(&mut self, session: &mut Session) -> Result<(), Error> {
        let watched = self.bindings.iter().any(|it| is_observed_only(it.shortcut));
        let wanted = self.observe.all || watched;
        if wanted != session.watching {
            session.server.watch(wanted)?;
            session.watching = wanted;
            for (token, down) in self.matcher.reset() {
                self.hub.input(KIND, token, down, Instant::now());
            }
            if wanted {
                for key in session.server.keys_down()? {
                    self.matcher.assume_held(key.into());
                }
            }
        }
        let connection = &session.server.connection;
        if self.observe.exclusive && !session.keyboard_grabbed {
            let (root, mode) = (session.server.roots[0], GrabMode::ASYNC);
            let grab = connection.grab_keyboard(false, root, x11rb::CURRENT_TIME, mode, mode)?;
            let status = grab.reply()?.status;
            session.keyboard_grabbed = status == GrabStatus::SUCCESS;
            if !session.keyboard_grabbed {
                log::debug!("cannot grab the keyboard: {status:?}");
            }
        } else if !self.observe.exclusive && session.keyboard_grabbed {
            connection.ungrab_keyboard(x11rb::CURRENT_TIME)?;
            session.keyboard_grabbed = false;
        }
        Ok(())
    }

    fn handle(&mut self, session: &mut Session, event: &Event) -> Result<(), Error> {
        let now = Instant::now();
        match event {
            Event::KeyPress(event) => {
                let held = session.server.modifiers.modifiers_in(event.state.into());
                let grab = (session.grabs.iter())
                    .find(|grab| grab.code == event.detail && grab.modifiers == held);
                if let Some(grab) = grab
                    && !session.pressed.contains_key(&event.detail)
                {
                    session.pressed.insert(event.detail, grab.token);
                    self.hub.input(KIND, grab.token, true, now);
                }
            }
            Event::KeyRelease(event) => {
                if let Some(token) = session.pressed.remove(&event.detail) {
                    self.hub.input(KIND, token, false, now);
                }
            }
            Event::XinputRawKeyPress(event) => self.raw_key(event.detail, true, now),
            Event::XinputRawKeyRelease(event) => self.raw_key(event.detail, false, now),
            Event::XinputRawButtonPress(event) => self.raw_button(event.detail, true, now),
            Event::XinputRawButtonRelease(event) => self.raw_button(event.detail, false, now),
            Event::MappingNotify(_) => {
                let modifiers = Server::read_modifiers(&session.server.connection)?;
                if modifiers != session.server.modifiers {
                    for grab in std::mem::take(&mut session.grabs) {
                        session.server.ungrab(grab.code, grab.mask)?;
                    }
                    session.server.modifiers = modifiers;
                    self.grab_all(session)?;
                }
            }
            Event::Error(error) => log::debug!("X11 error: {error:?}"),
            _ => {}
        }
        Ok(())
    }

    fn raw_key(&mut self, code: u32, down: bool, at: Instant) {
        let code = u16::try_from(code).ok();
        let code = code.and_then(|code| code.checked_sub(CODE_OFFSET));
        if let Some(key) = code.and_then(Key::from_evdev) {
            self.raw(key.into(), down, at);
        }
    }

    fn raw_button(&mut self, button: u32, down: bool, at: Instant) {
        let button = u8::try_from(button).ok().and_then(MouseButton::from_x11);
        if let Some(button) = button {
            self.raw(button.into(), down, at);
        }
    }

    fn raw(&mut self, trigger: Trigger, down: bool, at: Instant) {
        let Some(hits) = self.matcher.input(trigger, down, None) else {
            return;
        };
        let taken = self.observe.all && {
            let modifiers = self.matcher.modifiers(Some(trigger));
            self.hub.observed(KIND, trigger, down, at, modifiers)
        };
        for (token, down) in hits {
            if !(taken && down) {
                self.hub.input(KIND, token, down, at);
            }
        }
    }
}

#[cfg(test)]
#[path = "x11_tests.rs"]
mod tests;
