//! Typing through the RemoteDesktop portal (`org.freedesktop.portal.RemoteDesktop`).
//!
//! The desktop asks the person once whether this app may control the keyboard. With a token file
//! the permission is remembered. GNOME 43 and KDE Plasma 5.27 or later take keysyms for every
//! character.
//!
//! The session setup up to the permission dialog was run on KDE Plasma 6; typing through a granted
//! session was not, because it takes a person to allow it.

use crate::error::{InputError, Result};
use crate::simulate::linux::text::keysym;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const SERVICE: &str = "the RemoteDesktop portal";
const NAME: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.RemoteDesktop";

/// `DeviceType` of the portal.
const KEYBOARD: u32 = 1;
/// `persist_mode`: until the person revokes it.
const PERSIST: u32 = 2;

/// How long calls that show nothing may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the person gets to answer the dialog.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(120);

type Options<'a> = HashMap<&'a str, Value<'a>>;
type Results = HashMap<String, OwnedValue>;

/// A session with permission to type.
pub(crate) struct Portal {
    connection: Connection,
    session: OwnedObjectPath,
}

fn error(error: zbus::Error) -> InputError {
    if let zbus::Error::MethodError(name, _, _) = &error {
        let name = name.as_str();
        if name.ends_with("ServiceUnknown")
            || name.ends_with("UnknownMethod")
            || name.ends_with("UnknownInterface")
            || name.ends_with("NameHasNoOwner")
        {
            return InputError::unsupported(
                SERVICE,
                "install xdg-desktop-portal and the backend of the desktop \
                 (xdg-desktop-portal-gnome or xdg-desktop-portal-kde)",
            );
        }
    }
    InputError::service(SERVICE, error)
}

impl Portal {
    /// Opens a session. It shows the permission dialog, unless the token file has a valid token.
    pub fn open(token_file: Option<PathBuf>) -> Result<Self> {
        let portal = Self::create()?;
        let token = token_file.as_ref().and_then(|path| {
            let text = std::fs::read_to_string(path).ok()?;
            Some(text.trim().to_owned()).filter(|token| !token.is_empty())
        });
        portal.select_keyboard(token.as_deref())?;
        let results = portal.start()?;
        if let (Some(path), Some(token)) = (token_file, text(&results, "restore_token")) {
            // The old token is used up, so failing to save means one more dialog next time.
            if let Err(error) = deck_core::fs::write_atomic(&path, token) {
                log::warn!("could not save the portal token: {error}");
            }
        }
        Ok(portal)
    }

    fn create() -> Result<Self> {
        let connection = zbus::blocking::connection::Builder::session()
            .and_then(|builder| builder.method_timeout(CALL_TIMEOUT).build())
            .map_err(error)?;
        let session_token = token();
        let results = request(&connection, CALL_TIMEOUT, |connection, handle| {
            let options = Options::from([
                ("handle_token", handle.into()),
                ("session_handle_token", session_token.as_str().into()),
            ]);
            connection.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "CreateSession",
                &(options,),
            )
        })?;
        let session = text(&results, "session_handle")
            .and_then(|path| OwnedObjectPath::try_from(path).ok())
            .ok_or_else(|| InputError::service(SERVICE, "it returned no session"))?;
        Ok(Self {
            connection,
            session,
        })
    }

    fn select_keyboard(&self, restore: Option<&str>) -> Result<()> {
        request(&self.connection, CALL_TIMEOUT, |connection, handle| {
            let mut options = Options::from([
                ("handle_token", handle.into()),
                ("types", KEYBOARD.into()),
                ("persist_mode", PERSIST.into()),
            ]);
            if let Some(token) = restore {
                options.insert("restore_token", token.into());
            }
            connection.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "SelectDevices",
                &(&self.session, options),
            )
        })?;
        Ok(())
    }

    fn start(&self) -> Result<Results> {
        let results = request(&self.connection, DIALOG_TIMEOUT, |connection, handle| {
            let options = Options::from([("handle_token", handle.into())]);
            connection.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "Start",
                &(&self.session, "", options),
            )
        })?;
        let devices = results
            .get("devices")
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(0);
        if devices & KEYBOARD == 0 {
            return Err(refused());
        }
        Ok(results)
    }

    /// Types the text.
    pub fn type_text(&mut self, text: &str, delay: Duration) -> Result<()> {
        for character in text.chars() {
            for state in [1u32, 0] {
                self.connection
                    .call_method(
                        Some(NAME),
                        PATH,
                        Some(INTERFACE),
                        "NotifyKeyboardKeysym",
                        &(
                            &self.session,
                            Options::new(),
                            keysym(character) as i32,
                            state,
                        ),
                    )
                    .map_err(error)?;
            }
            std::thread::sleep(delay);
        }
        Ok(())
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        let closed = self.connection.call_method(
            Some(NAME),
            &self.session,
            Some("org.freedesktop.portal.Session"),
            "Close",
            &(),
        );
        if let Err(error) = closed {
            log::debug!("the portal session was gone already: {error}");
        }
    }
}

