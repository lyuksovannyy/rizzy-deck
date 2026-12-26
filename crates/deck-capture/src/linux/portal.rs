//! The XDG desktop portal: asks the user for a screen, a window or camera access and gets a
//! PipeWire connection for it.
//!
//! Every portal call answers twice: the method returns the path of a request object at once, and
//! that object sends a `Response` signal when the user is done. All signals of the portal are
//! forwarded to a channel by one thread, from before the first call on, so none is missed.
//!
//! A session ends with the connection that it was made on, so each has a [`Portal`] of its own. What
//! the portal can do is asked whenever sources are listed; [`Questions`] keeps one connection for that, as
//! long as the [`Capture`](crate::Capture) that lists them lives.

use super::pipewire_stream::{self, Remote, Target};
use crate::error::CaptureError;
use crate::source::{CaptureOptions, PickTarget};
use crate::stream::{Backend, CaptureStream, Sink, Stage, StopSignal, spawn};
use crate::tokens::TokenStore;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{MatchRule, Message};

const BUS_NAME: &str = "org.freedesktop.portal.Desktop";
const OBJECT: &str = "/org/freedesktop/portal/desktop";
const SCREEN_CAST: &str = "org.freedesktop.portal.ScreenCast";
const CAMERA: &str = "org.freedesktop.portal.Camera";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";

/// Bits of `AvailableSourceTypes`, and what a stream says it is.
const TYPE_MONITOR: u32 = 1;
const TYPE_WINDOW: u32 = 2;
/// Bits of `AvailableCursorModes`.
const CURSOR_HIDDEN: u32 = 1;
const CURSOR_EMBEDDED: u32 = 2;
const CURSOR_METADATA: u32 = 4;
/// Keep the permission until the user revokes it in the system settings.
const PERSIST_UNTIL_REVOKED: u32 = 2;
/// How long after the end of the picture the portal may take to say that the session was closed.
const CLOSED_GRACE: Duration = Duration::from_millis(700);

type Options<'a> = HashMap<&'a str, Value<'a>>;
type Results = HashMap<String, OwnedValue>;

struct Portal {
    connection: Connection,
    signals: flume::Receiver<Message>,
}

/// Connects to the bus of the session, or to the one at `address`.
fn connect(address: Option<&str>, timeout: Duration) -> Result<Connection, CaptureError> {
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
fn property<T: TryFrom<OwnedValue>>(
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

fn no_answer(error: zbus::Error) -> CaptureError {
    match &error {
        zbus::Error::MethodError(kind, ..) if is_missing(kind) => CaptureError::PortalMissing {
            reason: "xdg-desktop-portal is not running; install it with the backend for your \
                     desktop (xdg-desktop-portal-kde, -gnome, -wlr, -hyprland)"
                .into(),
        },
        _ => broken(error),
    }
}

fn close(connection: Connection) {
    if let Err(error) = connection.close() {
        log::debug!("portal: {error}");
    }
}

/// Asks the portal what it can do, over one connection for all questions. It shows no dialog.
#[derive(Debug, Default)]
pub(super) struct Questions {
    /// Instead of the bus of the session.
    pub(super) address: Option<String>,
    connection: Mutex<Option<Connection>>,
}

impl Questions {
    /// Whether the portal knows of a camera; an error if there is no camera portal.
    pub fn camera_present(&self) -> Result<bool, CaptureError> {
        let answer = self.ask(CAMERA, "IsCameraPresent")?;
        answer.ok_or_else(no_camera_support)
    }

    /// What the picker of this desktop can offer. An error if it has none.
    pub fn screen_targets(&self) -> Result<Vec<PickTarget>, CaptureError> {
        let types = self.ask(SCREEN_CAST, "AvailableSourceTypes")?;
        let types: u32 = types.unwrap_or(0);
        let targets: Vec<_> = [
            (TYPE_MONITOR, PickTarget::Display),
            (TYPE_WINDOW, PickTarget::Window),
        ]
        .into_iter()
        .filter(|(bit, _)| types & bit != 0)
        .map(|(_, target)| target)
        .collect();
        if targets.is_empty() {
            return Err(no_screen_cast());
        }
        Ok(targets)
    }

    fn ask<T: TryFrom<OwnedValue>>(
        &self,
        interface: &str,
        name: &str,
    ) -> Result<Option<T>, CaptureError> {
        let mut slot = self.connection.lock();
        if let Some(connection) = &*slot {
            match property(connection, interface, name) {
                Err(error) if is_lost(&error) => {
                    log::debug!("portal: connecting again: {error}");
                    *slot = None;
                }
                answer => return answer.map_err(no_answer),
            }
        }
        let connection = connect(self.address.as_deref(), Duration::from_secs(3))?;
        let answer = property(&connection, interface, name);
        match &answer {
            Err(error) if is_lost(error) => close(connection),
            _ => *slot = Some(connection),
        }
        answer.map_err(no_answer)
    }
}

/// Whether the connection is of no use any more. One that takes too long to answer still is.
fn is_lost(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::InputOutput(error) => error.kind() != std::io::ErrorKind::TimedOut,
        _ => false,
    }
}

impl Drop for Questions {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.get_mut().take() {
            close(connection);
        }
    }
}

