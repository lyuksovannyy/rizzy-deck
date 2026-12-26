//! KDE Plasma. KWin has the layouts of a Wayland session on D-Bus, but only while there are at least
//! two.
//!
//! KWin can keep a layout for each window, application or virtual desktop. It answers for the one that
//! has the focus.

use super::super::{LayoutBackend, LayoutEvent, LayoutEvents};
use super::{mismatch, not_switched, wayland_layouts};
use crate::error::{InputError, Result};
use deck_layout::Layout;
use std::time::Duration;
use zbus::blocking::{Connection, MessageIterator, connection, fdo::DBusProxy};
use zbus::zvariant::{DynamicType, Type};
use zbus::{MatchRule, message};

const SERVICE: &str = "KWin";
const NAME: &str = "org.kde.keyboard";
const PATH: &str = "/Layouts";
const INTERFACE: &str = "org.kde.KeyboardLayouts";

pub(super) struct Kde {
    connection: Connection,
}

fn error(error: zbus::Error) -> InputError {
    InputError::service(SERVICE, error)
}

fn connect() -> Result<Connection> {
    connection::Builder::session()
        .and_then(|builder| builder.method_timeout(Duration::from_secs(2)).build())
        .map_err(error)
}

impl Kde {
    pub fn open() -> Result<Self> {
        Ok(Self {
            connection: connect()?,
        })
    }

    /// `None` if there is no such service, so that there is one layout at most.
    fn call<T: serde::de::DeserializeOwned + Type>(
        &self,
        method: &str,
        body: &(impl serde::Serialize + DynamicType),
    ) -> Result<Option<T>> {
        let interface = Some(INTERFACE);
        let reply = self
            .connection
            .call_method(Some(NAME), PATH, interface, method, body);
        match reply {
            Ok(reply) => reply.body().deserialize().map(Some).map_err(error),
            Err(problem) if is_missing(&problem) => Ok(None),
            Err(problem) => Err(error(problem)),
        }
    }

    /// How many layouts KWin has.
    fn count(&self) -> Result<usize> {
        // Each has a code, a label that the user can choose, and a translated name.
        let list: Option<Vec<(String, String, String)>> = self.call("getLayoutsList", &())?;
        Ok(list.map_or(1, |list| list.len()))
    }

    fn index(&self) -> Result<usize> {
        let index: Option<u32> = self.call("getLayout", &())?;
        Ok(index.unwrap_or(0) as usize)
    }
}

fn is_missing(error: &zbus::Error) -> bool {
    let zbus::Error::MethodError(name, ..) = error else {
        return false;
    };
    let ends = [
        ".ServiceUnknown",
        ".NameHasNoOwner",
        ".UnknownObject",
        ".UnknownInterface",
        ".UnknownMethod",
    ];
    ends.iter().any(|end| name.as_str().ends_with(end))
}

impl LayoutBackend for Kde {
    fn name(&self) -> &'static str {
        "kwin"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        let layouts = wayland_layouts()?;
        match self.count()? {
            count if count == layouts.len() => Ok(layouts),
            count => Err(mismatch(SERVICE, count, layouts.len())),
        }
    }

    fn active(&self) -> Result<Option<usize>> {
        self.index().map(Some)
    }

    fn activate(&self, index: usize) -> Result<()> {
        let number = u32::try_from(index).map_err(|_| not_switched(SERVICE))?;
        // It answers after windows were told. The answer of old versions is always true.
        let done: Option<bool> = self.call("setLayout", &(number,))?;
        if done != Some(false) && self.index()? == index {
            Ok(())
        } else {
            Err(not_switched(SERVICE))
        }
    }

    fn watch(&self) -> Result<LayoutEvents> {
        // A connection of its own, whose end also ends the thread.
        let connection = connect()?;
        let bus = DBusProxy::new(&connection).map_err(error)?;
        let changes = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .path(PATH)
            .and_then(|rule| rule.interface(INTERFACE))
            .map_err(error)?
            .build();
        // The service comes with the second layout and goes with it.
        let service = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .interface("org.freedesktop.DBus")
            .and_then(|rule| rule.member("NameOwnerChanged"))
            .and_then(|rule| rule.arg(0, NAME))
            .map_err(error)?
            .build();
        for rule in [changes, service] {
            bus.add_match_rule(rule)
                .map_err(|problem| error(problem.into()))?;
        }
        let messages = MessageIterator::from(&connection);
        let (sender, receiver) = flume::unbounded();
        std::thread::Builder::new()
            .name("deck-kwin-layout".into())
            .spawn(move || {
                for message in messages {
                    // The end of the connection comes as an error.
                    let Ok(message) = message else { break };
                    if let Some(event) = event(&message)
                        && sender.send(event).is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|error| InputError::os("starting the layout watcher", error))?;
        Ok(LayoutEvents::new(receiver, move || {
            let _ = connection.close();
        }))
    }
}

fn event(message: &zbus::Message) -> Option<LayoutEvent> {
    if message.message_type() != message::Type::Signal {
        return None;
    }
    let header = message.header();
    match header.member()?.as_str() {
        "layoutChanged" => {
            let index: u32 = message.body().deserialize().ok()?;
            Some(LayoutEvent::Active(index as usize))
        }
        "layoutListChanged" => Some(LayoutEvent::ListChanged),
        "NameOwnerChanged" => {
            // Every connection also gets the news about its own name.
            let (name, ..): (String, String, String) = message.body().deserialize().ok()?;
            (name == NAME).then_some(LayoutEvent::ListChanged)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(member: &str, body: &(impl serde::Serialize + DynamicType)) -> zbus::Message {
        zbus::Message::signal(PATH, INTERFACE, member)
            .unwrap()
            .build(body)
            .unwrap()
    }

    #[test]
    fn signals_become_events() {
        let changed = signal("layoutChanged", &(2u32,));
        assert_eq!(event(&changed), Some(LayoutEvent::Active(2)));
        let list = signal("layoutListChanged", &());
        assert_eq!(event(&list), Some(LayoutEvent::ListChanged));
        let owner = |name: &str| signal("NameOwnerChanged", &(name, "", ":1.2"));
        assert_eq!(event(&owner(NAME)), Some(LayoutEvent::ListChanged));
        assert_eq!(event(&owner("org.kde.other")), None);
        assert_eq!(event(&signal("layoutChanged", &("two",))), None);
        assert_eq!(event(&signal("somethingElse", &())), None);
    }
}
