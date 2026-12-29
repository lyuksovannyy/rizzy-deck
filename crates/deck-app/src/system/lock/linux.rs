//! The lock screen on Linux: the services of the desktops on the session bus, and logind on the system bus.
//!
//! KDE and GNOME say that their lock screen is there (`ActiveChanged`). Both also tell logind, and so do some
//! others. Where the lock screen is a program of its own, logind at least knows of the request to lock.

use super::{LockError, LockWatch, OnLock};
use std::collections::HashMap;
use std::time::Duration;
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator, connection, fdo::DBusProxy};
use zbus::message::{Message, Type};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const PATIENCE: Duration = Duration::from_secs(2);
/// Each service has the name of its interface.
const SAVERS: [&str; 2] = ["org.freedesktop.ScreenSaver", "org.gnome.ScreenSaver"];
const LOGIND: &str = "org.freedesktop.login1";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Whether this message says that the screen is locked now.
fn is_locked(message: &Message) -> bool {
    if message.message_type() != Type::Signal {
        return false;
    }
    let header = message.header();
    let (Some(interface), Some(member)) = (header.interface(), header.member()) else {
        return false;
    };
    let body = message.body();
    match (interface.as_str(), member.as_str()) {
        (saver, "ActiveChanged") if SAVERS.contains(&saver) => body.deserialize().unwrap_or(false),
        (SESSION, "Lock") => true,
        (PROPERTIES, "PropertiesChanged") => {
            type Changes = (String, HashMap<String, OwnedValue>, Vec<String>);
            let Ok((interface, changed, _)) = body.deserialize::<Changes>() else {
                return false;
            };
            let hint = changed.get("LockedHint");
            interface == SESSION && hint.and_then(|it| bool::try_from(it).ok()) == Some(true)
        }
        _ => false,
    }
}

/// Our session in logind.
fn session_path(system: &Connection) -> zbus::Result<OwnedObjectPath> {
    let get = |id: &str| -> zbus::Result<OwnedObjectPath> {
        let manager = "org.freedesktop.login1.Manager";
        let path = "/org/freedesktop/login1";
        let reply = system.call_method(Some(LOGIND), path, Some(manager), "GetSession", &(id,))?;
        reply.body().deserialize()
    };
    match std::env::var("XDG_SESSION_ID") {
        Ok(id) if !id.is_empty() => get(&id).or_else(|_| get("auto")),
        _ => get("auto"),
    }
}

/// Calls `on_lock` for the signals of these rules, until the connection is closed.
fn listen(bus: &Connection, rules: Vec<MatchRule<'_>>, on_lock: OnLock) -> zbus::Result<()> {
    let messages = MessageIterator::from(bus);
    let proxy = DBusProxy::new(bus)?;
    for rule in rules {
        proxy.add_match_rule(rule)?;
    }
    std::thread::Builder::new()
        .name("screen lock".into())
        .spawn(move || {
            for message in messages {
                // The end of the connection comes as an error.
                let Ok(message) = message else { break };
                if is_locked(&message) {
                    on_lock();
                }
            }
        })
        .map_err(|error| zbus::Error::InputOutput(error.into()))?;
    Ok(())
}

/// Only from the service with that name, as anybody can send signals.
fn from(sender: &'static str, interface: &'static str) -> zbus::Result<MatchRule<'static>> {
    let rule = MatchRule::builder().msg_type(Type::Signal);
    Ok(rule.sender(sender)?.interface(interface)?.build())
}

fn on_the_session_bus(bus: &Connection, on_lock: OnLock) -> zbus::Result<()> {
    let rules: zbus::Result<_> = SAVERS.into_iter().map(|name| from(name, name)).collect();
    listen(bus, rules?, on_lock)
}

fn on_the_system_bus(bus: &Connection, on_lock: OnLock) -> zbus::Result<()> {
    let path = session_path(bus)?;
    let of_ours = |interface| -> zbus::Result<_> {
        let rule = MatchRule::builder().msg_type(Type::Signal);
        let rule = rule.sender(LOGIND)?.interface(interface)?;
        Ok(rule.path(path.clone())?.build())
    };
    listen(bus, vec![of_ours(SESSION)?, of_ours(PROPERTIES)?], on_lock)
}

struct Watch {
    buses: Vec<Connection>,
    source: String,
}