fn no_camera_support() -> CaptureError {
    CaptureError::PortalMissing {
        reason: "it has no Camera support".into(),
    }
}

impl Portal {
    fn connect_to(address: Option<&str>) -> Result<Self, CaptureError> {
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

    fn property<T: TryFrom<OwnedValue>>(
        &self,
        interface: &str,
        name: &str,
    ) -> Result<Option<T>, CaptureError> {
        property(&self.connection, interface, name).map_err(no_answer)
    }

    /// Calls a method that answers through a request object, and waits for that.
    fn request<B>(
        &self,
        interface: &str,
        method: &str,
        body: &B,
        stop: &StopSignal,
    ) -> Result<(u32, Results), CaptureError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let reply = self
            .connection
            .call_method(Some(BUS_NAME), OBJECT, Some(interface), method, body)
            .map_err(|error| CaptureError::backend(format!("portal: {method} failed"), error))?;
        let request: OwnedObjectPath = reply.body().deserialize().map_err(broken)?;
        enum Event {
            Signal(Result<Message, flume::RecvError>),
            Stop,
        }
        loop {
            let event = if stop.is_set() {
                Event::Stop
            } else {
                flume::Selector::new()
                    .recv(&self.signals, Event::Signal)
                    .recv(stop.receiver(), |_| Event::Stop)
                    .wait()
            };
            match event {
                Event::Signal(Ok(message)) => {
                    let header = message.header();
                    let is_answer = header.path().is_some_and(|path| *path == *request)
                        && header.interface().is_some_and(|name| name == REQUEST)
                        && header.member().is_some_and(|name| name == "Response");
                    if is_answer {
                        return message.body().deserialize().map_err(broken);
                    }
                }
                Event::Signal(Err(_)) => {
                    return Err(CaptureError::PortalMissing {
                        reason: "the connection to it was lost".into(),
                    });
                }
                Event::Stop => {
                    // Takes the dialog off the screen.
                    self.close(request.as_str(), REQUEST);
                    return Err(CaptureError::Ended("opening was given up".into()));
                }
            }
        }
    }

    fn close(&self, path: &str, interface: &str) {
        let result =
            self.connection
                .call_method(Some(BUS_NAME), path, Some(interface), "Close", &());
        if let Err(error) = result {
            log::debug!("portal: cannot close {path}: {error}");
        }
    }

    fn open_remote<B>(&self, interface: &str, body: &B) -> Result<OwnedFd, CaptureError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let method = "OpenPipeWireRemote";
        let reply = self
            .connection
            .call_method(Some(BUS_NAME), OBJECT, Some(interface), method, body)
            .map_err(|error| CaptureError::backend(format!("portal: {method} failed"), error))?;
        let fd: zbus::zvariant::OwnedFd = reply.body().deserialize().map_err(broken)?;
        Ok(fd.into())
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
fn is_of_portal(message: &Message) -> bool {
    let header = message.header();
    let is_below = |path: &str| path.strip_prefix(OBJECT).is_some_and(is_end_of_path);
    message.message_type() == Type::Signal && header.path().is_some_and(|path| is_below(path))
}

fn is_end_of_path(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with('/')
}

fn broken(error: impl std::fmt::Display) -> CaptureError {
    CaptureError::backend("portal: unexpected answer", error)
}

/// A name for the next request or session object.
fn handle_token() -> Value<'static> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let number = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("deck_capture_{number}").into()
}

