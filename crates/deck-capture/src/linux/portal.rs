//! The connection to the XDG desktop portal.
//!
//! Every portal call answers twice: the method returns the path of a request object at once, and
//! that object sends a `Response` signal when the user is done. All signals of the portal are
//! forwarded to a channel by one thread, from before the first call on, so none is missed.

use crate::error::CaptureError;
use crate::stream::{Stage, StopSignal};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{MatchRule, Message};

pub(super) const BUS_NAME: &str = "org.freedesktop.portal.Desktop";
pub(super) const OBJECT: &str = "/org/freedesktop/portal/desktop";
/// The name of our desktop entry.
const APP_ID: &str = "rizzy-deck";
pub(super) const REQUEST: &str = "org.freedesktop.portal.Request";

pub(super) type Options<'a> = HashMap<&'a str, Value<'a>>;
pub(super) type Results = HashMap<String, OwnedValue>;

pub(super) struct Portal {
    pub(super) connection: Connection,
    pub(super) signals: flume::Receiver<Message>,
}

/// How long to wait for the user.
#[derive(Clone, Copy)]
pub(super) enum Until<'a> {
    /// Until the stream is closed.
    #[cfg_attr(not(feature = "pipewire"), allow(dead_code))]
    Stopped(&'a StopSignal),
    /// Until this time, and how long that was in all.
    Time(Instant, Duration),
}

impl Until<'_> {
    /// The next signal, `None` if there will be no more, or why it was not waited for any longer.
    fn next(self, signals: &flume::Receiver<Message>) -> Result<Option<Message>, CaptureError> {
        match self {
            Self::Stopped(stop) => {
                let given_up = || CaptureError::Ended("opening was given up".into());
                if stop.is_set() {
                    return Err(given_up());
                }
                flume::Selector::new()
                    .recv(signals, |message| Ok(message.ok()))
                    .recv(stop.receiver(), |_| Err(given_up()))
                    .wait()
            }
            Self::Time(end, waited) => match signals.recv_deadline(end) {
                Ok(message) => Ok(Some(message)),
                Err(flume::RecvTimeoutError::Disconnected) => Ok(None),
                Err(flume::RecvTimeoutError::Timeout) => Err(CaptureError::Timeout {
                    stage: Stage::Picker,
                    waited,
                }),
            },
        }
    }
}

/// Connects to the bus of the session, or to the one at `address`.
pub(super) fn connect(
    address: Option<&str>,
    timeout: Duration,
) -> Result<Connection, CaptureError> {
    // The timeout is for the immediate answers. The user's time does not count, see above.
    let builder = match address {
        Some(address) => Builder::address(address),
        None => Builder::session(),
    };
    let connection = builder.and_then(|builder| builder.method_timeout(timeout).build());
    connection.map_err(no_bus)
}

fn no_bus(error: zbus::Error) -> CaptureError {
    CaptureError::PortalMissing {
        reason: format!("there is no D-Bus session ({error})"),
    }
}

