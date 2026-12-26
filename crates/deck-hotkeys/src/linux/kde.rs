//! Takes our shortcuts away from KDE for the moment in which the deck presses their keys.
//!
//! KWin compares every key with the shortcuts, whatever device it is from, and keeps those that match
//! from the program in front. The portal has no way to pause a shortcut. The service behind it does:
//! `setInactive` switches one off in memory, tells nobody and writes nothing, and `setShortcutKeys`
//! with the keys it already has switches it on again. KDE's own programs do the same when they end
//! and start.
//!
//! Which shortcut has which keys is asked for as well. The desktop words keys in the user's language:
//! F13 is "Tools" on most layouts. But the service also tells the keys that were asked for, and if
//! those are the ones in force, no word has to be understood.
//!
//! What this rests on was read in the source of kglobalacceld and KWin 6.8. It was run against a
//! stand-in for the service only.

use crate::router::Binding;
use deck_core::injected::{InForce, Keys, Lift, Lifted};
use deck_core::keys::Key;
use deck_core::shortcut::Shortcut;
use parking_lot::Mutex;
use serde::{Serialize, de::DeserializeOwned};
use std::sync::Arc;
use std::time::Duration;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{DynamicType, Type};

const SERVICE: &str = "org.kde.kglobalaccel";
const PATH: &str = "/kglobalaccel";
const INTERFACE: &str = "org.kde.KGlobalAccel";
const DBUS: &str = "org.freedesktop.DBus";

/// How long the service may take for an answer, while a key waits for it.
const PATIENCE: Duration = Duration::from_millis(250);
/// `KGlobalAccelD::SetPresent`: the shortcut works from now on. Without `NoAutoloading` the service
/// keeps the keys it has, so nothing that the user has chosen can change.
const SET_PRESENT: u32 = 2;

/// Some key combinations as the service has them. Each is up to four numbers of Qt.
type RawKeys = Vec<(Vec<i32>,)>;
/// The names of a component and of an action, as the service knows them, and as people do.
type ActionId = [String; 4];

/// A shortcut that can be lifted.
#[derive(Clone)]
struct Entry {
    token: u64,
    id: ActionId,
    raw: RawKeys,
}

#[derive(Default)]
struct Table {
    /// Its own, so that a lift does not wait for the portal.
    connection: Option<Connection>,
    entries: Vec<Entry>,
    /// Whether the service is there.
    is_kde: bool,
    /// Counts the sessions that ended.
    session: u64,
}

/// The shortcuts of the session that is open, and the service that can lift them.
pub(super) struct Kde {
    /// The bus, if not the user's.
    address: Option<String>,
    /// Held while the service is asked, so that a shortcut never comes back after its session.
    table: Mutex<Table>,
    /// Has everything bound again, which also switches the shortcuts on.
    rebind: Box<dyn Fn() + Send + Sync>,
}

impl Kde {
    pub fn new(address: Option<String>, rebind: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            address,
            table: Mutex::default(),
            rebind: Box::new(rebind),
        }
    }

    /// Whether shortcuts can be lifted here.
    pub fn is_here(&self) -> bool {
        self.table.lock().is_kde
    }

    /// Asks for the keys of these bindings, each with the desktop's wording of them. Says what is in
    /// force, or `None` where this is not KDE.
    pub fn fill(
        &self,
        app_id: &str,
        bindings: &[(&Binding, &str)],
        parse: impl Fn(&str) -> Option<Shortcut>,
    ) -> Option<Vec<InForce>> {
        let mut table = self.table.lock();
        let found = table.connect(self.address.as_deref()).and_then(|()| {
            let (mut entries, mut in_force) = (Vec::new(), Vec::new());
            for (binding, text) in bindings {
                let names = [app_id, &binding.id, "", ""];
                let id = names.map(str::to_owned);
                let raw: RawKeys = table.call("shortcutKeys", &(id.to_vec(),))?;
                let is_known = !is_empty(&raw);
                if !is_known && text.is_empty() {
                    continue;
                }
                let asked: RawKeys = table.call("defaultShortcutKeys", &(id.to_vec(),))?;
                let keys = if is_known && is_same(&raw, &asked) {
                    Keys::Known(vec![binding.shortcut])
                } else {
                    let count = if is_known {
                        raw.len()
                    } else {
                        combinations(text)
                    };
                    read(text, count, &parse)
                };
                if keys == Keys::Unknown {
                    log::info!(
                        "the keys of {:?} are not known, {text:?}: every key of a macro may be its",
                        binding.id
                    );
                }
                let token = binding.token;
                in_force.push(InForce { token, keys });
                // The portal knows it and the service does not: it cannot be lifted.
                if is_known {
                    entries.push(Entry { token, id, raw });
                }
            }
            Ok((entries, in_force))
        });
        match found {
            Ok((entries, in_force)) => {
                table.is_kde = true;
                table.entries = entries;
                Some(in_force)
            }
            Err(error) => {
                log::debug!("shortcuts cannot be lifted: {error}");
                table.connection = None;
                table.entries.clear();
                table.is_kde = false;
                None
            }
        }
    }

    /// Forgets the shortcuts, whose session is about to end. What is lifted stays away: nobody would
    /// hear of it any more.
    pub fn clear(&self) {
        let mut table = self.table.lock();
        table.entries.clear();
        table.session += 1;
    }

    pub fn lift(self: &Arc<Self>, key: Key, tokens: &[u64]) -> Lift {
        let mut table = self.table.lock();
        let of = |token: &u64| table.entries.iter().find(|entry| entry.token == *token);
        let entries: Option<Vec<Entry>> = tokens.iter().map(|token| of(token).cloned()).collect();
        let Some(entries) = entries else {
            return Lift::Kept;
        };
        // From here on they are given back in any case.
        let mut away = Away {
            kde: Arc::clone(self),
            entries: Vec::new(),
            session: table.session,
            is_modifier: key.as_modifier().is_some(),
        };
        let mut result = table.connect(self.address.as_deref());
        for entry in entries {
            if result.is_err() {
                break;
            }
            let id = entry.id.to_vec();
            // An answer that is late can still switch it off, so it comes back after an error, too.
            // The service handles what one connection sends in order.
            away.entries.push(entry);
            result = table.call("setInactive", &(id,));
        }
        // Giving back takes the lock.
        drop(table);
        match result {
            Ok(()) => Lift::Lifted(Box::new(away)),
            Err(error) => {
                log::warn!("KDE did not let go of a shortcut: {error}");
                Lift::Kept
            }
        }
    }

    fn give_back(&self, entries: Vec<Entry>, session: u64) {
        let mut table = self.table.lock();
        if table.session != session {
            return;
        }
        let mut is_back = true;
        for Entry { id, raw, .. } in entries {
            let body = (id.to_vec(), raw, SET_PRESENT);
            let keys = table.call::<RawKeys>("setShortcutKeys", &body);
            match keys {
                Ok(keys) if !is_empty(&keys) => {}
                Ok(_) => {
                    log::warn!("KDE gave the shortcut {:?} no keys back", id[1]);
                    is_back = false;
                }
                Err(error) => {
                    log::warn!("KDE did not take the shortcut {:?} back: {error}", id[1]);
                    is_back = false;
                }
            }
        }
        if !is_back {
            table.connection = None;
            drop(table);
            (self.rebind)();
        }
    }
}

