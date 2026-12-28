//! Shortcuts registered with the desktop, through the XDG GlobalShortcuts portal.
//!
//! The desktop lists them in its shortcut settings and lets the user change them there; those
//! changes are taken over. The focused program does not get the keys. The portal knows no mouse
//! buttons.
//!
//! What the desktops do, as seen on KDE Plasma 6.8 with xdg-desktop-portal 1.22:
//!
//! - The portal files shortcuts under an app id. A program that was not started from its desktop
//!   entry has none, or the one of whatever started it, so it has to be registered first
//!   (`org.freedesktop.host.portal.Registry`), and that fails unless `<app id>.desktop` is
//!   installed.
//! - KDE keeps one list per app id over restarts, so programs must not share an id.
//! - KDE asks the user once about each new shortcut and then sticks to it. The keys the app wants
//!   are ignored for one it knows, so an app that changes them has to delete the shortcut first.
//!   Only KDE's own service can do that (see [`Client::forget`]).
//! - Shortcuts missing from a `BindShortcuts` call can be deleted with the keys the user gave
//!   them. Those that the app registered in an earlier run and has not registered yet are
//!   therefore passed along until [`replace_all`](crate::HotkeyManager::replace_all) says that
//!   they are gone.
//! - Shortcuts can be bound once in a session, so every change needs a new session. The old one
//!   has to be closed first, or its end would turn off the keys of the new one.
//!
//! A shortcut that is to work with more modifiers has several keys ([`Binding::also`]). KDE takes them on
//! the one entry ([`kde`](super::kde)). GNOME gives an entry one key, so there each combination is a
//! portal shortcut of its own, and all of them report for the one binding ([`parts`]). That was not run
//! on GNOME yet. On other desktops the user or nobody can do it, and they are not asked for.
//!
//! The desktops do not tell the keys that the deck presses from the user's. On KDE our shortcuts are
//! away for the moment of such a press ([`kde`](super::kde)). Elsewhere the activation is recognized
//! by its time, or by counting where the time is of no use; see [`deck_core::injected`].

use super::hyprland::Hyprland;
use super::kde::{self, Asked, Found, Kde};
use super::layout::Layout;
use crate::hub::{Backend, Hub};
use crate::router::{BackendState, Binding, Effective};
use crate::types::BackendStatus;
use crate::{BackendKind, HotkeyConfig, HotkeyError, MoreModifiers};
use deck_core::injected::{Gate, InForce, KeyEffect, Keys as InForceKeys, Lift, OwnInput, Source};
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::{Platform, PlatformError};
use deck_core::renamed;
use deck_core::shortcut::Shortcut;
use flume::{Receiver, Sender};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

const KIND: BackendKind = BackendKind::Portal;
const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const SESSION: &str = "org.freedesktop.portal.Session";
const DBUS: &str = "org.freedesktop.DBus";

/// Shortcuts registered within this time are bound together, for one question to the user.
const GATHER: Duration = Duration::from_millis(80);
/// An answer that takes longer waits for the user.
const PATIENCE: Duration = Duration::from_millis(1500);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const FIRST_RETRY: Duration = Duration::from_secs(2);
/// The delay doubles this many times and then stays.
const DOUBLINGS: u32 = 5;
/// How often a request is made again that the desktop refused. It may have asked the user before.
const REFUSALS: u32 = 8;

type Options<'a> = HashMap<&'a str, Value<'a>>;
type Listed = Vec<(String, HashMap<String, OwnedValue>)>;
/// The keys the desktop has for each id, in its own words.
type Keys = BTreeMap<String, String>;

enum Message {
    Apply(Vec<Binding>, bool),
    Settings(Sender<Result<(), HotkeyError>>),
    /// Switch on again what may be off.
    Rebind,
    Stop,
    /// From the connection with this number.
    Signal(u32, zbus::Message),
    /// The connection with this number ended.
    Lost(u32),
}

/// The backend. Its thread starts at once, to see whether there is a portal.
pub(super) struct Portal {
    orders: Sender<Message>,
    availability: Arc<Mutex<Result<(), String>>>,
    /// The ids that the desktop knows by another name, with that name.
    names: Arc<Mutex<Keys>>,
    /// Or why there is none.
    thread: Result<JoinHandle<()>, String>,
    /// [`OwnInput`] only knows it as long as this backend has it.
    _gate: Arc<dyn Gate>,
}

/// What can be done here about a key that the deck presses.
struct PortalGate {
    kde: Arc<Kde>,
    hyprland: Option<Arc<Hyprland>>,
}

impl Gate for PortalGate {
    fn refresh(&self) {
        if let Some(hyprland) = &self.hyprland {
            hyprland.refresh();
        }
    }

    fn lift(&self, key: Key, tokens: &[u64]) -> Lift {
        self.kde.lift(key, tokens)
    }

    fn effect(&self, token: Option<u64>) -> KeyEffect {
        self.kde.effect(token).unwrap_or(KeyEffect {
            reaches_app: false,
            // As far as is known: not run on Hyprland yet. GNOME takes all keyboards for one.
            ends_hold: self.hyprland.is_some(),
        })
    }
}

impl Portal {
    pub fn new(hub: &Arc<Hub>, config: &HotkeyConfig) -> Self {
        let has_groups = super::more_modifiers() == MoreModifiers::Listed;
        Self::on_bus(hub, config, None, has_groups)
    }

