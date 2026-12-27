//! The lock screen on Linux.
//!
//! `/dev/input` also gives the password that unlocks the screen, and desktops may go on telling the
//! window behind the lock screen. So nothing is read where the desktop is not known to tell when it is
//! locked:
//!
//! | Desktop | Told by | Reader |
//! |---|---|---|
//! | KDE | its own screen saver service, and logind's `LockedHint` | runs |
//! | GNOME, Cinnamon, MATE, XFCE | services of their own, not confirmed yet | does not |
//! | Hyprland, Sway, i3, others | nobody: `swaylock` and `hyprlock` leave `LockedHint` alone | does not |
//!
//! That `LockedHint` can be read, or that somebody has the name `org.freedesktop.ScreenSaver`, proves
//! nothing. So it is the desktop that counts, and that the service is the one of KDE.
//!
//! logind also tells when another session is in front and when the computer goes to sleep. "Locked" from
//! any of them closes; "unlocked" needs all. If one stops to answer, that is not known, which closes
//! as well. Hibernation writes all of the memory to the disk, so logind is asked to wait with the sleep
//! until everything has been wiped.
//!
//! Password fields are not told on Linux. Input methods are asked here as well, because no desktop has them
//! among its layouts.

use super::{Guard, Reporter};
use crate::Setup;
use deck_input::layouts::linux::InputMethods;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use zbus::blocking::{Connection, MessageIterator, connection, fdo::DBusProxy};
use zbus::message::{Message, Type};
use zbus::zvariant::{ObjectPath, OwnedFd, OwnedObjectPath, OwnedValue, Value};
use zbus::{MatchRule, names::BusName};

/// How long a service may take to answer. It is asked right before a fix.
const PATIENCE: Duration = Duration::from_millis(500);
/// The desktop has announced the lock screen. If it does not come in this time, something went wrong.
const ANNOUNCED: Duration = Duration::from_secs(5);

const SAVER: &str = "org.freedesktop.ScreenSaver";
const SAVER_PATH: &str = "/org/freedesktop/ScreenSaver";
const KDE_SAVER: &str = "org.kde.screensaver";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Whether the lock screen of a desktop is known to be told, by `XDG_CURRENT_DESKTOP`.
fn is_told(desktop: &str) -> bool {
    let mut names = desktop.split(':');
    names.any(|name| name.eq_ignore_ascii_case("KDE") || name.eq_ignore_ascii_case("plasma"))
}

/// What each source says. Nothing at first.
#[derive(Default)]
struct Locks {
    /// The lock screen is shown.
    shown: Option<bool>,
    /// logind was told that the session is locked.
    hint: Option<bool>,
    /// The session is the one in front.
    active: Option<bool>,
    sleeps: Option<bool>,
    /// logind waits for us before the computer sleeps. Without that, what was typed could still get into
    /// the image of a hibernation.
    is_delayed: bool,
    /// When the desktop has announced the lock screen.
    announced: Option<Instant>,
    /// Counts the signals.
    signals: u64,
}

/// Something that a service tells by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Signal {
    Announced,
    Shown(bool),
    Session {
        hint: Option<bool>,
        active: Option<bool>,
    },
    Sleeps(bool),
    /// The service has gone, or is another one.
    Gone,
}

/// What the services answer.
#[derive(Default)]
struct Answers {
    shown: Option<bool>,
    hint: Option<bool>,
    active: Option<bool>,
    sleeps: Option<bool>,
}

impl Locks {
    fn verdict(&self) -> Option<bool> {
        let away = self.active.map(|active| !active);
        let all = [self.shown, self.hint, away, self.sleeps];
        if self.announced.is_some() || all.contains(&Some(true)) {
            Some(true)
        } else if all.contains(&None) || !self.is_delayed {
            None
        } else {
            Some(false)
        }
    }

    fn signal(&mut self, signal: Signal, now: Instant) {
        self.signals += 1;
        match signal {
            Signal::Announced => self.announced = Some(now),
            Signal::Shown(shown) => {
                self.shown = Some(shown);
                self.announced = None;
            }
            Signal::Session { hint, active } => {
                self.hint = hint.or(self.hint);
                self.active = active.or(self.active);
            }
            Signal::Sleeps(sleeps) => self.sleeps = Some(sleeps),
            Signal::Gone => self.shown = None,
        }
    }