fn no_screen_cast() -> CaptureError {
    CaptureError::PortalMissing {
        reason: "it has no ScreenCast support for this desktop; install the portal backend for it \
                 (xdg-desktop-portal-kde, -gnome, -wlr, -hyprland)"
            .into(),
    }
}

/// What to ask the portal for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Plan {
    types: u32,
    /// `None` for portals that do not know the option.
    cursor: Option<u32>,
    persist: bool,
}

/// Chooses among what the portal offers; `None` if it cannot offer the target.
fn plan(
    target: PickTarget,
    cursor: bool,
    version: u32,
    available_types: u32,
    available_cursors: u32,
) -> Option<Plan> {
    let wanted = match target {
        PickTarget::Display => TYPE_MONITOR,
        PickTarget::Window => TYPE_WINDOW,
        PickTarget::Any => TYPE_MONITOR | TYPE_WINDOW,
    };
    let types = wanted & available_types;
    // The compositor draws the pointer better than we can, at its real size and without another
    // copy of the picture. Metadata is the second best.
    let order: &[u32] = if cursor {
        &[CURSOR_EMBEDDED, CURSOR_METADATA]
    } else {
        // Without the pointer in metadata we can leave it out ourselves.
        &[CURSOR_HIDDEN, CURSOR_METADATA]
    };
    (types != 0).then(|| Plan {
        types,
        cursor: order
            .iter()
            .copied()
            .find(|mode| available_cursors & mode != 0)
            .filter(|_| version >= 2),
        persist: version >= 4,
    })
}

/// The first stream of a `Start` answer: its node and kind.
fn first_stream(results: &Results) -> Option<(u32, Option<u32>)> {
    let streams = results.get("streams")?.try_clone().ok()?;
    let streams = Vec::<(u32, Results)>::try_from(streams).ok()?;
    let (node, properties) = streams.into_iter().next()?;
    let kind = properties
        .get("source_type")
        .and_then(|kind| u32::try_from(kind).ok());
    Some((node, kind))
}

fn text(results: &Results, name: &str) -> Option<String> {
    let value: &str = results.get(name)?.downcast_ref().ok()?;
    Some(value.to_owned())
}

/// What the user or the desktop has answered with a code other than 0.
fn refused(code: u32) -> CaptureError {
    match code {
        1 => CaptureError::Cancelled,
        _ => CaptureError::Dismissed,
    }
}

/// Opens the picker of the portal on the bus at `address`, or on that of the session.
pub(super) fn open_screen(
    address: Option<String>,
    target: PickTarget,
    key: &str,
    tokens: TokenStore,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let (key, own_options) = (key.to_owned(), options.clone());
    spawn(Backend::Portal, options, move |sink, stop| {
        let portal = Portal::connect_to(address.as_deref())?;
        let (session, screen) = ask_for_screen(
            &portal,
            target,
            &key,
            &tokens,
            own_options.cursor,
            sink,
            stop,
        )?;
        let (tell, closed_by_desktop) = flume::bounded(1);
        let result = pipewire_stream::run(screen, &own_options, sink, stop, |closed| {
            let (signals, session) = (portal.signals.clone(), session.clone());
            // The user stopped sharing, or the window is gone. Ends with the connection.
            std::thread::spawn(move || {
                for message in signals {
                    let header = message.header();
                    if header.path().is_some_and(|path| path.as_str() == session)
                        && header.interface().is_some_and(|name| name == SESSION)
                        && header.member().is_some_and(|name| name == "Closed")
                    {
                        let _ = tell.try_send(());
                        closed();
                    }
                }
            });
        });
        let result = why_it_ended(result, || {
            !stop.is_set() && closed_by_desktop.recv_timeout(CLOSED_GRACE).is_ok()
        });
        if matches!(result, Err(CaptureError::Stopped)) {
            // The permission was taken back, so the next opening has to ask again.
            if let Err(error) = tokens.set(&key, None) {
                log::warn!("{error}");
            }
        }
        portal.close(&session, SESSION);
        result
    })
}

/// Tells a stream that the desktop closed from one that broke. The picture often ends a moment
/// before the portal says that the session is closed, and `closed` waits for that.
fn why_it_ended(
    result: Result<(), CaptureError>,
    closed: impl FnOnce() -> bool,
) -> Result<(), CaptureError> {
    match result {
        Err(error) if !matches!(error, CaptureError::Stopped) && closed() => {
            log::debug!("portal: the session was closed ({error})");
            Err(CaptureError::Stopped)
        }
        other => other,
    }
}