    /// On the bus at this address instead of the user's. With `has_groups`, each combination of keys is
    /// a shortcut of its own.
    pub fn on_bus(
        hub: &Arc<Hub>,
        config: &HotkeyConfig,
        address: Option<String>,
        has_groups: bool,
    ) -> Self {
        let (orders, inbox) = flume::unbounded();
        let availability = Arc::new(Mutex::new(Err("Still being checked.".to_owned())));
        let names = Arc::<Mutex<Keys>>::default();
        let file = (config.state_dir.as_ref()).map(|dir| {
            dir.join("shortcuts")
                .join(format!("{}.json", config.app_id))
        });
        let own = hub.own_input().clone();
        let sender = orders.clone();
        let kde = Arc::new(Kde::new(address.clone(), move || {
            // Fails when the backend is on its way out, which ends the session.
            let _ = sender.send(Message::Rebind);
        }));
        // On a bus of its own there is no such desktop.
        let hyprland = address.is_none().then(|| Hyprland::of_session(&own));
        let hyprland = hyprland.flatten().map(Arc::new);
        let gate: Arc<dyn Gate> = Arc::new(PortalGate {
            kde: Arc::clone(&kde),
            hyprland: hyprland.clone(),
        });
        own.set_gate(Arc::downgrade(&gate));
        let worker = Worker {
            hub: Arc::clone(hub),
            config: config.clone(),
            address,
            availability: Arc::clone(&availability),
            names: Arc::clone(&names),
            sender: orders.clone(),
            inbox,
            known: Known::load(file),
            layout: Layout::default(),
            wanted: Vec::new(),
            gone: BTreeSet::new(),
            due: None,
            failures: 0,
            connections: 0,
            client: None,
            session: None,
            working: BTreeSet::new(),
            own,
            kde,
            hyprland,
            has_groups,
            texts: Keys::new(),
            found: BTreeMap::new(),
            unsettled: BTreeSet::new(),
            untold: BTreeSet::new(),
            ask_again: None,
            unanswered: 0,
        };
        let thread = std::thread::Builder::new()
            .name("hotkeys-portal".to_owned())
            .spawn(move || worker.run())
            .map_err(|error| format!("Its thread cannot be started: {error}."));
        if let Err(why) = &thread {
            *availability.lock() = Err(why.clone());
        }
        Self {
            orders,
            availability,
            names,
            thread,
            _gate: gate,
        }
    }
}

impl Backend for Portal {
    fn kind(&self) -> BackendKind {
        KIND
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        let is_modifier = |key: deck_core::keys::Key| key.as_modifier().is_some();
        shortcut.key().is_some_and(|key| !is_modifier(key))
    }

    fn apply(&mut self, bindings: Vec<Binding>, prune: bool) -> Result<(), String> {
        if self.thread.as_ref().map_err(Clone::clone)?.is_finished() {
            return Err("Its thread has ended.".to_owned());
        }
        let _ = self.orders.send(Message::Apply(bindings, prune));
        Ok(())
    }

    fn status(&self) -> BackendStatus {
        let availability = self.availability.lock().clone();
        BackendStatus {
            backend: KIND,
            available: availability.is_ok(),
            message: match availability {
                Ok(()) => {
                    "Registers keys with the desktop, which takes no mouse buttons.".to_owned()
                }
                Err(problem) => problem,
            },
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        Err(PlatformError::unsupported(
            "Watching the keyboard and mouse",
            "only the desktop sees them, and it reports nothing but registered shortcuts",
        )
        .into())
    }

    fn desktop_id(&self, id: &str) -> Option<String> {
        let names = self.names.lock();
        Some(names.get(id).cloned().unwrap_or_else(|| id.to_owned()))
    }

    fn open_settings(&mut self) -> Option<Receiver<Result<(), HotkeyError>>> {
        let (answer, receiver) = flume::bounded(1);
        let _ = self.orders.send(Message::Settings(answer));
        Some(receiver)
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        let _ = self.orders.send(Message::Stop);
        if let Ok(thread) = std::mem::replace(&mut self.thread, Err(String::new())) {
            let _ = thread.join();
        }
    }
}

/// What was registered with the desktop, kept over restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Registered {
    /// The keys the app asked for, not those the user chose.
    trigger: String,
    description: String,
    /// Whether it ever had keys. If it has none now, the user took them away.
    granted: bool,
    /// The keys that were asked for when the desktop's entry was made, which KDE keeps as its default.
    /// Not known for entries of earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked: Option<String>,
    /// The further keys that KDE was being given or that were being taken away when this was written; see
    /// [`Asked::changing`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    changing: Vec<i32>,
}

#[derive(Debug, Default)]
struct Known {
    file: Option<PathBuf>,
    list: BTreeMap<String, Registered>,
}

impl Known {
    fn load(file: Option<PathBuf>) -> Self {
        let list = file.as_deref().map(deck_core::fs::load_json);
        let list = match list {
            Some(Ok(list)) => list,
            Some(Err(error)) if !error.is_not_found() => {
                log::warn!("forgot which shortcuts the desktop has: {error}");
                BTreeMap::new()
            }
            _ => BTreeMap::new(),
        };
        Self { file, list }
    }

    /// The id under which the desktop knows a binding. For one that was [renamed](renamed) since,
    /// that is the old id: under a new one the user would be asked again and lose the keys chosen
    /// in the desktop's settings.
    fn desktop_id(&self, id: String) -> String {
        let is_known = |id: &String| self.list.contains_key(id);
        match renamed::former(&id) {
            Some(former) if !is_known(&id) && is_known(&former) => former,
            _ => id,
        }
    }

    /// Remembers which further keys of a binding are changing ([`Asked::changing`]).
    fn set_changing(&mut self, binding: &Binding, layout: &Layout, changing: &[i32]) {
        let before = self.list.get(&binding.id);
        if before.map_or(&[][..], |it| &it.changing) == changing {
            return;
        }
        let Some(trigger) = layout.to_portal(binding.shortcut) else {
            return;
        };
        self.change(|known| {
            // It is missing if the file was lost.
            let entry = (known.entry(binding.id.clone())).or_insert_with(|| Registered {
                trigger,
                description: binding.description.clone(),
                granted: false,
                asked: None,
                changing: Vec::new(),
            });
            entry.changing = changing.to_vec();
        });
    }

    fn change(&mut self, change: impl FnOnce(&mut BTreeMap<String, Registered>)) {
        let before = self.list.clone();
        change(&mut self.list);
        if self.list != before
            && let Some(file) = &self.file
            && let Err(error) = deck_core::fs::save_json(file, &self.list)
        {
            log::warn!("cannot remember which shortcuts the desktop has: {error}");
        }
    }
}

/// A shortcut as it is passed to the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    id: String,
    description: String,
    trigger: String,
    shortcut: Option<Shortcut>,
}

/// The shortcuts to delete from the desktop's list so that it takes the app's new keys.
fn outdated(
    wanted: &[Wanted],
    known: &BTreeMap<String, Registered>,
    current: &Keys,
    parse: impl Fn(&str) -> Option<Shortcut>,
) -> Vec<String> {
    let is_outdated = |it: &&Wanted| {
        let Some(keys) = current.get(&it.id) else {
            return false;
        };
        // The app may have taken over what the user chose in the desktop's settings.
        if !keys.is_empty() && it.shortcut.is_some() && parse(keys) == it.shortcut {
            return false;
        }
        match known.get(&it.id) {
            Some(known) => known.trigger != it.trigger,
            // Not remembered. Without keys, the app most likely ended while the desktop was
            // asking, which KDE takes for a no. With keys, they are the user's.
            None => keys.is_empty(),
        }
    };
    let outdated = wanted.iter().filter(is_outdated);
    outdated.map(|it| it.id.clone()).collect()
}