    /// Takes the answers to questions that were asked when there had been so many signals. If another one
    /// came meanwhile, it is newer.
    fn answers(&mut self, answers: Answers, asked_at: u64, now: Instant) {
        if self.signals != asked_at {
            return;
        }
        self.shown = answers.shown;
        self.hint = answers.hint;
        self.active = answers.active;
        self.sleeps = answers.sleeps;
        let is_over = |at: Instant| now.saturating_duration_since(at) >= ANNOUNCED;
        if self.announced.is_some_and(is_over) {
            self.announced = None;
        }
    }
}

/// The meaning of a message. `session` is the path of ours in logind.
fn read(message: &Message, session: &str) -> Option<Signal> {
    if message.message_type() != Type::Signal {
        return None;
    }
    let header = message.header();
    let body = message.body();
    match (header.interface()?.as_str(), header.member()?.as_str()) {
        (SAVER, "ActiveChanged") => body.deserialize().ok().map(Signal::Shown),
        (KDE_SAVER, "AboutToLock") => Some(Signal::Announced),
        (MANAGER, "PrepareForSleep") => body.deserialize().ok().map(Signal::Sleeps),
        (PROPERTIES, "PropertiesChanged") if header.path()?.as_str() == session => {
            let (interface, changed, _): (String, HashMap<String, OwnedValue>, Vec<String>) =
                body.deserialize().ok()?;
            let of = |name| changed.get(name).and_then(|it| bool::try_from(it).ok());
            (interface == SESSION).then(|| Signal::Session {
                hint: of("LockedHint"),
                active: of("Active"),
            })
        }
        ("org.freedesktop.DBus", "NameOwnerChanged") => {
            let (name, ..): (String, String, String) = body.deserialize().ok()?;
            (name == SAVER || name == KDE_SAVER || name == LOGIND).then_some(Signal::Gone)
        }
        _ => None,
    }
}

/// The connections, and what they have told.
struct Buses {
    session: Connection,
    system: Connection,
    /// Ours in logind.
    path: OwnedObjectPath,
    locks: Arc<Mutex<Locks>>,
    reporter: Reporter,
    delay: Arc<Mutex<Delay>>,
}

/// While it has the file, the computer waits a moment before it sleeps.
#[derive(Default)]
struct Delay {
    _file: Option<OwnedFd>,
}

impl Delay {
    fn take(system: &Connection) -> zbus::Result<Self> {
        let why = "Forgets what was typed before the computer sleeps";
        let reply = system.call_method(
            Some(LOGIND),
            LOGIND_PATH,
            Some(MANAGER),
            "Inhibit",
            &("sleep", deck_core::APP_NAME, why, "delay"),
        )?;
        let file = reply.body().deserialize()?;
        Ok(Self { _file: Some(file) })
    }
}

/// Asks KDE's screen saver service, logind and the input method.
#[derive(Default)]
pub(super) struct LockScreen {
    buses: Option<Buses>,
    input_methods: Option<InputMethods>,
}

fn is_same_owner(session: &Connection) -> zbus::Result<bool> {
    let bus = DBusProxy::new(session)?;
    let owner = |name: &'static str| -> zbus::Result<_> {
        Ok(bus.get_name_owner(BusName::try_from(name)?)?)
    };
    Ok(owner(SAVER)? == owner(KDE_SAVER)?)
}

/// The path of the session that this process belongs to.
fn session_path(system: &Connection) -> zbus::Result<OwnedObjectPath> {
    let get = |id: &str| -> zbus::Result<OwnedObjectPath> {
        let reply = system.call_method(
            Some(LOGIND),
            LOGIND_PATH,
            Some(MANAGER),
            "GetSession",
            &(id,),
        )?;
        reply.body().deserialize()
    };
    match std::env::var("XDG_SESSION_ID") {
        Ok(id) if !id.is_empty() => get(&id).or_else(|_| get("auto")),
        _ => get("auto"),
    }
}

fn subscribe(bus: &Connection, rules: Vec<MatchRule<'_>>) -> zbus::Result<()> {
    let bus = DBusProxy::new(bus)?;
    for rule in rules {
        bus.add_match_rule(rule)?;
    }
    Ok(())
}

