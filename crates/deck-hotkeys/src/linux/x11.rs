//! Shortcuts from an X11 server.
//!
//! Keys are grabbed (`XGrabKey`), so the focused program does not get them. Mouse buttons, lone
//! modifiers and keys to [pass through](crate::HotkeySpec::pass_through) are only watched, through
//! the raw events of XInput 2, which also serve recordings and
//! [`raw_events`](crate::HotkeyManager::raw_events). None of this needs a permission.
//!
//! A grab is for one exact state of the modifiers, so each further combination of a shortcut
//! ([`Binding::also`]) has grabs of its own. The binding is held by the key, whatever the modifiers do
//! meanwhile. While it is held, the server sends every other key here as well, and the focused program
//! gets none of them, also no Ctrl. That is so with a plain grab, too. Keys to pass through are not
//! grabbed, and then the program gets everything. The further combinations were not run on X11 yet.
//!
//! A grab takes the keys that the deck presses as well. So it is given back for as long as the deck
//! holds the key, which then reaches the focused program ([`deck_core::injected`]). What is watched
//! says which device it is from, and those of the deck are left out.
//!
//! Under Wayland the X11 server only hears of input while one of its own windows has the focus, so
//! this backend is not used there unless the configuration asks for it.

use super::sys::{self, Waker};
use super::worker::{Mailbox, News, Worker};
use crate::hub::{Backend, Hub, Observe};
use crate::matcher::Matcher;
use crate::router::{BackendState, Binding, active_without};
use crate::types::BackendStatus;
use crate::{BackendKind, HotkeyError};
use deck_core::injected::{
    DEVICE_NAME_PREFIX, Gate, InForce, KeyEffect, Keys, Lift, Lifted, OwnInput, Source,
};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::{Shortcut, Trigger};
use flume::{Receiver, Sender};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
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
/// After an exclusive recording the keyboard is kept until the recorded keys are up, but not for
/// longer than this.
const LET_GO: Duration = Duration::from_secs(10);
/// How often the keys are looked at meanwhile, in case a release goes unseen.
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// How long the deck waits for the user to let go of a key that it wants to press: the server takes no
/// second press of a key that is down.
const USER_HOLDS: Duration = Duration::from_millis(250);
/// How much longer than that the thread may take for its answer.
const ANSWER: Duration = Duration::from_millis(250);

/// Why a combination is [missing](crate::BindingStatus::missing).
const TAKEN: &str = "another program has it";

/// The backend. Its thread and connection start with the first binding.
pub(super) struct X11 {
    worker: Worker,
    /// [`OwnInput`] only knows it as long as this backend has it.
    _gate: Option<Arc<dyn Gate>>,
    /// Why there is no server to talk to.
    problem: Option<String>,
}

impl X11 {
    pub fn new(hub: &Arc<Hub>) -> Self {
        let problem = Server::connect().err();
        let for_thread = Arc::clone(hub);
        let (gate, asks) = match X11Gate::open() {
            Ok((gate, asks)) => (Some(gate), Some(Arc::new(asks))),
            Err(error) => {
                log::warn!("shortcuts cannot be lifted for the deck's own keys: {error}");
                (None, None)
            }
        };
        if let Some(gate) = &gate {
            hub.own_input().set_gate(Arc::downgrade(gate));
        }
        Self {
            worker: Worker::new(hub, KIND, "hotkeys-x11", move |mailbox| {
                Client::new(Arc::clone(&for_thread), mailbox, asks.clone()).run();
            }),
            _gate: gate,
            problem: problem.map(|error| format!("The X11 server cannot be used: {error}.")),
        }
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

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) -> Result<(), String> {
        self.worker.apply(bindings)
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

    fn observe(&mut self, observe: Observe) -> Result<(), String> {
        self.worker.observe(observe)
    }
}

/// What the thread is asked for by whoever presses keys.
enum Ask {
    /// Give the grabs of these bindings back, all on this key. The answer says whether that was done.
    Lift {
        code: u8,
        tokens: Vec<u64>,
        answer: Sender<bool>,
    },
    /// Take them again.
    GiveBack(Vec<u64>),
}

/// The thread's side of [`X11Gate`].
struct Asks {
    inbox: Receiver<Ask>,
    wake: UnixStream,
}

struct Asker {
    asks: Sender<Ask>,
    waker: Waker,
}

impl Asker {
    fn ask(&self, ask: Ask) {
        // Fails when the backend is on its way out, and every grab with it.
        let _ = self.asks.send(ask);
        self.waker.wake();
    }
}

struct X11Gate(Arc<Asker>);

impl X11Gate {
    fn open() -> std::io::Result<(Arc<dyn Gate>, Asks)> {
        let (asks, inbox) = flume::unbounded();
        let (waker, wake) = Waker::new()?;
        let gate = Self(Arc::new(Asker { asks, waker }));
        Ok((Arc::new(gate), Asks { inbox, wake }))
    }
}

impl Gate for X11Gate {
    fn lift(&self, key: Key, tokens: &[u64]) -> Lift {
        let Some(code) = keycode(key) else {
            return Lift::Kept;
        };
        let (answer, reply) = flume::bounded(1);
        let away = Away(Arc::clone(&self.0), tokens.to_vec());
        self.0.ask(Ask::Lift {
            code,
            tokens: tokens.to_vec(),
            answer,
        });
        match reply.recv_timeout(USER_HOLDS + ANSWER) {
            Ok(true) => Lift::Lifted(Box::new(away)),
            // `away` takes back what a late answer may still do.
            Ok(false) | Err(_) => Lift::Kept,
        }
    }