/// The way from a session to a PipeWire connection. Returns the session and what to connect to.
fn ask_for_screen(
    portal: &Portal,
    target: PickTarget,
    key: &str,
    tokens: &TokenStore,
    cursor: bool,
    sink: &mut Sink,
    stop: &StopSignal,
) -> Result<(String, Remote), CaptureError> {
    let property = |name| portal.property::<u32>(SCREEN_CAST, name);
    let version = property("version")?.ok_or_else(no_screen_cast)?;
    let types = property("AvailableSourceTypes")?.unwrap_or(0);
    let cursors = property("AvailableCursorModes")?.unwrap_or(0);
    let plan = plan(target, cursor, version, types, cursors).ok_or_else(|| {
        CaptureError::PortalMissing {
            reason: format!("the picker of this desktop cannot offer {target:?} sources"),
        }
    })?;
    sink.stage(Stage::PortalConnected);
    log::debug!("ScreenCast portal version {version}, {plan:?}");

    let create = Options::from([
        ("handle_token", handle_token()),
        ("session_handle_token", handle_token()),
    ]);
    let (code, results) = portal.request(SCREEN_CAST, "CreateSession", &(create,), stop)?;
    if code != 0 {
        log::info!("{key}: the portal made no session (code {code})");
        // No desktop asks the user this early, so any other code than that of a no is a fault.
        return Err(match code {
            1 => CaptureError::Cancelled,
            _ => broken(format!("no session (code {code})")),
        });
    }
    let session = text(&results, "session_handle").ok_or_else(|| broken("no session"))?;
    let session_path = OwnedObjectPath::try_from(session.as_str()).map_err(broken)?;
    sink.stage(Stage::SessionCreated);

    let mut select = Options::from([
        ("handle_token", handle_token()),
        ("types", plan.types.into()),
        ("multiple", false.into()),
    ]);
    if let Some(mode) = plan.cursor {
        select.insert("cursor_mode", mode.into());
    }
    let token = tokens.get(key).filter(|_| plan.persist);
    let has_token = token.is_some();
    if plan.persist {
        select.insert("persist_mode", PERSIST_UNTIL_REVOKED.into());
        if let Some(token) = &token {
            select.insert("restore_token", token.clone().into());
        }
    }
    // Forgotten before the question and not after it: the program may be ended while the dialog is open,
    // and the used token would have the desktop ask again at the next start.
    let remember = |token: Option<&str>| {
        if let Err(error) = tokens.set(key, token) {
            log::warn!("{error}");
        }
    };
    if token.is_some() {
        remember(None);
    }
    let body = (&session_path, select);
    let selected = portal.request(SCREEN_CAST, "SelectSources", &body, stop);
    if !matches!(selected, Ok((0, _))) && token.is_some() {
        // Nothing was started with it.
        remember(token.as_deref());
    }
    let (code, _) = selected?;
    if code != 0 {
        // Those of wlroots and Hyprland ask here already.
        log::info!("{key}: the portal selected no source (code {code})");
        return Err(refused(code));
    }
    sink.stage(Stage::SourcesSelected);

    let start = Options::from([("handle_token", handle_token())]);
    sink.stage(Stage::Picker);
    let body = (&session_path, "", start);
    let answer = portal.request(SCREEN_CAST, "Start", &body, stop);
    // Only an answer brings a new token. The old one is used up in any case.
    let token = match &answer {
        Ok((0, results)) if plan.persist => text(results, "restore_token"),
        _ => None,
    };
    remember(token.as_deref());
    let (code, results) = answer.inspect_err(|error| {
        log::info!("{key}: no answer to Start (token sent: {has_token}): {error}");
    })?;
    log::info!(
        "{key}: Start gave code {code} (token sent: {has_token}, token given: {})",
        token.is_some()
    );
    if code != 0 {
        return Err(refused(code));
    }
    let (node, kind) =
        first_stream(&results).ok_or_else(|| broken("no stream in the answer to Start"))?;
    sink.stage(Stage::Granted);

    let remote_options = Options::new();
    let fd = portal.open_remote(SCREEN_CAST, &(&session_path, remote_options))?;
    sink.stage(Stage::RemoteOpened);
    let remote = Remote {
        fd: Some(fd),
        target: Target::Screen {
            node,
            // Only windows can have transparent parts.
            opaque: kind.map_or(target == PickTarget::Display, |kind| kind != TYPE_WINDOW),
            draw_cursor: cursor && plan.cursor == Some(CURSOR_METADATA),
        },
    };
    Ok((session, remote))
}