fn owner_changed(name: &str) -> zbus::Result<MatchRule<'_>> {
    Ok(MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, name)?
        .build())
}

impl Buses {
    fn open(reporter: Reporter) -> zbus::Result<Option<Self>> {
        let session = connection::Builder::session()?
            .method_timeout(PATIENCE)
            .build()?;
        if !is_same_owner(&session)? {
            return Ok(None);
        }
        let system = connection::Builder::system()?
            .method_timeout(PATIENCE)
            .build()?;
        let path = session_path(&system)?;
        // Only from those who have the names, as anybody can send signals.
        let from = |sender, interface| -> zbus::Result<_> {
            let rule = MatchRule::builder().msg_type(Type::Signal);
            rule.sender(sender)?.interface(interface)
        };
        subscribe(
            &session,
            vec![
                from(SAVER, SAVER)?.build(),
                from(KDE_SAVER, KDE_SAVER)?.build(),
                owner_changed(SAVER)?,
                owner_changed(KDE_SAVER)?,
            ],
        )?;
        subscribe(
            &system,
            vec![
                from(LOGIND, MANAGER)?.member("PrepareForSleep")?.build(),
                from(LOGIND, PROPERTIES)?.path(path.clone())?.build(),
                owner_changed(LOGIND)?,
            ],
        )?;
        Ok(Some(Self {
            session,
            system,
            path,
            locks: Arc::default(),
            reporter,
            delay: Arc::default(),
        }))
    }

    /// Follows the signals of both buses.
    fn listen(&self) -> std::io::Result<()> {
        for bus in [&self.session, &self.system] {
            let messages = MessageIterator::from(bus);
            let path = self.path.to_owned();
            let (locks, reporter) = (self.locks.clone(), self.reporter.clone());
            let (delay, system) = (self.delay.clone(), self.system.clone());
            std::thread::Builder::new()
                .name("typing-lock".into())
                .spawn(move || {
                    for message in messages {
                        // The end of the connection comes as an error.
                        let Ok(message) = message else { break };
                        let Some(signal) = read(&message, path.as_str()) else {
                            continue;
                        };
                        let sleeps = match signal {
                            Signal::Sleeps(sleeps) => Some(sleeps),
                            _ => None,
                        };
                        tell(&locks, &reporter, |it| it.signal(signal, Instant::now()));
                        match sleeps {
                            Some(true) => {
                                // Everything is wiped then.
                                reporter.wait_until_forgotten();
                                tell(&locks, &reporter, |it| it.is_delayed = false);
                                *delay.lock() = Delay::default();
                            }
                            Some(false) => take_delay(&system, &delay, &locks, &reporter),
                            None => {}
                        }
                    }
                    tell(&locks, &reporter, |it| {
                        *it = Locks {
                            signals: it.signals + 1,
                            ..Locks::default()
                        };
                    });
                })?;
        }
        Ok(())
    }

    fn property(&self, path: &ObjectPath<'_>, interface: &str, name: &str) -> Option<bool> {
        let call = |body| {
            self.system
                .call_method(Some(LOGIND), path, Some(PROPERTIES), "Get", body)
        };
        let reply = call(&(interface, name)).ok()?;
        let body = reply.body();
        let value: Value<'_> = body.deserialize().ok()?;
        bool::try_from(value).ok()
    }

    fn ask(&self) {
        let asked_at = self.locks.lock().signals;
        let shown =
            self.session
                .call_method(Some(SAVER), SAVER_PATH, Some(SAVER), "GetActive", &());
        let manager = ObjectPath::from_static_str_unchecked(LOGIND_PATH);
        let answers = Answers {
            shown: shown.ok().and_then(|it| it.body().deserialize().ok()),
            hint: self.property(&self.path, SESSION, "LockedHint"),
            active: self.property(&self.path, SESSION, "Active"),
            sleeps: self.property(&manager, MANAGER, "PreparingForSleep"),
        };
        tell(&self.locks, &self.reporter, |it| {
            it.answers(answers, asked_at, Instant::now());
        });
    }
}