    fn effect(&self, _: Option<u64>) -> KeyEffect {
        KeyEffect::PASSES
    }
}

/// Grabs that are given back. The key that is still down would go to a new grab with its repeats, so
/// they are taken again after its release.
struct Away(Arc<Asker>, Vec<u64>);

impl Lifted for Away {}

impl Drop for Away {
    fn drop(&mut self) {
        self.0.ask(Ask::GiveBack(std::mem::take(&mut self.1)));
    }
}

/// Which keyboard a watched key is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Device {
    /// One of the deck's virtual devices.
    Ours,
    /// What XTEST presses: the deck, or another program.
    Xtest,
    Other,
}

impl Device {
    fn named(name: &[u8]) -> Self {
        let name = String::from_utf8_lossy(name);
        if name.starts_with(DEVICE_NAME_PREFIX) {
            Self::Ours
        } else if name.contains("XTEST") {
            Self::Xtest
        } else {
            Self::Other
        }
    }
}

/// Whether a binding is seen in the raw events rather than grabbed.
fn is_watched(binding: &Binding) -> bool {
    !KIND.consumes(binding.shortcut, binding.pass_through)
}

fn keycode(key: Key) -> Option<u8> {
    u8::try_from(key.to_evdev() + CODE_OFFSET).ok()
}

fn key_of(code: u32) -> Option<Key> {
    let code = u16::try_from(code).ok()?.checked_sub(CODE_OFFSET)?;
    Key::from_evdev(code)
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
            // The server only takes this for all devices at once. It tells when one comes or goes.
            let changes = [xinput::EventMask {
                deviceid: xinput::Device::ALL.into(),
                mask: vec![if on { Mask::HIERARCHY } else { Mask::default() }],
            }];
            self.raw.xinput_xi_select_events(root, &changes)?.check()?;
            // Waited for, so that a look at the keys after this misses nothing in between.
            self.raw.xinput_xi_select_events(root, &masks)?.check()?;
        }
        Ok(())
    }

    /// What kind of device has this id.
    fn device(&self, id: u16) -> Result<Device, Error> {
        match self.raw.xinput_xi_query_device(id)?.reply() {
            Ok(reply) => {
                let found = reply.infos.iter().find(|info| info.deviceid == id);
                Ok(found.map_or(Device::Other, |info| Device::named(&info.name)))
            }
            // It is gone already.
            Err(ReplyError::X11Error(_)) => Ok(Device::Other),
            Err(error) => Err(error.into()),
        }
    }

    /// Waits until the server has done everything that was asked of it.
    fn sync(&self) -> Result<(), Error> {
        self.connection.get_input_focus()?.reply()?;
        Ok(())
    }

    fn codes_down(&self) -> Result<Vec<u8>, Error> {
        let map = self.connection.query_keymap()?.reply()?.keys;
        let is_down = |code: &u8| map[usize::from(code / 8)] & (1 << (code % 8)) != 0;
        Ok((0..=u8::MAX).filter(is_down).collect())
    }

    fn grab_keyboard(&self) -> Result<bool, Error> {
        let (root, mode) = (self.roots[0], GrabMode::ASYNC);
        let grab = (self.connection).grab_keyboard(false, root, x11rb::CURRENT_TIME, mode, mode)?;
        let status = grab.reply()?.status;
        if status != GrabStatus::SUCCESS {
            log::debug!("cannot grab the keyboard: {status:?}");
        }
        Ok(status == GrabStatus::SUCCESS)
    }
}