impl Table {
    /// Makes sure that the service answers. It must not be started where it is not running.
    fn connect(&mut self, address: Option<&str>) -> zbus::Result<()> {
        if self.connection.is_none() {
            let builder = match address {
                Some(address) => Builder::address(address)?,
                None => Builder::session()?,
            };
            self.connection = Some(builder.method_timeout(PATIENCE).build()?);
        }
        let Some(connection) = &self.connection else {
            return Err(gone());
        };
        let path = "/org/freedesktop/DBus";
        let owner = connection.call_method(Some(DBUS), path, Some(DBUS), "NameHasOwner", &SERVICE);
        match owner.and_then(|reply| reply.body().deserialize::<bool>()) {
            Ok(true) => Ok(()),
            Ok(false) => Err(gone()),
            Err(error) => {
                self.connection = None;
                Err(error)
            }
        }
    }

    fn call<R: DeserializeOwned + Type>(
        &self,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> zbus::Result<R> {
        let connection = self.connection.as_ref().ok_or_else(gone)?;
        let reply = connection.call_method(Some(SERVICE), PATH, Some(INTERFACE), method, body)?;
        reply.body().deserialize()
    }
}

fn gone() -> zbus::Error {
    zbus::Error::Failure("KDE's shortcut service does not run".to_owned())
}

fn is_empty(keys: &RawKeys) -> bool {
    keys.iter().all(|(key,)| key.iter().all(|code| *code == 0))
}

/// The service keeps them in no order.
fn is_same(a: &RawKeys, b: &RawKeys) -> bool {
    a.len() == b.len() && a.iter().all(|key| b.contains(key))
}

/// How many key combinations the desktop's wording has.
pub(super) fn combinations(text: &str) -> usize {
    text.split(", ").count()
}

/// Reads the desktop's wording of `count` key combinations.
pub(super) fn read(text: &str, count: usize, parse: impl Fn(&str) -> Option<Shortcut>) -> Keys {
    let keys: Option<Vec<Shortcut>> = text.split(", ").map(parse).collect();
    match keys {
        Some(keys) if keys.len() == count => Keys::Known(keys),
        _ => Keys::Unknown,
    }
}

/// Shortcuts that KDE does not know at the moment.
struct Away {
    kde: Arc<Kde>,
    /// Those that are still away.
    entries: Vec<Entry>,
    /// The session they are of.
    session: u64,
    is_modifier: bool,
}

impl Lifted for Away {
    fn pressed(&mut self) {
        // A key that is down runs nothing any more, and its release goes to the program in front. But a
        // lone modifier runs its shortcut when it is let go.
        if !self.is_modifier {
            let entries = std::mem::take(&mut self.entries);
            self.kde.give_back(entries, self.session);
        }
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        let entries = std::mem::take(&mut self.entries);
        if !entries.is_empty() {
            self.kde.give_back(entries, self.session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_keys_are_read_and_half_of_them_are_not_enough() {
        let read = |text: &str, count| read(text, count, |text| text.parse().ok());
        let keys = |list: &[&str]| Keys::Known(list.iter().map(|it| it.parse().unwrap()).collect());
        assert_eq!(read("Ctrl+F9", 1), keys(&["Ctrl+F9"]));
        assert_eq!(read("F9, Meta+K", 2), keys(&["F9", "Meta+K"]));
        assert_eq!(read("Ctrl+,, F9", 2), keys(&["Ctrl+,", "F9"]));
        assert_eq!(read("F9, Werkzeuge", 2), Keys::Unknown);
        assert_eq!(read("F9", 2), Keys::Unknown);
        assert_eq!(read("", 1), Keys::Unknown);
    }

    #[test]
    fn keys_are_the_same_in_any_order() {
        let key = |code| (vec![code, 0, 0, 0],);
        assert!(is_same(&vec![key(1), key(2)], &vec![key(2), key(1)]));
        assert!(!is_same(&vec![key(1)], &vec![key(1), key(2)]));
        assert!(is_empty(&vec![key(0)]) && is_empty(&Vec::new()) && !is_empty(&vec![key(3)]));
    }
}