/// What the desktop is to know of a binding, by id: with `has_groups`, each of its combinations. The first
/// is its own.
fn parts(binding: &Binding, has_groups: bool) -> Vec<(String, Shortcut)> {
    let own = (binding.id.clone(), binding.shortcut);
    let also = binding.also.iter().filter(|_| has_groups).map(|keys| {
        let more = keys.modifiers.difference(binding.shortcut.modifiers);
        let names = [
            (Modifiers::CTRL, "+ctrl"),
            (Modifiers::ALT, "+alt"),
            (Modifiers::SHIFT, "+shift"),
            (Modifiers::META, "+meta"),
        ];
        let names = names.iter().filter(|(one, _)| more.contains(*one));
        let id = names.fold(binding.id.clone(), |id, (_, name)| id + name);
        (id, *keys)
    });
    std::iter::once(own).chain(also).collect()
}

/// Why talking to the portal ended.
#[derive(Debug)]
enum End {
    Stopped,
    /// There is no working portal at the moment.
    Failed(String),
    /// The portal works and does not want to.
    Refused(String),
}

/// When to try again after `failures` failures before this one. Without end while there is no
/// portal, as nothing else tells that it has come and nothing else can serve the shortcuts.
fn retry_after(failures: u32, was_refused: bool) -> Option<Duration> {
    let delay = FIRST_RETRY * 2u32.pow(failures.min(DOUBLINGS));
    (!was_refused || failures < REFUSALS).then_some(delay)
}

impl From<zbus::Error> for End {
    fn from(error: zbus::Error) -> Self {
        Self::Failed(match &error {
            zbus::Error::MethodError(name, _, _)
                if matches!(
                    name.as_str(),
                    "org.freedesktop.DBus.Error.ServiceUnknown"
                        | "org.freedesktop.DBus.Error.UnknownInterface"
                        | "org.freedesktop.DBus.Error.UnknownMethod"
                ) =>
            {
                "This desktop has no portal for global shortcuts. KDE Plasma, GNOME 48 and Hyprland \
                 have one."
                    .to_owned()
            }
            zbus::Error::MethodError(_, Some(text), _) => {
                format!(
                    "The desktop portal answered: {}.",
                    text.trim_end_matches('.')
                )
            }
            _ => format!("The desktop portal cannot be reached: {error}."),
        })
    }
}

/// The connection to the portal. Closed when dropped, which also ends the thread that reads it.
struct Client {
    connection: Connection,
    number: u32,
    requests: u32,
}

impl Client {
    fn open(address: Option<&str>, number: u32, inbox: Sender<Message>) -> zbus::Result<Self> {
        let builder = match address {
            Some(address) => Builder::address(address)?,
            None => Builder::session()?,
        };
        let client = Self {
            connection: builder.method_timeout(CALL_TIMEOUT).build()?,
            number,
            requests: 0,
        };
        // One stream for everything, so that nothing is seen out of order.
        let messages = MessageIterator::from(&client.connection);
        std::thread::Builder::new()
            .name("hotkeys-dbus".to_owned())
            .spawn(move || {
                for message in messages {
                    let Ok(message) = message else { break };
                    if message.message_type() == Type::Signal
                        && inbox.send(Message::Signal(number, message)).is_err()
                    {
                        break;
                    }
                }
                let _ = inbox.send(Message::Lost(number));
            })?;
        for rule in [
            format!("type='signal',sender='{DESTINATION}'"),
            format!("type='signal',sender='{DBUS}',member='NameOwnerChanged',arg0='{DESTINATION}'"),
        ] {
            let path = "/org/freedesktop/DBus";
            (client.connection).call_method(Some(DBUS), path, Some(DBUS), "AddMatch", &rule)?;
        }
        Ok(client)
    }

    fn call<B>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> zbus::Result<zbus::Message>
    where
        B: Serialize + DynamicType,
    {
        (self.connection).call_method(Some(DESTINATION), path, Some(interface), method, body)
    }

    fn version(&self) -> zbus::Result<u32> {
        let body = (SHORTCUTS, "version");
        let reply = self.call(PATH, "org.freedesktop.DBus.Properties", "Get", &body)?;
        let value: OwnedValue = reply.body().deserialize()?;
        Ok(u32::try_from(value).unwrap_or(1))
    }