impl LockWatch for Watch {
    fn source(&self) -> &str {
        &self.source
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Ends the threads.
        for bus in self.buses.drain(..) {
            let _ = bus.close();
        }
    }
}

type Follow = fn(&Connection, OnLock) -> zbus::Result<()>;

pub(super) fn open(on_lock: OnLock) -> Result<Box<dyn LockWatch>, LockError> {
    let parts = [
        (
            "the desktop",
            connection::Builder::session(),
            on_the_session_bus as Follow,
        ),
        ("logind", connection::Builder::system(), on_the_system_bus),
    ];
    let (mut buses, mut sources, mut problems) = (Vec::new(), Vec::new(), Vec::new());
    for (name, builder, follow) in parts {
        let followed = builder
            .and_then(|builder| builder.method_timeout(PATIENCE).build())
            .and_then(|bus| follow(&bus, on_lock.clone()).map(|()| bus));
        match followed {
            Ok(bus) => {
                buses.push(bus);
                sources.push(name);
            }
            Err(error) => problems.push(format!("{name}: {error}")),
        }
    }
    if buses.is_empty() {
        return Err(LockError::Unsupported(problems.join("; ")));
    }
    for problem in problems {
        log::info!("the lock screen is not told by {problem}");
    }
    let source = sources.join(" and ");
    Ok(Box::new(Watch { buses, source }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;
    use zbus::zvariant::Value;

    const PATH: &str = "/org/freedesktop/ScreenSaver";

    fn signal<B>(interface: &str, member: &str, body: &B) -> Message
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let signal = Message::signal(PATH, interface, member).unwrap();
        signal.build(body).unwrap()
    }

    #[test]
    fn only_the_beginning_of_a_lock_counts() {
        for saver in SAVERS {
            assert!(is_locked(&signal(saver, "ActiveChanged", &(true,))));
            assert!(!is_locked(&signal(saver, "ActiveChanged", &(false,))));
            assert!(!is_locked(&signal(saver, "WakeUpScreen", &())));
        }
        assert!(is_locked(&signal(SESSION, "Lock", &())));
        assert!(!is_locked(&signal(SESSION, "Unlock", &())));
        let changed = |of: &str, name: &str, value: bool| {
            let changed = HashMap::from([(name, Value::from(value))]);
            let body = (of, changed, Vec::<String>::new());
            is_locked(&signal(PROPERTIES, "PropertiesChanged", &body))
        };
        assert!(changed(SESSION, "LockedHint", true));
        assert!(!changed(SESSION, "LockedHint", false));
        assert!(!changed(SESSION, "Active", true));
        assert!(!changed("org.example.Other", "LockedHint", true));
        // Something else than was agreed on.
        assert!(!is_locked(&signal(SAVERS[0], "ActiveChanged", &("yes",))));
    }

    /// A bus for this test alone.
    struct Bus(Child, String);

    impl Bus {
        fn start() -> Option<Self> {
            use std::io::BufRead as _;
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let mut address = String::new();
            let out = child.stdout.take()?;
            std::io::BufReader::new(out).read_line(&mut address).ok()?;
            Some(Self(child, address.trim().to_owned()))
        }

        fn connect(&self) -> Connection {
            let builder = connection::Builder::address(self.1.as_str()).unwrap();
            builder.build().unwrap()
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn the_service_of_the_desktop_is_heard_and_nobody_else() {
        let Some(bus) = Bus::start() else {
            eprintln!("skipped: there is no dbus-daemon");
            return;
        };
        let locks = Arc::new(AtomicUsize::new(0));
        let counted = locks.clone();
        let ours = bus.connect();
        on_the_session_bus(
            &ours,
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();
        let tell = |from: &Connection, is_locked: bool| {
            from.emit_signal(
                None::<&str>,
                PATH,
                SAVERS[0],
                "ActiveChanged",
                &(is_locked,),
            )
            .unwrap();
        };
        let other = bus.connect();
        tell(&other, true);
        let desktop = bus.connect();
        desktop.request_name(SAVERS[0]).unwrap();
        tell(&desktop, true);
        tell(&desktop, false);
        tell(&desktop, true);
        let until = Instant::now() + Duration::from_secs(10);
        while locks.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < until, "it was not heard");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(locks.load(Ordering::SeqCst), 2);
    }
}