/// Asks logind to wait before the next sleep. Nothing is read until it does.
fn take_delay(
    system: &Connection,
    delay: &Mutex<Delay>,
    locks: &Mutex<Locks>,
    reporter: &Reporter,
) {
    let taken = Delay::take(system).ok();
    let is_delayed = taken.is_some();
    *delay.lock() = taken.unwrap_or_default();
    tell(locks, reporter, |it| it.is_delayed = is_delayed);
}

/// Changes what is known and reports it, one at a time, so that the reports have the right order.
fn tell(locks: &Mutex<Locks>, reporter: &Reporter, change: impl FnOnce(&mut Locks)) {
    let mut locks = locks.lock();
    change(&mut locks);
    reporter.locked(locks.verdict());
}

impl Drop for Buses {
    fn drop(&mut self) {
        // This ends the threads.
        let _ = self.session.clone().close();
        let _ = self.system.clone().close();
    }
}

impl Guard for LockScreen {
    fn access(&self) -> Result<(), Setup> {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        match is_told(&desktop) {
            true => Ok(()),
            false => Err(Setup::LockUnknown),
        }
    }

    fn start(&mut self, reporter: Reporter) -> Result<(), Setup> {
        self.access()?;
        let buses = Buses::open(reporter).ok().flatten();
        let buses = buses.ok_or(Setup::LockUnknown)?;
        buses.listen().map_err(|error| Setup::from_error(&error))?;
        *buses.delay.lock() = Delay::take(&buses.system).map_err(|_| Setup::LockUnknown)?;
        buses.locks.lock().is_delayed = true;
        // Only after the signals, so that no change is missed.
        buses.ask();
        self.buses = Some(buses);
        Ok(())
    }

    fn refresh(&mut self) {
        if let Some(buses) = &self.buses {
            // It can fail right after waking up. While the computer goes to sleep, logind refuses.
            if !buses.locks.lock().is_delayed {
                take_delay(&buses.system, &buses.delay, &buses.locks, &buses.reporter);
            }
            buses.ask();
        }
    }

    fn tells_input_methods(&self) -> bool {
        true
    }

    fn composes(&mut self) -> Option<bool> {
        if self.input_methods.is_none() {
            self.input_methods = InputMethods::open().ok();
        }
        let composes = self.input_methods.as_mut()?.compose();
        if composes.is_err() {
            // Perhaps the connection is broken.
            self.input_methods = None;
        }
        composes.ok()
    }