struct Grab {
    code: u8,
    mask: u16,
    modifiers: Modifiers,
    token: u64,
    /// The server does not have it for now. It stays in the list, because a press may be on its way
    /// that came before.
    is_away: bool,
}

/// The bindings that are grabbed, each with all of its combinations.
fn in_force(grabs: &[Grab]) -> Vec<InForce> {
    let mut keys: BTreeMap<u64, Vec<Shortcut>> = BTreeMap::new();
    for grab in grabs {
        if let Some(key) = key_of(grab.code.into()) {
            let shortcut = Shortcut::new(grab.modifiers, key);
            keys.entry(grab.token).or_default().push(shortcut);
        }
    }
    let known = |(token, keys)| InForce {
        token,
        keys: Keys::Known(keys),
    };
    keys.into_iter().map(known).collect()
}

/// What becomes of the bindings that did not get some of their grabs back: those with these modifiers, for
/// this reason. One report for each. Without its own keys a binding does not work, whatever else it has.
fn after_a_loss(
    bindings: &[Binding],
    lost: &[(u64, Modifiers, String)],
    missing: &mut HashMap<u64, Vec<(Shortcut, String)>>,
) -> Vec<(u64, BackendState)> {
    let mut reports = Vec::new();
    for binding in bindings {
        let of_it = lost.iter().filter(|(token, ..)| *token == binding.token);
        let of_it: Vec<_> = of_it.map(|(_, modifiers, why)| (*modifiers, why)).collect();
        if of_it.is_empty() {
            continue;
        }
        let own = (of_it.iter()).find(|(modifiers, _)| *modifiers == binding.shortcut.modifiers);
        if let Some((_, why)) = own {
            missing.remove(&binding.token);
            reports.push((binding.token, BackendState::Failed((*why).clone())));
            continue;
        }
        let missing = missing.entry(binding.token).or_default();
        missing.extend(of_it.iter().map(|(modifiers, _)| {
            let keys = Shortcut::new(*modifiers, binding.shortcut.trigger);
            (keys, TAKEN.to_owned())
        }));
        reports.push((binding.token, active_without(binding, missing.clone())));
    }
    reports
}

/// The deck wants to press a key that the user still holds.
struct Waiting {
    code: u8,
    tokens: Vec<u64>,
    answer: Sender<bool>,
    until: Instant,
}

/// Keys that were down when they were grabbed. They repeat into the new grab, which must not look
/// like a press: whoever records a shortcut still holds it when it is registered.
#[derive(Debug, Default)]
struct HeldBefore(HashMap<u8, Option<u32>>);

impl HeldBefore {
    /// `time` is the server's, in milliseconds. `by_deck` is for a release of the deck: does the user
    /// hold the key as well? Then it goes on repeating.
    fn released(&mut self, code: u8, time: u32, by_deck: Option<bool>) {
        if by_deck == Some(true) {
            return;
        }
        if let Some(release) = self.0.get_mut(&code) {
            release.get_or_insert(time);
        }
    }

    /// Whether a press is a repeat from before the release, which comes on another connection and
    /// can be read first.
    fn hides(&mut self, code: u8, time: u32) -> bool {
        let hides = match self.0.get(&code) {
            None => false,
            Some(None) => true,
            // The clock wraps around after 49 days.
            Some(Some(release)) => release.wrapping_sub(time).cast_signed() > 0,
        };
        if !hides {
            self.0.remove(&code);
        }
        hides
    }

    /// Whether the raw events are needed to learn of a release.
    fn is_waiting(&self) -> bool {
        self.0.values().any(Option::is_none)
    }
}

/// Whether the keyboard is taken from the other programs.
#[derive(Debug, Default)]
enum KeyboardGrab {
    #[default]
    Off,
    On,
    /// Kept until these keys are up: the focused program would get their repeats.
    Ending {
        codes: Vec<u8>,
        until: Instant,
    },
}