/// A property of the portal, or `None` if it does not have it.
pub(super) fn property<T: TryFrom<OwnedValue>>(
    connection: &Connection,
    interface: &str,
    name: &str,
) -> zbus::Result<Option<T>> {
    let reply = connection.call_method(
        Some(BUS_NAME),
        OBJECT,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(interface, name),
    );
    match reply {
        Ok(reply) => {
            let value: OwnedValue = reply.body().deserialize()?;
            Ok(T::try_from(value).ok())
        }
        Err(zbus::Error::MethodError(kind, message, _)) if !is_missing(&kind) => {
            log::debug!("{interface}.{name}: {kind} {message:?}");
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Whether this error of the bus means that nobody has the name.
fn is_missing(kind: &str) -> bool {
    matches!(
        kind,
        "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner"
    )
}

pub(super) fn no_answer(error: zbus::Error) -> CaptureError {
    match &error {
        zbus::Error::MethodError(kind, ..) if is_missing(kind) => CaptureError::PortalMissing {
            reason: "xdg-desktop-portal is not running; install it with the backend for your \
                     desktop (xdg-desktop-portal-kde, -gnome, -wlr, -hyprland)"
                .into(),
        },
        _ => broken(error),
    }
}

pub(super) fn close(connection: Connection) {
    if let Err(error) = connection.close() {
        log::debug!("portal: {error}");
    }
}

impl Portal {
    pub(super) fn connect_to(address: Option<&str>) -> Result<Self, CaptureError> {
        let connection = connect(address, Duration::from_secs(10))?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(BUS_NAME)
            .and_then(|rule| rule.path_namespace(OBJECT))
            .map(|rule| rule.build().to_string())
            .map_err(no_bus)?;
        // The iterator does not get the rule: it would take it back from the bus at its end, which
        // is when the connection is closed already. The bus forgets the rule with the connection.
        let messages = MessageIterator::from(&connection);
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "AddMatch",
                &rule,
            )
            .map_err(no_bus)?;
        let (tx, signals) = flume::unbounded();
        std::thread::Builder::new()
            .name("capture-portal".into())
            .spawn(move || {
                // Ends when the connection is closed.
                for message in messages.map_while(Result::ok) {
                    if is_of_portal(&message) && tx.send(message).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| CaptureError::backend("cannot start a thread", error))?;
        Ok(Self {
            connection,
            signals,
        })
    }

    /// Tells the portal which program this is. It goes by the desktop entry and may not find one; then,
    /// and before version 1.20, it finds out by itself or asks without a name.
    pub(super) fn register(&self) {
        let interface = "org.freedesktop.host.portal.Registry";
        let body = (APP_ID, Options::new());
        let reply =
            self.connection
                .call_method(Some(BUS_NAME), OBJECT, Some(interface), "Register", &body);
        if let Err(error) = reply {
            log::debug!("the portal does not know this program: {error}");
        }
    }

    pub(super) fn property<T: TryFrom<OwnedValue>>(
        &self,
        interface: &str,
        name: &str,
    ) -> Result<Option<T>, CaptureError> {
        property(&self.connection, interface, name).map_err(no_answer)
    }

    /// Calls a method that answers through a request object, and waits for that. When it gives up, it
    /// takes the question off the screen.
    pub(super) fn request<B>(
        &self,
        interface: &str,
        method: &str,
        body: &B,
        until: Until<'_>,
    ) -> Result<(u32, Results), CaptureError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let reply = self
            .connection
            .call_method(Some(BUS_NAME), OBJECT, Some(interface), method, body)
            .map_err(|error| CaptureError::backend(format!("portal: {method} failed"), error))?;
        let request: OwnedObjectPath = reply.body().deserialize().map_err(broken)?;
        loop {
            let message = match until.next(&self.signals) {
                Ok(Some(message)) => message,
                Ok(None) => {
                    return Err(CaptureError::PortalMissing {
                        reason: "the connection to it was lost".into(),
                    });
                }
                Err(given_up) => {
                    self.close(request.as_str(), REQUEST);
                    return Err(given_up);
                }
            };
            let header = message.header();
            let is_answer = header.path().is_some_and(|path| *path == *request)
                && header.interface().is_some_and(|name| name == REQUEST)
                && header.member().is_some_and(|name| name == "Response");
            if is_answer {
                return message.body().deserialize().map_err(broken);
            }
        }
    }

    pub(super) fn close(&self, path: &str, interface: &str) {
        let result =
            self.connection
                .call_method(Some(BUS_NAME), path, Some(interface), "Close", &());
        if let Err(error) = result {
            log::debug!("portal: cannot close {path}: {error}");
        }
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        // Also ends every session and request of this connection, and the signal thread.
        close(self.connection.clone());
    }
}

/// Whether this is a signal of an object of the portal. The bus sends nothing else but answers, and
/// what is about the connection itself.
pub(super) fn is_of_portal(message: &Message) -> bool {
    let header = message.header();
    let is_below = |path: &str| path.strip_prefix(OBJECT).is_some_and(is_end_of_path);
    message.message_type() == Type::Signal && header.path().is_some_and(|path| is_below(path))
}

fn is_end_of_path(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with('/')
}

pub(super) fn broken(error: impl std::fmt::Display) -> CaptureError {
    CaptureError::backend("portal: unexpected answer", error)
}

/// A name for the next request or session object.
pub(super) fn handle_token() -> Value<'static> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let number = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("deck_capture_{number}").into()
}

pub(super) fn text(results: &Results, name: &str) -> Option<String> {
    let value: &str = results.get(name)?.downcast_ref().ok()?;
    Some(value.to_owned())
}

/// What the user or the desktop has answered with a code other than 0.
pub(super) fn refused(code: u32) -> CaptureError {
    match code {
        1 => CaptureError::Cancelled,
        _ => CaptureError::Dismissed,
    }
}
