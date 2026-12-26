//! Takes our shortcuts away from KDE for the moment in which the deck presses their keys.
//!
//! KWin compares every key with the shortcuts, whatever device it is from, and keeps those that match
//! from the program in front. The portal has no way to pause a shortcut. The service behind it does:
//! `setInactive` switches one off in memory, tells nobody and writes nothing, and `setShortcutKeys`
//! with the keys it already has switches it on again. KDE's own programs do the same when they end
//! and start.
//!
//! Which shortcut has which keys is asked for as well. The desktop words keys in the user's language:
//! F13 is "Tools" on most layouts. But the service also tells its default, the keys that were asked
//! for first. If those are the ones in force, no word has to be understood.
//!
//! What this rests on was read in the source of kglobalacceld and KWin 6.8. It was run against a
//! stand-in for the service only.

use crate::router::Binding;
use deck_core::injected::{KeyEffect, Keys, Lift, Lifted};
use deck_core::keys::{Key, Modifiers};
use deck_core::shortcut::Shortcut;
use parking_lot::Mutex;
use serde::{Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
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
/// The same while nothing waits. KWin may be busy, as it is after the login.
const LONG_PATIENCE: Duration = Duration::from_secs(2);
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
    /// Counts the sessions that ended.
    session: u64,
}

/// What windows ask for. Never locked while the service is asked, so that they do not wait for it.
#[derive(Default)]
struct Seen {
    /// Whether the service is there.
    is_kde: bool,
    /// The shortcuts that can be lifted.
    tokens: BTreeSet<u64>,
}

/// The shortcuts of the session that is open, and the service that can lift them.
pub(super) struct Kde {
    /// The bus, if not the user's.
    address: Option<String>,
    /// Held while a key waits for the service, so that a shortcut never comes back after its session.
    table: Mutex<Table>,
    seen: Mutex<Seen>,
    /// Has everything bound again, which also switches the shortcuts on.
    rebind: Box<dyn Fn() + Send + Sync>,
}

/// A binding whose keys are asked for.
pub(super) struct Asked<'a> {
    pub binding: &'a Binding,
    /// The desktop's wording of its keys.
    pub text: &'a str,
    /// Whether the service was first asked for the keys that the app wants now. It never forgets the
    /// first ones, which are its default.
    pub is_default_ours: bool,
}

/// What the service answered.
#[derive(Default)]
pub(super) struct Answers {
    /// The keys by token. Whatever is missing, the service does not know or did not tell.
    pub keys: BTreeMap<u64, Keys>,
    /// It is there, but did not tell everything.
    pub ask_again: bool,
}