    fn stop(&mut self) {
        self.buses = None;
        self.input_methods = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::DynamicType;

    fn known() -> Locks {
        Locks {
            shown: Some(false),
            hint: Some(false),
            active: Some(true),
            sleeps: Some(false),
            is_delayed: true,
            ..Locks::default()
        }
    }

    fn after(signal: Signal) -> Option<bool> {
        let mut locks = known();
        locks.signal(signal, Instant::now());
        locks.verdict()
    }

    #[test]
    fn only_kde_is_known_to_tell() {
        for desktop in ["KDE", "kde", "plasma", "X-Other:KDE"] {
            assert!(is_told(desktop));
        }
        // Even though `LockedHint` can be read there.
        for desktop in [
            "sway",
            "Hyprland",
            "GNOME",
            "i3",
            "ubuntu:GNOME",
            "XFCE",
            "",
        ] {
            assert!(!is_told(desktop), "{desktop}");
        }
    }

    #[test]
    fn one_is_enough_to_lock_and_all_have_to_unlock() {
        assert_eq!(Locks::default().verdict(), None);
        assert_eq!(known().verdict(), Some(false));
        let session = |hint, active| Signal::Session { hint, active };
        assert_eq!(after(Signal::Shown(true)), Some(true));
        assert_eq!(after(Signal::Announced), Some(true));
        assert_eq!(after(session(Some(true), None)), Some(true));
        assert_eq!(after(session(None, Some(false))), Some(true));
        assert_eq!(after(session(None, None)), Some(false));
        assert_eq!(after(Signal::Sleeps(true)), Some(true));
        assert_eq!(after(Signal::Gone), None);

        let mut locks = known();
        let now = Instant::now();
        locks.signal(Signal::Shown(true), now);
        locks.signal(session(Some(true), None), now);
        locks.signal(Signal::Shown(false), now);
        assert_eq!(locks.verdict(), Some(true), "one of two");
        locks.signal(session(Some(false), None), now);
        assert_eq!(locks.verdict(), Some(false));
    }

    #[test]
    fn without_the_delay_before_sleep_nothing_is_known() {
        let now = Instant::now();
        let mut locks = known();
        locks.signal(Signal::Sleeps(true), now);
        locks.is_delayed = false;
        assert_eq!(locks.verdict(), Some(true));
        // The computer is awake again, and logind did not answer in time.
        locks.signal(Signal::Sleeps(false), now);
        assert_eq!(locks.verdict(), None);
        locks.is_delayed = true;
        assert_eq!(locks.verdict(), Some(false));
    }

    #[test]
    fn a_signal_is_newer_than_an_answer() {
        let open = || Answers {
            shown: Some(false),
            hint: Some(false),
            active: Some(true),
            sleeps: Some(false),
        };
        let now = Instant::now();
        let mut locks = known();
        let asked_at = locks.signals;
        locks.signal(Signal::Shown(true), now);
        locks.answers(open(), asked_at, now);
        assert_eq!(locks.verdict(), Some(true));
        locks.answers(open(), locks.signals, now);
        assert_eq!(locks.verdict(), Some(false));

        // Announced, but not there yet.
        locks.signal(Signal::Announced, now);
        locks.answers(open(), locks.signals, now);
        assert_eq!(locks.verdict(), Some(true));
        locks.answers(open(), locks.signals, now + ANNOUNCED);
        assert_eq!(locks.verdict(), Some(false));

        // Somebody does not answer any more.
        let missing = Answers {
            hint: None,
            ..open()
        };
        locks.answers(missing, locks.signals, now);
        assert_eq!(locks.verdict(), None);
    }

    #[test]
    fn signals_are_read() {
        const OURS: &str = "/org/freedesktop/login1/session/_31";
        fn signal(
            path: &str,
            interface: &str,
            member: &str,
            body: &(impl serde::Serialize + DynamicType),
        ) -> Option<Signal> {
            let message = Message::signal(path, interface, member).unwrap();
            read(&message.build(body).unwrap(), OURS)
        }
        let shown = signal(SAVER_PATH, SAVER, "ActiveChanged", &(true,));
        assert_eq!(shown, Some(Signal::Shown(true)));
        let announced = signal(SAVER_PATH, KDE_SAVER, "AboutToLock", &());
        assert_eq!(announced, Some(Signal::Announced));
        let sleeps = signal(LOGIND_PATH, MANAGER, "PrepareForSleep", &(true,));
        assert_eq!(sleeps, Some(Signal::Sleeps(true)));

        let changed: HashMap<&str, Value<'_>> =
            [("LockedHint", true.into()), ("IdleHint", false.into())].into();
        let none: Vec<&str> = Vec::new();
        let body = (SESSION, changed, none);
        let ours = signal(OURS, PROPERTIES, "PropertiesChanged", &body);
        let expected = Signal::Session {
            hint: Some(true),
            active: None,
        };
        assert_eq!(ours, Some(expected));
        let other = "/org/freedesktop/login1/session/_32";
        assert_eq!(signal(other, PROPERTIES, "PropertiesChanged", &body), None);

        let bus = "org.freedesktop.DBus";
        let owner = |name: &str| {
            let body = (name, ":1.2", "");
            signal("/org/freedesktop/DBus", bus, "NameOwnerChanged", &body)
        };
        assert_eq!(owner(SAVER), Some(Signal::Gone));
        assert_eq!(owner("org.example.Other"), None);
    }

    /// Asks the services of the session that it runs in, and changes nothing.
    #[test]
    #[ignore = "needs a session of KDE and logind; it only asks them"]
    fn the_services_of_this_session_answer() {
        let reporter = Reporter::new(std::sync::Weak::new(), 0);
        let buses = Buses::open(reporter).unwrap().unwrap();
        buses.listen().unwrap();
        buses.ask();
        let mut locks = buses.locks.lock();
        // This does not ask logind to wait.
        locks.is_delayed = true;
        assert!(locks.shown.is_some(), "the screen saver service");
        assert!(locks.hint.is_some() && locks.active.is_some(), "logind");
        assert!(locks.sleeps.is_some());
        assert_eq!(locks.verdict(), Some(false));
    }
}