fn refused() -> InputError {
    InputError::Permission {
        what: "typing through the RemoteDesktop portal".into(),
        fix: "Allow Rizzy Deck to control the keyboard when the desktop asks for it".into(),
    }
}

/// A string for a D-Bus object path that this process did not use yet.
fn token() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("rizzy_deck_{}_{next}", std::process::id())
}

fn text(results: &Results, key: &str) -> Option<String> {
    String::try_from(results.get(key)?.try_clone().ok()?).ok()
}

/// Calls a portal method that answers with a `Response` signal, and waits for the signal.
fn request(
    connection: &Connection,
    timeout: Duration,
    call: impl FnOnce(&Connection, &str) -> zbus::Result<zbus::Message>,
) -> Result<Results> {
    let handle = token();
    let sender = connection
        .unique_name()
        .map(|name| name.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    // The path is known in advance, so that listening can start before the answer can come.
    let path = format!("{PATH}/request/{sender}/{handle}");
    let path = ObjectPath::try_from(path).map_err(|e| InputError::service(SERVICE, e))?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .and_then(|rule| rule.member("Response"))
        .and_then(|rule| rule.path(path.clone()))
        .map_err(error)?
        .build();
    let responses = MessageIterator::for_match_rule(rule, connection, Some(1)).map_err(error)?;
    let (tx, rx) = flume::bounded(1);
    std::thread::Builder::new()
        .name("deck-portal".into())
        .spawn(move || {
            let mut responses = responses;
            if let Some(response) = responses.next() {
                let _ = tx.send(response);
            }
        })
        .map_err(|error| InputError::os("starting a thread for the portal", error))?;
    let close = || {
        // Ends the dialog, and with an answer also the thread.
        let _ = connection.call_method(
            Some(NAME),
            &path,
            Some("org.freedesktop.portal.Request"),
            "Close",
            &(),
        );
    };
    if let Err(e) = call(connection, &handle) {
        return Err(error(e));
    }
    let message = match rx.recv_timeout(timeout) {
        Ok(Ok(message)) => message,
        Ok(Err(e)) => return Err(error(e)),
        Err(_) => {
            close();
            return Err(InputError::service(SERVICE, "nobody answered in time"));
        }
    };
    let (code, results): (u32, Results) = message.body().deserialize().map_err(error)?;
    match code {
        0 => Ok(results),
        1 => Err(refused()),
        _ => Err(InputError::service(SERVICE, "it ended the request")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unique_path_parts() {
        let (a, b) = (token(), token());
        assert_ne!(a, b);
        assert!(ObjectPath::try_from(format!("/a/{a}")).is_ok());
    }

    /// Goes as far as possible without showing the permission dialog.
    #[test]
    #[ignore = "needs a desktop with the RemoteDesktop portal"]
    fn session_is_set_up() {
        let portal = Portal::create().unwrap();
        portal.select_keyboard(None).unwrap();
        assert!(portal.session.as_str().contains("/session/"));
    }
}
