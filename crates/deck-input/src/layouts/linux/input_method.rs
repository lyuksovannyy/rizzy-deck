//! Whether an input method composes the text, so that keys are not characters.
//!
//! Input methods sit between the keyboard and the application, so no desktop tells about them among its
//! layouts. Fcitx 5 and IBus are asked themselves which engine is on: both also have engines for plain
//! layouts, which change nothing. Written after their sources (`dbusmodule.cpp` of Fcitx 5; `server.c`,
//! `ibusimpl.c` and `ibusenginedesc.c` of IBus) and not run against either yet.

use crate::error::{InputError, Result};
use std::time::Duration;
use zbus::blocking::{Connection, connection, fdo::DBusProxy};
use zbus::zvariant::{OwnedValue, Value};

const SERVICE: &str = "the input method";
/// It is asked while somebody waits for a fix.
const PATIENCE: Duration = Duration::from_millis(500);

const FCITX5: &str = "org.fcitx.Fcitx5";
/// How the names of the older ones start.
const FCITX: &str = "org.fcitx.Fcitx";
const IBUS: &str = "org.freedesktop.IBus";
const IBUS_PORTAL: &str = "org.freedesktop.portal.IBus";
const IBUS_PATH: &str = "/org/freedesktop/IBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Asks the input methods that run in this session.
pub struct InputMethods {
    session: Connection,
    /// IBus has a bus of its own, at this address.
    ibus: Option<(String, Connection)>,
}

impl InputMethods {
    /// Connects to the session.
    pub fn open() -> Result<Self> {
        let error = |error| InputError::service("D-Bus", error);
        let session = connection::Builder::session()
            .and_then(|builder| builder.method_timeout(PATIENCE).build())
            .map_err(error)?;
        Ok(Self {
            session,
            ibus: None,
        })
    }

    /// Whether what is typed now goes through an engine that composes text.
    ///
    /// # Errors
    ///
    /// One that runs did not say.
    pub fn compose(&mut self) -> Result<bool> {
        let names = DBusProxy::new(&self.session).and_then(|bus| Ok(bus.list_names()?));
        let names = names.map_err(|error| InputError::service("D-Bus", error))?;
        let engine = match running(names.iter().map(|name| name.as_str())) {
            Running::None => return Ok(false),
            Running::Fcitx5 => self.fcitx5(),
            Running::Ibus => self.ibus(),
            Running::Other => Err(zbus::Error::Failure("it is not known how to ask it".into())),
        };
        let engine = engine.map_err(|error| InputError::service(SERVICE, error))?;
        composes(&engine).ok_or_else(|| InputError::service(SERVICE, "it names no engine"))
    }

    fn fcitx5(&self) -> zbus::Result<String> {
        let controller = Some("org.fcitx.Fcitx.Controller1");
        let method = "CurrentInputMethod";
        let reply =
            (self.session).call_method(Some(FCITX5), "/controller", controller, method, &())?;
        reply.body().deserialize()
    }

    fn ibus(&mut self) -> zbus::Result<String> {
        let address: String = property(&self.session, "Address")?.try_into()?;
        if self
            .ibus
            .as_ref()
            .is_none_or(|(known, _)| *known != address)
        {
            let builder = connection::Builder::address(address.as_str())?;
            let connection = builder.method_timeout(PATIENCE).build()?;
            self.ibus = Some((address, connection));
        }
        let Some((_, connection)) = &self.ibus else {
            return Err(zbus::Error::InterfaceNotFound);
        };
        let engine = match property(connection, "GlobalEngine") {
            Ok(engine) => engine,
            Err(error) => {
                // A connection that broke is made anew the next time.
                self.ibus = None;
                return Err(error);
            }
        };
        engine_name(&engine)
            .map(ToOwned::to_owned)
            .ok_or_else(|| zbus::Error::Failure("IBus describes its engine in another way".into()))
    }
}

fn property(bus: &Connection, name: &str) -> zbus::Result<OwnedValue> {
    let reply = bus.call_method(
        Some(IBUS),
        IBUS_PATH,
        Some(PROPERTIES),
        "Get",
        &(IBUS, name),
    )?;
    reply.body().deserialize()
}

#[derive(Debug, PartialEq, Eq)]
enum Running {
    None,
    Fcitx5,
    Ibus,
    /// One that cannot be asked.
    Other,
}

/// Which one runs, by the names on the session's bus. Fcitx 5 also takes the names of others, for the
/// applications that only know those.
fn running<'a>(names: impl Iterator<Item = &'a str>) -> Running {
    let mut found = Running::None;
    for name in names {
        if name == FCITX5 {
            return Running::Fcitx5;
        } else if name.starts_with(FCITX) {
            found = Running::Other;
        } else if (name == IBUS || name == IBUS_PORTAL) && found == Running::None {
            found = Running::Ibus;
        }
    }
    found
}

/// Whether the engine of this name composes text. `None` without a name.
fn composes(engine: &str) -> Option<bool> {
    // The plain layouts of Fcitx and of IBus.
    let is_plain = engine.starts_with("keyboard-") || engine.starts_with("xkb:");
    (!engine.is_empty()).then_some(!is_plain)
}

/// The name in what IBus says about an engine: `IBusEngineDesc`, a dictionary, the name and the rest.
fn engine_name<'a>(value: &'a Value<'_>) -> Option<&'a str> {
    match value {
        Value::Value(inner) => engine_name(inner),
        Value::Structure(engine) => match engine.fields() {
            [Value::Str(kind), _, Value::Str(name), ..] if kind.as_str() == "IBusEngineDesc" => {
                Some(name.as_str())
            }
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn the_one_that_runs_is_found_by_its_name() {
        let of = |names: &[&str]| running(names.iter().copied());
        assert_eq!(of(&["org.kde.KWin", ":1.7"]), Running::None);
        assert_eq!(of(&[IBUS, "org.kde.KWin"]), Running::Ibus);
        assert_eq!(of(&[IBUS_PORTAL]), Running::Ibus);
        // Fcitx 5 stands in for IBus as well.
        assert_eq!(of(&[IBUS, FCITX5, IBUS_PORTAL]), Running::Fcitx5);
        assert_eq!(of(&[IBUS, "org.fcitx.Fcitx-0"]), Running::Other);
        assert_eq!(of(&["org.fcitx.Fcitx-0", IBUS]), Running::Other);
    }

    #[test]
    fn plain_layouts_compose_nothing() {
        for plain in ["keyboard-us", "keyboard-us-intl", "xkb:ru::rus"] {
            assert_eq!(composes(plain), Some(false), "{plain}");
        }
        for engine in ["pinyin", "mozc-jp", "libpinyin", "hangul"] {
            assert_eq!(composes(engine), Some(true), "{engine}");
        }
        assert_eq!(composes(""), None);
    }

    #[test]
    fn the_engine_of_ibus_is_read() {
        let engine = |kind: &'static str| {
            let nothing: HashMap<String, Value<'_>> = HashMap::new();
            let engine = (kind, nothing, "libpinyin", "Intelligent Pinyin", 99u32);
            Value::new(engine)
        };
        let desc = engine("IBusEngineDesc");
        assert_eq!(engine_name(&desc), Some("libpinyin"));
        let wrapped = Value::Value(Box::new(engine("IBusEngineDesc")));
        assert_eq!(engine_name(&wrapped), Some("libpinyin"));
        assert_eq!(engine_name(&engine("IBusText")), None);
        assert_eq!(engine_name(&Value::from("libpinyin")), None);
    }
}