/// The thread's side.
struct Client {
    hub: Arc<Hub>,
    mailbox: Mailbox,
    bindings: Vec<Binding>,
    observe: Observe,
    /// For what is watched rather than grabbed.
    matcher: Matcher,
    own: OwnInput,
    asks: Option<Arc<Asks>>,
}

/// What belongs to one connection.
struct Session {
    server: Server,
    grabs: Vec<Grab>,
    /// The further combinations that the server did not give, by token.
    missing: HashMap<u64, Vec<(Shortcut, String)>>,
    /// The binding each grabbed key pressed.
    pressed: HashMap<u8, u64>,
    held_before: HeldBefore,
    watching: bool,
    keyboard: KeyboardGrab,
    waiting: Option<Waiting>,
    /// The keys that were waited for since the user pressed them. Once is enough.
    waited: HashSet<u8>,
    devices: HashMap<u16, Device>,
    /// The keys that the deck holds through XTEST.
    sent: HashSet<u32>,
}

impl Session {
    fn new(server: Server) -> Self {
        Self {
            server,
            grabs: Vec::new(),
            missing: HashMap::new(),
            pressed: HashMap::new(),
            held_before: HeldBefore::default(),
            watching: false,
            keyboard: KeyboardGrab::Off,
            waiting: None,
            waited: HashSet::new(),
            devices: HashMap::new(),
            sent: HashSet::new(),
        }
    }

    fn in_force(&self) -> Vec<InForce> {
        in_force(&self.grabs)
    }

    /// Whether the deck pressed or released this key, and not the user.
    fn is_ours(
        &mut self,
        own: &OwnInput,
        event: &xinput::RawKeyPressEvent,
        down: bool,
    ) -> Result<bool, Error> {
        Ok(match self.device(event.sourceid)? {
            Device::Ours => true,
            Device::Other => false,
            // Other programs use it as well.
            Device::Xtest if down => {
                let key = key_of(event.detail);
                let is_ours = key.is_some_and(|key| own.was_sent(key, event.time));
                if is_ours {
                    self.sent.insert(event.detail);
                }
                is_ours
            }
            Device::Xtest => self.sent.remove(&event.detail),
        })
    }

    fn device(&mut self, id: u16) -> Result<Device, Error> {
        if let Some(known) = self.devices.get(&id) {
            return Ok(*known);
        }
        let device = self.server.device(id)?;
        self.devices.insert(id, device);
        Ok(device)
    }

    /// Gives grabs back to the server, and returns once it has them.
    fn lift(&mut self, tokens: &[u64]) -> Result<(), Error> {
        for grab in &mut self.grabs {
            if tokens.contains(&grab.token) && !grab.is_away {
                self.server.ungrab(grab.code, grab.mask)?;
                grab.is_away = true;
            }
        }
        self.server.sync()
    }
}

impl Client {
    fn new(hub: Arc<Hub>, mailbox: Mailbox, asks: Option<Arc<Asks>>) -> Self {
        Self {
            own: hub.own_input().clone(),
            asks,
            hub,
            mailbox,
            bindings: Vec::new(),
            observe: Observe::default(),
            matcher: Matcher::default(),
        }
    }

    /// Takes over new orders: whether the bindings are new, or `None` to stop.
    fn obey(&mut self) -> Option<bool> {
        let News { bindings, observe } = self.mailbox.read()?;
        self.observe = observe;
        let is_new = bindings.is_some();
        if let Some(bindings) = bindings {
            self.bindings = bindings;
        }
        Some(is_new)
    }