pub(super) fn open_camera(
    address: Option<String>,
    name: Option<String>,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let own_options = options.clone();
    spawn(Backend::Portal, options, move |sink, stop| {
        let portal = Portal::connect_to(address.as_deref())?;
        let is_present = portal.property(CAMERA, "IsCameraPresent")?;
        if !is_present.ok_or_else(no_camera_support)? {
            // Asking for access would only be refused, without a dialog.
            return Err(CaptureError::NotFound("a PipeWire camera".into()));
        }
        sink.stage(Stage::PortalConnected);
        let access = Options::from([("handle_token", handle_token())]);
        sink.stage(Stage::Picker);
        let (code, _) = portal.request(CAMERA, "AccessCamera", &(access,), stop)?;
        if code != 0 {
            return Err(CaptureError::PermissionDenied {
                what: "the camera".into(),
                hint: "allow camera access for this application in the system settings".into(),
            });
        }
        sink.stage(Stage::Granted);
        let fd = portal.open_remote(CAMERA, &(Options::new(),))?;
        sink.stage(Stage::RemoteOpened);
        let remote = Remote {
            fd: Some(fd),
            target: Target::Camera { name },
        };
        pipewire_stream::run(remote, &own_options, sink, stop, |_| {})
    })
}

#[cfg(test)]
#[path = "portal_tests.rs"]
mod bus_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_use_what_the_portal_offers() {
        let kde = |target, cursor| plan(target, cursor, 6, 7, 7).unwrap();
        assert_eq!(
            kde(PickTarget::Display, true),
            Plan {
                types: TYPE_MONITOR,
                cursor: Some(CURSOR_EMBEDDED),
                persist: true
            }
        );
        assert_eq!(kde(PickTarget::Any, false).types, 3);
        assert_eq!(kde(PickTarget::Any, false).cursor, Some(CURSOR_HIDDEN));
        let metadata_only = plan(PickTarget::Window, true, 6, 3, 4).unwrap();
        assert_eq!(metadata_only.cursor, Some(CURSOR_METADATA));
        // wlroots only has monitors; old portals neither cursors nor tokens.
        assert_eq!(plan(PickTarget::Window, true, 4, 1, 7), None);
        let old = plan(PickTarget::Any, true, 1, 1, 0).unwrap();
        assert_eq!((old.types, old.cursor, old.persist), (1, None, false));
    }

    #[test]
    fn a_closed_session_is_told_from_a_broken_stream() {
        let gone = || Err(CaptureError::Ended("PipeWire disconnected it".into()));
        let stopped = why_it_ended(gone(), || true);
        assert!(matches!(stopped, Err(CaptureError::Stopped)));
        assert_eq!(why_it_ended(gone(), || false), gone());
        // An end that was asked for, and one that is known already, wait for nothing.
        assert_eq!(why_it_ended(Ok(()), || unreachable!()), Ok(()));
        let known = Err(CaptureError::Stopped);
        assert_eq!(why_it_ended(known.clone(), || unreachable!()), known);
    }

    #[test]
    fn answers_of_the_portal_are_understood() {
        let own = |value: Value<'_>| OwnedValue::try_from(value).unwrap();
        let properties = Options::from([("source_type", TYPE_WINDOW.into())]);
        let results = Results::from([
            ("streams".to_owned(), own(vec![(77u32, properties)].into())),
            ("restore_token".to_owned(), own("abc".into())),
        ]);
        assert_eq!(first_stream(&results), Some((77, Some(TYPE_WINDOW))));
        assert_eq!(text(&results, "restore_token").as_deref(), Some("abc"));
        assert_eq!(text(&results, "streams"), None);
        assert_eq!(first_stream(&Results::new()), None);
        let empty: Vec<(u32, Options<'_>)> = Vec::new();
        let results = Results::from([("streams".to_owned(), own(empty.into()))]);
        assert_eq!(first_stream(&results), None);
    }
}