impl Kde {
    pub fn new(address: Option<String>, rebind: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            address,
            table: Mutex::default(),
            seen: Mutex::default(),
            rebind: Box::new(rebind),
        }
    }

    /// What becomes of a key of this shortcut, or of one that is not registered yet. `None` where
    /// this is not KDE. Waits for nobody.
    pub fn effect(&self, token: Option<u64>) -> Option<KeyEffect> {
        let seen = self.seen.lock();
        seen.is_kde.then(|| KeyEffect {
            reaches_app: token.is_none_or(|token| seen.tokens.contains(&token)),
            ends_hold: true,
        })
    }

    /// Asks for the keys of all bindings that there are. What was known before about those that get no
    /// answer stays.
    pub fn fill(
        &self,
        app_id: &str,
        bindings: &[Asked<'_>],
        parse: impl Fn(&str) -> Option<Shortcut>,
    ) -> Answers {
        let mut answers = Answers::default();
        let mut entries = Vec::new();
        let connection = open(self.address.as_deref(), LONG_PATIENCE);
        let is_here = connection
            .as_ref()
            .map_err(Clone::clone)
            .and_then(is_running);
        let mut result = is_here.clone().map(drop);
        if let (Ok(true), Ok(connection)) = (&is_here, &connection) {
            for asked in bindings {
                match ask(connection, app_id, asked, &parse) {
                    Ok(None) => {}
                    Ok(Some((entry, keys))) => {
                        answers.keys.insert(entry.token, keys);
                        entries.push(entry);
                    }
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
        }
        if let Ok(connection) = connection {
            let _ = connection.close();
        }
        if let Err(error) = result {
            log::warn!("KDE did not tell the keys of all shortcuts: {error}");
            answers.ask_again = true;
        }
        let mut table = self.table.lock();
        if answers.ask_again {
            // They can be lifted all the same.
            for old in std::mem::take(&mut table.entries) {
                let is_bound = (bindings.iter()).any(|it| it.binding.token == old.token);
                if is_bound && !entries.iter().any(|new| new.token == old.token) {
                    entries.push(old);
                }
            }
        } else if let Ok(true) = is_here
            // Now, and not when the first key waits for it.
            && let Err(error) = table.connect(self.address.as_deref())
        {
            log::debug!("no connection for lifting shortcuts yet: {error}");
        }
        let mut seen = self.seen.lock();
        if let Ok(is_here) = is_here {
            seen.is_kde = is_here;
        }
        seen.tokens = entries.iter().map(|entry| entry.token).collect();
        table.entries = entries;
        answers
    }

    /// Forgets the shortcuts, whose session is about to end. What is lifted stays away: nobody would
    /// hear of it any more.
    pub fn clear(&self) {
        let mut table = self.table.lock();
        table.entries.clear();
        table.session += 1;
        self.seen.lock().tokens.clear();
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
        let connection = match self.connection.take() {
            Some(connection) => connection,
            None => open(address, PATIENCE)?,
        };
        let is_running = is_running(&connection)?;
        self.connection = Some(connection);
        is_running.then_some(()).ok_or_else(gone)
    }

    fn call<R: DeserializeOwned + Type>(
        &self,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> zbus::Result<R> {
        call(self.connection.as_ref().ok_or_else(gone)?, method, body)
    }
}

fn open(address: Option<&str>, patience: Duration) -> zbus::Result<Connection> {
    let builder = match address {
        Some(address) => Builder::address(address)?,
        None => Builder::session()?,
    };
    builder.method_timeout(patience).build()
}

fn is_running(connection: &Connection) -> zbus::Result<bool> {
    let path = "/org/freedesktop/DBus";
    let owner = connection.call_method(Some(DBUS), path, Some(DBUS), "NameHasOwner", &SERVICE)?;
    owner.body().deserialize()
}

fn call<R: DeserializeOwned + Type>(
    connection: &Connection,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<R> {
    let reply = connection.call_method(Some(SERVICE), PATH, Some(INTERFACE), method, body)?;
    reply.body().deserialize()
}

/// Asks for the keys of one binding. `None` if the service has none for it: then it cannot be lifted.
fn ask(
    connection: &Connection,
    app_id: &str,
    asked: &Asked<'_>,
    parse: impl Fn(&str) -> Option<Shortcut>,
) -> zbus::Result<Option<(Entry, Keys)>> {
    let Asked {
        binding,
        text,
        is_default_ours,
    } = asked;
    let id = [app_id, &binding.id, "", ""].map(str::to_owned);
    let raw: RawKeys = call(connection, "shortcutKeys", &(id.to_vec(),))?;
    if is_empty(&raw) {
        return Ok(None);
    }
    let mut keys = read(text, raw.len(), parse);
    if keys == Keys::Unknown && *is_default_ours {
        let default: RawKeys = call(connection, "defaultShortcutKeys", &(id.to_vec(),))?;
        if is_same(&raw, &default) {
            keys = Keys::Known(vec![binding.shortcut]);
        }
    }
    let token = binding.token;
    Ok(Some((Entry { token, id, raw }, keys)))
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
    let one = |text: &str| match modifier_alone(text) {
        Some(keys) => Some(keys.map(|key| Shortcut::new(Modifiers::NONE, key)).to_vec()),
        None => parse(text).map(|shortcut| vec![shortcut]),
    };
    let keys: Option<Vec<Vec<Shortcut>>> = text.split(", ").map(one).collect();
    match keys {
        Some(keys) if keys.len() == count => Keys::Known(keys.concat()),
        _ => Keys::Unknown,
    }
}

/// The two keys of a modifier that is a shortcut by itself. The app cannot ask for one, but the user
/// can assign it in KDE's settings.
fn modifier_alone(text: &str) -> Option<[Key; 2]> {
    let name = text.trim();
    // With the plus that would come before another key, or without.
    match name.strip_suffix('+').unwrap_or(name) {
        "Meta" => Some([Key::MetaLeft, Key::MetaRight]),
        "Ctrl" => Some([Key::ControlLeft, Key::ControlRight]),
        "Alt" => Some([Key::AltLeft, Key::AltRight]),
        "Shift" => Some([Key::ShiftLeft, Key::ShiftRight]),
        _ => None,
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
        let meta = keys(&["MetaLeft", "MetaRight"]);
        assert!(read("Meta", 1) == meta && read("Meta+", 1) == meta);
        assert_eq!(
            read("Ctrl++, Alt", 2),
            keys(&["Ctrl++", "AltLeft", "AltRight"])
        );
    }

    #[test]
    fn keys_are_the_same_in_any_order() {
        let key = |code| (vec![code, 0, 0, 0],);
        assert!(is_same(&vec![key(1), key(2)], &vec![key(2), key(1)]));
        assert!(!is_same(&vec![key(1)], &vec![key(1), key(2)]));
        assert!(is_empty(&vec![key(0)]) && is_empty(&Vec::new()) && !is_empty(&vec![key(3)]));
    }
}