    fn run(mut self) {
        loop {
            match Server::connect() {
                Ok(server) => match self.serve(server) {
                    Ok(()) => {
                        self.own.set_in_force(Source::X11, Vec::new());
                        return;
                    }
                    Err(error) => self.fail(&format!("The X11 server is gone: {error}.")),
                },
                Err(error) => {
                    self.fail(&format!("The X11 server cannot be used: {error}."));
                }
            }
            let deadline = Instant::now() + RECONNECT;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                if let Err(error) = sys::poll(&[self.mailbox.as_fd()], Some(left)) {
                    let why = format!("Waiting for the X11 server failed: {error}.");
                    self.mailbox.give_up(self.bindings, &why);
                    return;
                }
                match self.obey() {
                    None => return,
                    Some(true) => self.fail("The X11 server cannot be used."),
                    Some(false) => {}
                }
            }
        }
    }

    fn fail(&mut self, why: &str) {
        self.own.set_in_force(Source::X11, Vec::new());
        for binding in &self.bindings {
            (self.hub).report(KIND, binding.token, BackendState::Failed(why.to_owned()));
        }
        self.matcher.reset();
    }

    /// Runs until it is stopped, which is no error, or the connection ends.
    fn serve(&mut self, server: Server) -> Result<(), Error> {
        let mut session = Session::new(server);
        self.grab_all(&mut session)?;
        self.watch(&mut session)?;
        loop {
            // Handled before every wait: events can already be read while the socket is empty.
            // Raw events first, so that a recording gets a key before the binding it may have.
            // Waiting for a reply can bring in more of either.
            self.let_go(&mut session)?;
            let mut is_idle = false;
            while !is_idle {
                is_idle = true;
                while let Some(event) = session.server.raw.poll_for_event()? {
                    self.handle(&mut session, &event)?;
                    is_idle = false;
                }
                while let Some(event) = session.server.connection.poll_for_event()? {
                    self.handle(&mut session, &event)?;
                    is_idle = false;
                }
            }
            session.server.raw.flush()?;
            session.server.connection.flush()?;
            let ready = {
                let raw = session.server.raw.stream().as_fd();
                let socket = session.server.connection.stream().as_fd();
                let is_ending = matches!(session.keyboard, KeyboardGrab::Ending { .. });
                let look = is_ending.then_some(LOOK_EVERY);
                let waiting = session.waiting.as_ref();
                let left = waiting.map(|it| it.until.saturating_duration_since(Instant::now()));
                let wait = look.into_iter().chain(left).min();
                let mut files = vec![self.mailbox.as_fd(), socket, raw];
                files.extend(self.asks.as_ref().map(|asks| asks.wake.as_fd()));
                sys::poll(&files, wait)?
            };
            self.answer(&mut session)?;
            if ready[0] {
                match self.obey() {
                    // Closing the connection gives everything back.
                    None => return Ok(()),
                    Some(true) => self.grab_all(&mut session)?,
                    Some(false) => {}
                }
                self.watch(&mut session)?;
            }
        }
    }

    /// Does what whoever presses keys has asked for.
    fn answer(&mut self, session: &mut Session) -> Result<(), Error> {
        if (session.waiting.as_ref()).is_some_and(|it| it.until <= Instant::now()) {
            // The key is pressed all the same, and the server may ignore it.
            if let Some(waiting) = session.waiting.take() {
                let _ = waiting.answer.send(false);
            }
        }
        let Some(asks) = self.asks.clone() else {
            return Ok(());
        };
        sys::drain(&asks.wake);
        for ask in asks.inbox.try_iter() {
            match ask {
                Ask::Lift {
                    code,
                    tokens,
                    answer,
                } => {
                    if !session.pressed.contains_key(&code) {
                        session.lift(&tokens)?;
                        let _ = answer.send(true);
                    } else if session.waited.insert(code) {
                        session.waiting = Some(Waiting {
                            code,
                            tokens,
                            answer,
                            until: Instant::now() + USER_HOLDS,
                        });
                    } else {
                        let _ = answer.send(false);
                    }
                }
                Ask::GiveBack(tokens) => {
                    // Whoever waited for these has given up.
                    session.waiting = None;
                    self.take_again(session, &tokens)?;
                }
            }
        }
        Ok(())
    }

    /// Grabs keys again that the deck has let go of.
    fn take_again(&mut self, session: &mut Session, tokens: &[u64]) -> Result<(), Error> {
        let (mut codes, mut lost) = (Vec::new(), Vec::new());
        let Session { server, grabs, .. } = session;
        for grab in grabs.iter_mut() {
            if !grab.is_away || !tokens.contains(&grab.token) {
                continue;
            }
            match server.grab(grab.code, grab.mask) {
                Ok(()) => {
                    grab.is_away = false;
                    codes.push(grab.code);
                }
                Err(why) => {
                    server.ungrab(grab.code, grab.mask)?;
                    lost.push((grab.token, grab.modifiers, why));
                }
            }
        }
        for (token, modifiers, _) in &lost {
            let is_it = |grab: &mut Grab| grab.token == *token && grab.modifiers == *modifiers;
            session.grabs.extract_if(.., is_it).for_each(drop);
        }
        let reports = after_a_loss(&self.bindings, &lost, &mut session.missing);
        for (token, state) in &reports {
            if matches!(state, BackendState::Failed(_)) {
                for grab in session.grabs.extract_if(.., |grab| grab.token == *token) {
                    session.server.ungrab(grab.code, grab.mask)?;
                }
            }
        }
        if !reports.is_empty() {
            self.own.set_in_force(Source::X11, session.in_force());
        }
        // The user may have pressed it meanwhile.
        self.note_held(session, &codes)?;
        for (token, state) in reports {
            self.hub.report(KIND, token, state);
        }
        Ok(())
    }

    /// Brings the grabs in line with the bindings.
    fn grab_all(&mut self, session: &mut Session) -> Result<(), Error> {
        let Session {
            server,
            grabs,
            missing,
            ..
        } = session;
        let is_wanted = |grab: &Grab| self.bindings.iter().any(|it| it.token == grab.token);
        for grab in grabs.iter().filter(|grab| !is_wanted(grab)) {
            server.ungrab(grab.code, grab.mask)?;
        }
        grabs.retain(is_wanted);
        missing.retain(|token, _| self.bindings.iter().any(|it| it.token == *token));
        let mut new = Vec::new();
        let mut reports = Vec::new();
        for binding in &self.bindings {
            let shortcut = binding.shortcut;
            let state = match shortcut.key().and_then(keycode) {
                Some(code) if !is_watched(binding) => {
                    if grabs.iter().any(|grab| grab.token == binding.token) {
                        continue;
                    }
                    let mut gone = Vec::new();
                    let mut problem = None;
                    for keys in binding.all_keys() {
                        let mask = server.modifiers.mask_of(keys.modifiers);
                        match server.grab(code, mask) {
                            Ok(()) => grabs.push(Grab {
                                code,
                                mask,
                                modifiers: keys.modifiers,
                                token: binding.token,
                                is_away: false,
                            }),
                            Err(why) => {
                                // Some of the lock states may have worked.
                                server.ungrab(code, mask)?;
                                if keys == shortcut {
                                    // Nor would the others be of use.
                                    problem = Some(why);
                                    break;
                                }
                                log::info!("no {keys} from the X11 server: {why}");
                                gone.push((keys, TAKEN.to_owned()));
                            }
                        }
                    }
                    if let Some(why) = problem {
                        BackendState::Failed(why)
                    } else {
                        new.push(code);
                        missing.insert(binding.token, gone.clone());
                        active_without(binding, gone)
                    }
                }
                _ => BackendState::Active(None),
            };
            reports.push((binding.token, state));
        }
        let watched = self.bindings.iter().filter(|it| is_watched(it));
        let combinations = |it: &Binding| -> Vec<(Shortcut, u64)> {
            it.all_keys().map(|keys| (keys, it.token)).collect()
        };
        self.matcher.set_bindings(watched.flat_map(combinations));
        // The release of a key that already pressed another binding is still to come.
        new.retain(|code| !session.pressed.contains_key(code));
        self.note_held(session, &new)?;
        self.own.set_in_force(Source::X11, session.in_force());
        for (token, state) in reports {
            self.hub.report(KIND, token, state);
        }
        Ok(())
    }

    /// Finds out which of the keys grabbed just now are down.
    fn note_held(&mut self, session: &mut Session, codes: &[u8]) -> Result<(), Error> {
        let down = session.server.codes_down()?;
        let held: Vec<u8> = (codes.iter().copied())
            .filter(|code| down.contains(code))
            .collect();
        if held.is_empty() {
            return Ok(());
        }
        // A key that is released before it repeats never activates its grab, so only the raw
        // events tell.
        let waiting = held.into_iter().map(|code| (code, None));
        session.held_before.0.extend(waiting);
        self.watch(session)?;
        // Released before anyone listened.
        let down = session.server.codes_down()?;
        (session.held_before.0).retain(|code, release| release.is_some() || down.contains(code));
        Ok(())
    }

    /// Turns the raw events on while something needs them.
    fn watch(&mut self, session: &mut Session) -> Result<(), Error> {
        let watched = self.bindings.iter().any(is_watched);
        let wanted = self.observe.all || watched || session.held_before.is_waiting();
        if wanted != session.watching {
            session.server.watch(wanted)?;
            session.watching = wanted;
            for (token, down) in self.matcher.reset() {
                self.hub.input(KIND, token, down, Instant::now());
            }
            if wanted {
                for code in session.server.codes_down()? {
                    // The release of a key of ours will not be looked at.
                    if let Some(key) = key_of(code.into())
                        && !self.own.holds(key)
                    {
                        self.matcher.assume_held(key.into());
                    }
                }
            }
        }
        match (self.observe.exclusive, &session.keyboard) {
            (true, KeyboardGrab::Off) => {
                if session.server.grab_keyboard()? {
                    session.keyboard = KeyboardGrab::On;
                }
            }
            (true, KeyboardGrab::Ending { .. }) => session.keyboard = KeyboardGrab::On,
            (false, KeyboardGrab::On) => {
                session.keyboard = KeyboardGrab::Ending {
                    codes: session.server.codes_down()?,
                    until: Instant::now() + LET_GO,
                };
            }
            _ => {}
        }
        Ok(())
    }

    /// Gives the keyboard back once the recorded keys are up.
    fn let_go(&mut self, session: &mut Session) -> Result<(), Error> {
        if let KeyboardGrab::Ending { codes, until } = &session.keyboard {
            let down = session.server.codes_down()?;
            let is_held = codes.iter().any(|code| down.contains(code));
            if !is_held || Instant::now() >= *until {
                (session.server.connection).ungrab_keyboard(x11rb::CURRENT_TIME)?;
                session.keyboard = KeyboardGrab::Off;
            }
        }
        Ok(())
    }

    fn handle(&mut self, session: &mut Session, event: &Event) -> Result<(), Error> {
        let now = Instant::now();
        match event {
            Event::KeyPress(event) => {
                if session.held_before.hides(event.detail, event.time) {
                    return Ok(());
                }
                let held = session.server.modifiers.modifiers_in(event.state.into());
                let grab = (session.grabs.iter())
                    .find(|grab| grab.code == event.detail && grab.modifiers == held);
                if let Some(grab) = grab
                    && !session.pressed.contains_key(&event.detail)
                {
                    session.pressed.insert(event.detail, grab.token);
                    let (token, time) = (grab.token, Some(event.time));
                    self.hub.reported(KIND, token, true, now, time);
                }
            }
            Event::KeyRelease(event) => {
                if let Some(token) = session.pressed.remove(&event.detail) {
                    self.hub.input(KIND, token, false, now);
                }
                session.waited.remove(&event.detail);
                if (session.waiting.as_ref()).is_some_and(|it| it.code == event.detail)
                    && let Some(waiting) = session.waiting.take()
                {
                    session.lift(&waiting.tokens)?;
                    let _ = waiting.answer.send(true);
                }
            }
            Event::XinputHierarchy(_) => session.devices.clear(),
            Event::XinputRawKeyPress(event) => {
                if !session.is_ours(&self.own, event, true)? {
                    self.raw_key(event.detail, true, now);
                }
            }
            Event::XinputRawKeyRelease(event) => {
                let is_ours = session.is_ours(&self.own, event, false)?;
                if !is_ours {
                    self.raw_key(event.detail, false, now);
                }
                // The deck may have been the one that held it.
                if session.held_before.is_waiting()
                    && let Ok(code) = u8::try_from(event.detail)
                {
                    let by_deck = match is_ours {
                        true => Some(session.server.codes_down()?.contains(&code)),
                        false => None,
                    };
                    (session.held_before).released(code, event.time, by_deck);
                    // The raw events may no longer be needed.
                    self.watch(session)?;
                }
            }
            Event::XinputRawButtonPress(event) => {
                if session.device(event.sourceid)? != Device::Ours {
                    self.raw_button(event.detail, true, now);
                }
            }
            Event::XinputRawButtonRelease(event) => {
                if session.device(event.sourceid)? != Device::Ours {
                    self.raw_button(event.detail, false, now);
                }
            }
            Event::MappingNotify(_) => {
                let modifiers = Server::read_modifiers(&session.server.connection)?;
                if modifiers != session.server.modifiers {
                    for grab in std::mem::take(&mut session.grabs) {
                        session.server.ungrab(grab.code, grab.mask)?;
                    }
                    session.server.modifiers = modifiers;
                    self.grab_all(session)?;
                    self.watch(session)?;
                }
            }
            Event::Error(error) => log::debug!("X11 error: {error:?}"),
            _ => {}
        }
        Ok(())
    }

    fn raw_key(&mut self, code: u32, down: bool, at: Instant) {
        if let Some(key) = key_of(code) {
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