    /// Tells the portal who we are.
    fn register(&self, config: &HotkeyConfig) -> Result<(), End> {
        let created = install_entry(config)?;
        let body = (config.app_id.as_str(), Options::new());
        let interface = "org.freedesktop.host.portal.Registry";
        // The portal can take a moment to notice a new desktop entry.
        let mut tries = if created { 15 } else { 1 };
        loop {
            tries -= 1;
            let Err(error) = self.call(PATH, interface, "Register", &body) else {
                return Ok(());
            };
            match &error {
                zbus::Error::MethodError(name, text, _) => {
                    // Portals before 1.20 lack it and go by the systemd unit; Flatpak knows the id
                    // anyway.
                    if name.as_str().contains("Unknown") || Path::new("/.flatpak-info").exists() {
                        return Ok(());
                    }
                    let text = text.as_deref().unwrap_or_default();
                    if !text.contains("App info not found") {
                        return Err(error.into());
                    }
                }
                _ => return Err(error.into()),
            }
            if tries == 0 {
                return Err(End::Failed(format!(
                    "The desktop only takes shortcuts from installed apps: {id}.desktop is missing \
                     in ~/.local/share/applications.",
                    id = config.app_id
                )));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Options with a token that names the request.
    fn options(&mut self) -> Options<'static> {
        self.requests += 1;
        let token = format!("rizzy_deck_{}_{}", self.number, self.requests);
        Options::from([("handle_token", Value::from(token))])
    }

    /// Removes a shortcut from KDE's list. The portal has no way to do that, and other desktops do
    /// not have this service.
    fn forget(&self, app_id: &str, id: &str) {
        let service = "org.kde.kglobalaccel";
        let path = "/org/freedesktop/DBus";
        let owner =
            (self.connection).call_method(Some(DBUS), path, Some(DBUS), "NameHasOwner", &service);
        // It must not be started where it is not running.
        if !owner.is_ok_and(|reply| reply.body().deserialize().unwrap_or(false)) {
            return;
        }
        let result = self.connection.call_method(
            Some(service),
            "/kglobalaccel",
            Some("org.kde.KGlobalAccel"),
            "unregister",
            &(app_id, id),
        );
        if let Err(error) = result {
            log::warn!("cannot remove the shortcut {id:?} from KDE's list: {error}");
        }
    }

    fn close_session(&self, session: &OwnedObjectPath) {
        // Waited for, so that it ends before the next one begins.
        if let Err(error) = self.call(session.as_str(), SESSION, "Close", &()) {
            log::debug!("closing the shortcut session: {error}");
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // The thread that reads it holds on to it otherwise.
        if let Err(error) = self.connection.clone().close() {
            log::debug!("closing the connection: {error}");
        }
    }
}

struct Worker {
    hub: Arc<Hub>,
    config: HotkeyConfig,
    address: Option<String>,
    availability: Arc<Mutex<Result<(), String>>>,
    names: Arc<Mutex<Keys>>,
    /// For the thread that reads the connection.
    sender: Sender<Message>,
    inbox: Receiver<Message>,
    known: Known,
    layout: Layout,
    wanted: Vec<Binding>,
    /// Unregistered, but still in the desktop's list.
    gone: BTreeSet<String>,
    /// When to bind again.
    due: Option<Instant>,
    failures: u32,
    connections: u32,
    client: Option<Client>,
    session: Option<OwnedObjectPath>,
    /// The ids that are reported as active.
    working: BTreeSet<String>,
    own: OwnInput,
    kde: Arc<Kde>,
    hyprland: Option<Arc<Hyprland>>,
    /// Whether each combination of keys is a shortcut of its own.
    has_groups: bool,
    /// The desktop's wording of the keys, by id.
    texts: Keys,
    /// What KDE's service told of the bindings, by token.
    found: BTreeMap<u64, Found>,
    /// The bindings whose further keys KDE's service did not deal with.
    unsettled: BTreeSet<u64>,
    /// The ids that work although the desktop names no keys for them.
    untold: BTreeSet<String>,
    /// When to ask for the keys again, as the desktop did not tell all of them.
    ask_again: Option<Instant>,
    /// How often in a row it did not.
    unanswered: u32,
}

impl Worker {
    fn run(mut self) {
        self.probe();
        loop {
            let next = self.due.into_iter().chain(self.ask_again).min();
            let message = match next {
                Some(next) => match self.inbox.recv_deadline(next) {
                    Ok(message) => message,
                    Err(flume::RecvTimeoutError::Timeout) if self.due != Some(next) => {
                        self.ask_once_more();
                        continue;
                    }
                    Err(flume::RecvTimeoutError::Timeout) => {
                        self.due = None;
                        match self.bind_all() {
                            Ok(()) => {
                                self.failures = 0;
                                *self.availability.lock() = Ok(());
                            }
                            Err(End::Stopped) => break,
                            Err(End::Failed(why)) => self.fail(&why, false),
                            Err(End::Refused(why)) => self.fail(&why, true),
                        }
                        continue;
                    }
                    Err(flume::RecvTimeoutError::Disconnected) => break,
                },
                None => match self.inbox.recv() {
                    Ok(message) => message,
                    Err(_) => break,
                },
            };
            match message {
                Message::Stop => break,
                Message::Rebind => self.due = Some(Instant::now()),
                Message::Apply(bindings, prune) => self.take(bindings, prune),
                Message::Settings(answer) => {
                    let _ = answer.send(self.open_settings());
                }
                Message::Signal(number, signal) if self.is_current(number) => {
                    if let Err(why) = self.hear(&signal) {
                        self.fail(&why, false);
                    }
                }
                Message::Lost(number) if self.is_current(number) => {
                    self.fail("The connection to the desktop ended.", false);
                }
                // Left over from an earlier connection.
                Message::Signal(..) | Message::Lost(_) => {}
            }
        }
        self.end_session();
        self.disconnect();
    }

    fn take(&mut self, mut bindings: Vec<Binding>, prune: bool) {
        let mut names = Keys::new();
        for binding in &mut bindings {
            let id = self.known.desktop_id(binding.id.clone());
            let former = std::mem::replace(&mut binding.id, id);
            if former != binding.id {
                names.insert(former, binding.id.clone());
            }
        }
        *self.names.lock() = names;
        let ids = |bindings: &[Binding]| -> BTreeSet<String> {
            let parts = bindings.iter().flat_map(|it| parts(it, self.has_groups));
            parts.map(|(id, _)| id).collect()
        };
        let (before, now) = (ids(&self.wanted), ids(&bindings));
        let is_wanted = |id: &String| now.contains(id);
        let earlier = self.known.list.keys().filter(|_| prune);
        let gone: Vec<String> = (before.iter().chain(earlier))
            .filter(|id| !is_wanted(id))
            .cloned()
            .collect();
        self.gone.retain(|id| !is_wanted(id));
        self.gone.extend(gone);
        if self.wanted != bindings || !self.gone.is_empty() {
            self.wanted = bindings;
            self.failures = 0;
            self.due = Some(Instant::now() + GATHER);
        }
    }

    /// Finds out whether there is a portal, on a connection of its own: one that has used the
    /// portal can no longer be registered under an app id.
    fn probe(&mut self) {
        self.connections += 1;
        let client = Client::open(
            self.address.as_deref(),
            self.connections,
            self.sender.clone(),
        );
        let version = client.and_then(|client| client.version());
        let result = match version.map_err(End::from) {
            Ok(version) => {
                log::debug!("the desktop has version {version} of the shortcut portal");
                Ok(())
            }
            Err(End::Failed(why) | End::Refused(why)) => Err(why),
            Err(End::Stopped) => return,
        };
        *self.availability.lock() = result;
    }

    fn connect(&mut self) -> Result<(), End> {
        if self.client.is_some() {
            return Ok(());
        }
        self.connections += 1;
        let address = self.address.as_deref();
        let client = Client::open(address, self.connections, self.sender.clone())?;
        client.register(&self.config)?;
        self.client = Some(client);
        Ok(())
    }

    fn disconnect(&mut self) {
        self.ask_again = None;
        self.found.clear();
        self.kde.clear();
        self.own.set_in_force(Source::Portal, Vec::new());
        self.session = None;
        self.client = None;
    }

    fn is_current(&self, connection: u32) -> bool {
        (self.client.as_ref()).is_some_and(|client| client.number == connection)
    }

    fn end_session(&mut self) {
        // Before the end, which switches our shortcuts off for good.
        self.ask_again = None;
        self.found.clear();
        self.kde.clear();
        if let Some(session) = self.session.take() {
            if let Some(client) = &self.client {
                client.close_session(&session);
            }
            self.hub.release_backend(KIND);
        }
    }

    /// Everything stopped working. Tries again later, as the portal may be restarting.
    fn fail(&mut self, why: &str, was_refused: bool) {
        self.disconnect();
        self.hub.release_backend(KIND);
        self.working.clear();
        *self.availability.lock() = Err(why.to_owned());
        if self.wanted.is_empty() {
            return;
        }
        // Said once, not with every try.
        let level = match self.failures {
            0 => log::Level::Warn,
            _ => log::Level::Debug,
        };
        log::log!(
            level,
            "shortcuts are not registered with the desktop: {why}"
        );
        for binding in &self.wanted {
            let state = BackendState::Failed(why.to_owned());
            self.hub.report(KIND, binding.token, state);
        }
        if let Some(delay) = retry_after(self.failures, was_refused) {
            self.due = Some(Instant::now() + delay);
            self.failures = self.failures.saturating_add(1);
        }
    }

    fn client(&mut self) -> Result<&mut Client, End> {
        let gone = || End::Failed("The connection to the desktop ended.".to_owned());
        self.client.as_mut().ok_or_else(gone)
    }

    /// Calls a portal method and waits for its answer: 0 for success, 1 for a no of the user.
    ///
    /// `is_question` is for methods that may ask the user, who can take as long as they like.
    fn request<B>(
        &mut self,
        method: &str,
        is_question: bool,
        body: impl FnOnce(Options<'static>) -> B,
    ) -> Result<(u32, HashMap<String, OwnedValue>), End>
    where
        B: Serialize + DynamicType,
    {
        let client = self.client()?;
        let number = client.number;
        let body = body(client.options());
        let reply = client.call(PATH, SHORTCUTS, method, &body)?;
        let handle: OwnedObjectPath = reply.body().deserialize()?;
        let mut deadline = Some(Instant::now() + PATIENCE);
        loop {
            let message = match deadline {
                Some(deadline) => self.inbox.recv_deadline(deadline).ok(),
                None => self.inbox.recv().ok(),
            };
            match message {
                None if deadline.is_none() => return Err(End::Stopped),
                None if is_question => {
                    deadline = None;
                    self.say_waiting();
                }
                None => {
                    return Err(End::Failed(format!("The desktop did not answer {method}.")));
                }
                Some(Message::Stop) => {
                    let request = "org.freedesktop.portal.Request";
                    let _ = self.client()?.call(handle.as_str(), request, "Close", &());
                    return Err(End::Stopped);
                }
                Some(Message::Apply(bindings, prune)) => {
                    self.take(bindings, prune);
                    if deadline.is_none() {
                        self.say_waiting();
                    }
                }
                Some(Message::Rebind) => self.due = Some(Instant::now()),
                Some(Message::Settings(answer)) => {
                    let _ = answer.send(self.open_settings());
                }
                Some(Message::Lost(lost)) if lost == number => {
                    return Err(End::Failed(
                        "The connection to the desktop ended.".to_owned(),
                    ));
                }
                Some(Message::Lost(_)) => {}
                Some(Message::Signal(from, _)) if from != number => {}
                Some(Message::Signal(_, signal)) => {
                    if is(&signal, "Response") && signal.header().path() == Some(&handle) {
                        let (code, results) = signal.body().deserialize()?;
                        if code > 1 {
                            return Err(End::Refused(format!("The desktop refused {method}.")));
                        }
                        return Ok((code, results));
                    }
                    self.hear(&signal).map_err(End::Failed)?;
                }
            }
        }
    }

    fn say_waiting(&self) {
        for binding in &self.wanted {
            let why = "The desktop is asking whether to allow this shortcut.".to_owned();
            (self.hub).report(KIND, binding.token, BackendState::Waiting(why));
        }
    }

    fn create_session(&mut self) -> Result<OwnedObjectPath, End> {
        let (_, results) = self.request("CreateSession", false, |mut options| {
            if let Some(Value::Str(token)) = options.get("handle_token") {
                let token = format!("{token}_session");
                options.insert("session_handle_token", Value::from(token));
            }
            (options,)
        })?;
        // The portal sends the path as a string.
        let path = results
            .get("session_handle")
            .and_then(|value| match &**value {
                Value::Str(path) => OwnedObjectPath::try_from(path.as_str()).ok(),
                Value::ObjectPath(path) => Some(path.clone().into()),
                _ => None,
            });
        let path = path.ok_or_else(|| End::Failed("The desktop gave no session.".to_owned()))?;
        self.session = Some(path.clone());
        Ok(path)
    }

    fn list(&mut self, session: &OwnedObjectPath) -> Result<Keys, End> {
        let (_, results) =
            self.request("ListShortcuts", false, |options| (session.clone(), options))?;
        Ok(keys_in(results))
    }

    /// Brings the desktop's list in line with ours.
    fn bind_all(&mut self) -> Result<(), End> {
        if self.wanted.is_empty() && self.gone.is_empty() && self.session.is_none() {
            return Ok(());
        }
        self.connect()?;
        self.end_session();
        for id in std::mem::take(&mut self.gone) {
            let app_id = self.config.app_id.clone();
            self.client()?.forget(&app_id, &id);
            self.known.change(|known| drop(known.remove(&id)));
            self.working.remove(&id);
        }
        if self.wanted.is_empty() {
            self.own.set_in_force(Source::Portal, Vec::new());
            return Ok(());
        }
        self.layout = Layout::read(self.config.key_map);
        let bindings = self.wanted.clone();
        let mut wanted: Vec<Wanted> = Vec::new();
        for binding in &bindings {
            for (id, shortcut) in parts(binding, self.has_groups) {
                let Some(trigger) = self.layout.to_portal(shortcut) else {
                    continue;
                };
                let name = &binding.description;
                wanted.push(Wanted {
                    description: match id == binding.id {
                        true => name.clone(),
                        false => format!("{name} ({})", shortcut.display_for(Platform::Linux)),
                    },
                    id,
                    trigger,
                    shortcut: Some(shortcut),
                });
            }
        }

        let mut session = self.create_session()?;
        let current = self.list(&session)?;
        let parse = |text: &str| self.layout.parse(text);
        let outdated = outdated(&wanted, &self.known.list, &current, parse);
        if !outdated.is_empty() {
            self.end_session();
            for id in &outdated {
                let app_id = self.config.app_id.clone();
                self.client()?.forget(&app_id, id);
                self.known.change(|known| drop(known.remove(id)));
            }
            session = self.create_session()?;
        }
        // Before the others are registered, which may need keys that go here: the desktop would take that
        // for a conflict and ask.
        let is_there = |it: &&Binding| current.contains_key(&it.id) && !outdated.contains(&it.id);
        let (there, new): (Vec<_>, Vec<_>) = bindings.iter().partition(is_there);
        self.unsettled = self.settle(&there, &current);
        // Registered in an earlier run and not yet in this one. Left out, they could be deleted.
        let is_wanted = |id: &String| wanted.iter().any(|it| it.id == *id);
        let earlier = (self.known.list.iter())
            .filter(|(id, _)| current.contains_key(*id) && !is_wanted(id))
            .collect::<Vec<_>>();
        let earlier = earlier.into_iter().map(|(id, known)| Wanted {
            id: id.clone(),
            description: known.description.clone(),
            trigger: known.trigger.clone(),
            shortcut: None,
        });
        let earlier: Vec<Wanted> = earlier.collect();
        wanted.extend(earlier);

        let (code, results) = self.request("BindShortcuts", true, |options| {
            let list: Vec<(&str, Options<'_>)> = wanted
                .iter()
                .map(|it| {
                    let about = Options::from([
                        ("description", Value::from(it.description.as_str())),
                        ("preferred_trigger", Value::from(it.trigger.as_str())),
                    ]);
                    (it.id.as_str(), about)
                })
                .collect();
            (session.clone(), list, "", options)
        })?;
        let keys = if code == 0 {
            keys_in(results)
        } else {
            self.list(&session)?
        };
        // For these, the desktop had no entry before.
        let is_new = |it: &&Wanted| !current.contains_key(&it.id) || outdated.contains(&it.id);
        let made = wanted.iter().filter(is_new).cloned().collect::<Vec<_>>();
        self.known.change(|known| {
            for it in made {
                let entry = known.entry(it.id).or_insert_with(|| Registered {
                    trigger: it.trigger.clone(),
                    description: it.description,
                    granted: false,
                    asked: None,
                    changing: Vec::new(),
                });
                entry.asked = Some(it.trigger);
            }
        });
        // Now that the desktop has them.
        let failed = self.settle(&new, &keys);
        self.unsettled.extend(failed);
        self.note(&bindings, &wanted, &keys);
        Ok(())
    }

    /// Has KDE give these bindings their further keys. Returns those for which that failed. `texts` is
    /// the desktop's wording of what they have.
    fn settle(&mut self, bindings: &[&Binding], texts: &Keys) -> BTreeSet<u64> {
        if self.hyprland.is_some() || self.has_groups {
            return BTreeSet::new();
        }
        let asked = (bindings.iter()).map(|binding| {
            let text = texts.get(&binding.id).map_or("", String::as_str);
            self.asked(binding, text)
        });
        let asked: Vec<Asked<'_>> = asked.collect();
        let Self {
            kde,
            config,
            known,
            layout,
            ..
        } = self;
        let parse = |text: &str| layout.parse(text);
        let settled = kde.settle(&config.app_id, &asked, parse, |binding, changing| {
            known.set_changing(binding, layout, changing);
        });
        let ours = (bindings.iter()).filter(|it| settled.is_default_ours.contains(&it.token));
        let ours: Vec<(String, Option<String>)> = ours
            .map(|it| (it.id.clone(), self.layout.to_portal(it.shortcut)))
            .collect();
        self.known.change(|known| {
            for (id, trigger) in ours {
                if let Some(known) = known.get_mut(&id) {
                    known.asked = trigger;
                }
            }
        });
        settled.failed
    }

    /// A binding, for KDE's service.
    fn asked<'a>(&self, binding: &'a Binding, text: &'a str) -> Asked<'a> {
        let known = self.known.list.get(&binding.id);
        Asked {
            binding,
            text,
            is_default_ours: self.is_default_ours(binding),
            changing: known.map(|it| it.changing.clone()).unwrap_or_default(),
        }
    }

    /// Asks again for what the desktop did not answer.
    fn ask_once_more(&mut self) {
        let bindings = self.wanted.clone();
        let is_unsettled = |it: &&Binding| self.unsettled.contains(&it.token);
        let unsettled: Vec<&Binding> = bindings.iter().filter(is_unsettled).collect();
        if !unsettled.is_empty() {
            let texts = self.texts.clone();
            self.unsettled = self.settle(&unsettled, &texts);
        }
        self.follow_keys(&bindings);
        for binding in unsettled {
            let known = self.known.list.get(&binding.id);
            let had_keys = known.is_some_and(|known| known.granted);
            self.report(binding, had_keys);
        }
    }

    /// Finds out which keys run the bindings, and tells it to whoever presses keys.
    fn follow_keys(&mut self, bindings: &[Binding]) {
        if let Some(hyprland) = &self.hyprland {
            let ids = bindings.iter().map(|it| (it.token, it.id.clone()));
            hyprland.follow(&self.config.app_id, ids.collect(), &self.layout);
            return;
        }
        let texts: Vec<String> = bindings.iter().map(|it| self.text_of(it)).collect();
        let asked: Vec<Asked<'_>> = (bindings.iter().zip(&texts))
            .map(|(binding, text)| self.asked(binding, text))
            .collect();
        let parse = |text: &str| self.layout.parse(text);
        let mut answers = self.kde.fill(&self.config.app_id, &asked, parse);
        let mut in_force = Vec::new();
        let mut found = std::mem::take(&mut answers.keys);
        for Asked { binding, text, .. } in asked {
            let keys = match found.get(&binding.token) {
                Some(found) => found.keys.clone(),
                // How many keys the wording has is not known here.
                None if !text.is_empty() => kde::read(text, kde::combinations(text), parse),
                None if self.untold.contains(&binding.id) => InForceKeys::Unknown,
                None => continue,
            };
            let keys = match keys {
                InForceKeys::Known(keys) => {
                    let alike = keys.iter().flat_map(|keys| self.layout.alike(*keys, true));
                    InForceKeys::Known(alike.collect())
                }
                InForceKeys::Unknown => {
                    log::info!(
                        "the keys of {:?} are not known, {text:?}: every key of a macro may be its",
                        binding.id
                    );
                    InForceKeys::Unknown
                }
            };
            let token = binding.token;
            in_force.push(InForce { token, keys });
        }
        // A desktop that refuses to change them is not asked for ever.
        let is_unsettled = !self.unsettled.is_empty() && self.unanswered < REFUSALS;
        if answers.ask_again || is_unsettled {
            let delay = FIRST_RETRY * 2u32.pow(self.unanswered.min(DOUBLINGS));
            self.ask_again = Some(Instant::now() + delay);
            self.unanswered = self.unanswered.saturating_add(1);
        } else {
            self.ask_again = None;
            self.unanswered = 0;
        }
        for token in &self.unsettled {
            for (_, why) in found
                .get_mut(token)
                .into_iter()
                .flat_map(|it| &mut it.missing)
            {
                "the desktop did not answer".clone_into(why);
            }
        }
        self.found = found;
        self.own.set_in_force(Source::Portal, in_force);
    }

    /// The desktop's wording of the keys of a binding, with those of all its parts.
    fn text_of(&self, binding: &Binding) -> String {
        let parts = parts(binding, self.has_groups);
        let texts = parts.iter().filter_map(|(id, _)| self.texts.get(id));
        let texts: Vec<&str> = texts
            .map(String::as_str)
            .filter(|it| !it.is_empty())
            .collect();
        texts.join(", ")
    }

    /// The keys that a binding has.
    fn effective(&self, binding: &Binding, text: String) -> Effective {
        let (keys, missing) = match self.found.get(&binding.token) {
            Some(found) => (found.keys.clone(), found.missing.clone()),
            None => {
                let parse = |text: &str| self.layout.parse(text);
                let has_none = |id: &String| self.texts.get(id).is_none_or(String::is_empty);
                let parts = parts(binding, self.has_groups).into_iter().skip(1);
                let missing = parts
                    .filter(|(id, _)| has_none(id))
                    .map(|(_, keys)| (keys, "the desktop gave it no such keys".to_owned()))
                    .collect();
                (kde::read(&text, kde::combinations(&text), parse), missing)
            }
        };
        Effective {
            text: Some(text),
            keys: match keys {
                InForceKeys::Known(keys) => keys,
                InForceKeys::Unknown => Vec::new(),
            },
            missing,
        }
    }

    /// Whether the desktop's default for a binding is what the app wants now.
    fn is_default_ours(&self, binding: &Binding) -> bool {
        let known = self.known.list.get(&binding.id);
        match known.and_then(|known| known.asked.as_ref()) {
            Some(asked) => self.layout.to_portal(binding.shortcut).as_ref() == Some(asked),
            // Entries of earlier versions do not say. The default only matters where the desktop has a
            // word of its own for the key, so it is taken for ours if these keys have one.
            None => (binding.shortcut.key()).is_some_and(|key| self.layout.is_renamed(key)),
        }
    }

    /// Reports what became of the bindings and remembers it.
    fn note(&mut self, bindings: &[Binding], wanted: &[Wanted], keys: &Keys) {
        self.texts.clone_from(keys);
        for it in wanted.iter().filter(|it| it.shortcut.is_some()) {
            let text = keys.get(&it.id).map_or("", String::as_str);
            let Wanted { id, trigger, .. } = it;
            log::info!("shortcut {id:?}: asked the desktop for {trigger:?}, it has {text:?}");
        }
        // First, as the user may see what it leads to once the state is reported.
        self.follow_keys(bindings);
        for binding in bindings {
            let known = self.known.list.get(&binding.id);
            let had_keys = known.is_some_and(|known| known.granted);
            self.report(binding, had_keys);
        }
        let working = &self.working;
        self.known.change(|known| {
            for it in wanted.iter().filter(|it| it.shortcut.is_some()) {
                let before = known.get(&it.id);
                let granted =
                    working.contains(&it.id) || before.is_some_and(|before| before.granted);
                let asked = before.and_then(|before| before.asked.clone());
                let changing = before.map(|before| before.changing.clone());
                known.insert(
                    it.id.clone(),
                    Registered {
                        trigger: it.trigger.clone(),
                        description: it.description.clone(),
                        granted,
                        asked,
                        changing: changing.unwrap_or_default(),
                    },
                );
            }
        });
    }

    fn report(&mut self, binding: &Binding, had_keys: bool) {
        let text = self.text_of(binding);
        let app = &self.config.app_name;
        let state = if !text.is_empty() {
            self.working.insert(binding.id.clone());
            BackendState::Active(Some(self.effective(binding, text)))
        } else {
            self.working.remove(&binding.id);
            if had_keys {
                BackendState::Disabled(format!(
                    "Its keys were removed in the desktop's shortcut settings. Set new ones there, \
                     under {app}."
                ))
            } else {
                // Nobody finds F13 there otherwise.
                let key = binding.shortcut.key();
                let word = key.and_then(|key| Some((key, self.layout.word_for(key)?)));
                let word = word.map_or_else(String::new, |(key, word)| {
                    format!(
                        " Your keyboard layout calls {key} \"{word}\", and so may those settings."
                    )
                });
                BackendState::Failed(format!(
                    "The desktop gave it no keys: you did not allow it, or something else has \
                     them. You can still set them in the desktop's shortcut settings, under {app}.{word}"
                ))
            }
        };
        self.hub.report(KIND, binding.token, state);
    }

    /// Reacts to a signal. An error means that the session is over.
    fn hear(&mut self, signal: &zbus::Message) -> Result<(), String> {
        let header = signal.header();
        let Some(member) = header.member() else {
            return Ok(());
        };
        let body = signal.body();
        match member.as_str() {
            "Activated" | "Deactivated" => {
                let content: zbus::Result<(
                    OwnedObjectPath,
                    String,
                    u64,
                    HashMap<String, OwnedValue>,
                )> = body.deserialize();
                let Ok((session, id, time, _)) = content else {
                    log::warn!("cannot read the portal's signal {member}");
                    return Ok(());
                };
                let is_of = |binding: &&Binding| {
                    let mut parts = parts(binding, self.has_groups).into_iter();
                    parts.any(|(part, _)| part == id)
                };
                let binding = self.wanted.iter().find(is_of);
                if self.session.as_ref() != Some(&session) {
                    return Ok(());
                }
                let Some(binding) = binding.cloned() else {
                    return Ok(());
                };
                if !self.working.contains(&binding.id) {
                    // Desktops where the user assigns the keys in a file do not tell which.
                    self.untold.insert(binding.id.clone());
                    self.working.insert(binding.id.clone());
                    let bindings = self.wanted.clone();
                    self.follow_keys(&bindings);
                    // Nobody knows about the further ones.
                    let own = Effective {
                        keys: vec![binding.shortcut],
                        ..Effective::default()
                    };
                    let state = BackendState::Active((!binding.also.is_empty()).then_some(own));
                    self.hub.report(KIND, binding.token, state);
                }
                let down = member.as_str() == "Activated";
                // Milliseconds, if the desktop tells them at all. Cut off like the clock they are of.
                let (at, time) = (Instant::now(), Some(time as u32));
                self.hub.reported(KIND, binding.token, down, at, time);
            }
            "ShortcutsChanged" => {
                let Ok((session, listed)) = body.deserialize::<(OwnedObjectPath, Listed)>() else {
                    log::warn!("cannot read the portal's signal {member}");
                    return Ok(());
                };
                if self.session.as_ref() == Some(&session) {
                    self.keys_changed(&keys_of(listed));
                }
            }
            "Closed" if header.path().is_some() => {
                let session = self.session.as_ref().map(|session| session.as_str());
                if header.path().map(|path| path.as_str()) == session {
                    self.session = None;
                    return Err("The desktop ended the shortcut session.".to_owned());
                }
            }
            "NameOwnerChanged" => {
                let change = body.deserialize::<(String, String, String)>();
                if change.is_ok_and(|(name, old, _)| name == DESTINATION && !old.is_empty()) {
                    self.session = None;
                    return Err("The desktop portal was restarted.".to_owned());
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The user changed keys in the desktop's settings.
    fn keys_changed(&mut self, keys: &Keys) {
        let news = keys.iter().map(|(id, text)| (id.clone(), text.clone()));
        self.texts.extend(news);
        let bindings = self.wanted.clone();
        self.follow_keys(&bindings);
        for binding in self.wanted.clone() {
            let parts = parts(&binding, self.has_groups);
            if !parts.iter().any(|(id, _)| keys.contains_key(id)) {
                continue;
            }
            let known = self.known.list.get(&binding.id);
            let had_keys = known.is_some_and(|known| known.granted);
            self.report(&binding, had_keys);
            if self.working.contains(&binding.id) && !had_keys {
                self.known.change(|known| {
                    if let Some(known) = known.get_mut(&binding.id) {
                        known.granted = true;
                    }
                });
            }
        }
    }

    fn open_settings(&mut self) -> Result<(), HotkeyError> {
        let (Some(client), Some(session)) = (&self.client, &self.session) else {
            return Err(HotkeyError::System(
                "No shortcut is registered with the desktop.".to_owned(),
            ));
        };
        let version = client.version().unwrap_or(1);
        if version < 2 {
            return Err(PlatformError::unsupported(
                "Opening the desktop's shortcut settings",
                "this desktop's portal is too old for it; open them yourself",
            )
            .into());
        }
        let body = (session.clone(), "", Options::new());
        match client.call(PATH, SHORTCUTS, "ConfigureShortcuts", &body) {
            Ok(_) => Ok(()),
            Err(error) => match End::from(error) {
                End::Failed(why) | End::Refused(why) => Err(HotkeyError::System(why)),
                End::Stopped => Err(HotkeyError::Closed),
            },
        }
    }
}

fn is(message: &zbus::Message, member: &str) -> bool {
    (message.header().member()).is_some_and(|name| name.as_str() == member)
}

fn keys_in(mut results: HashMap<String, OwnedValue>) -> Keys {
    let listed = results.remove("shortcuts");
    keys_of(
        listed
            .and_then(|list| Listed::try_from(list).ok())
            .unwrap_or_default(),
    )
}

fn keys_of(listed: Listed) -> Keys {
    let text = |mut about: HashMap<String, OwnedValue>| {
        let text = about.remove("trigger_description")?;
        String::try_from(text).ok()
    };
    listed
        .into_iter()
        .map(|(id, about)| (id, text(about).unwrap_or_default()))
        .collect()
}

/// Creates the app's desktop entry if it is wanted and none is installed, and writes it again if
/// the one that is there is an earlier one of ours for a program at another place. True if it wrote.
fn install_entry(config: &HotkeyConfig) -> Result<bool, End> {
    if config.desktop_entry.is_none() {
        return Ok(false);
    }
    let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let home = var("XDG_DATA_HOME").map(PathBuf::from);
    let home = home.or_else(|| Some(PathBuf::from(var("HOME")?).join(".local/share")));
    let Some(home) = home else {
        return Ok(false);
    };
    let dirs = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let places: Vec<PathBuf> = std::env::split_paths(&dirs).collect();
    install_entry_in(&home, &places, config)
}

/// [`install_entry`] in the data directory `home` of the user. `places` are those of the system.
fn install_entry_in(home: &Path, places: &[PathBuf], config: &HotkeyConfig) -> Result<bool, End> {
    let Some(entry) = &config.desktop_entry else {
        return Ok(false);
    };
    let file = Path::new("applications").join(format!("{}.desktop", config.app_id));
    let path = home.join(&file);
    let wanted = entry_text(&config.app_name, entry);
    match std::fs::read_to_string(&path) {
        // The desktop does not know an entry whose program is gone, so an entry that we wrote for
        // a build at another place has to follow the program. One that somebody else wrote stays.
        Ok(found) if found == wanted || !is_ours(&found, &wanted) => return Ok(false),
        Ok(_) => {}
        Err(_) if path.exists() || places.iter().any(|dir| dir.join(&file).exists()) => {
            return Ok(false);
        }
        Err(_) => {}
    }
    match deck_core::fs::write_atomic(&path, wanted) {
        Ok(()) => {
            log::info!("wrote {}", path.display());
            Ok(true)
        }
        Err(error) => Err(End::Failed(format!(
            "The desktop only takes shortcuts from installed apps, and the desktop entry cannot be \
             written: {error}."
        ))),
    }
}

/// Whether an entry is one that [`entry_text`] made: the same but for the program it starts. One that
/// somebody has changed is not.
fn is_ours(found: &str, wanted: &str) -> bool {
    let rest = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|line| !line.starts_with("Exec="))
            .map(str::to_owned)
            .collect()
    };
    rest(found) == rest(wanted)
}

fn entry_text(name: &str, entry: &crate::DesktopEntry) -> String {
    let line = |text: &str| text.replace('\\', "\\\\").replace(['\n', '\r'], " ");
    let mut text = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nIcon={}\n",
        line(name),
        deck_core::executables::command_for_desktop_entry(&entry.program.to_string_lossy()),
        line(&entry.icon),
    );
    if entry.hidden {
        text.push_str("NoDisplay=true\n");
    }
    text
}

#[cfg(test)]
#[path = "portal_tests.rs"]
mod tests;
