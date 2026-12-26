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
//! for first, and tells keys as the numbers of Qt. With the number of the shortcut's own keys, every
//! further combination of the same key is read from its bits, and no word has to be understood.
//!
//! # More modifiers
//!
//! One entry can have several keys, and the portal reports by entry. So the further combinations of a
//! shortcut ([`Binding::also`]) are added to its own entry with `setForeignShortcutKeys`, which also
//! tells the portal ([`Kde::settle`]). The user is asked nothing and sees one entry with all its keys.
//!
//! What the user takes away in KDE's settings must stay away. The entry's default keys remember that:
//! they are always the keys that the deck has given it, so whatever is missing was taken away there. A
//! combination that another program has is not in them, and is tried again with the next bind.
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
/// `KGlobalAccelD::IsDefault`: these are the default keys. Those in use stay as they are.
const IS_DEFAULT: u32 = 8;

/// Some key combinations as the service has them. Each is up to four numbers of Qt.
type RawKeys = Vec<(Vec<i32>,)>;

/// The bits of the modifiers in a number of Qt. The rest of it says which key.
const BITS: [(Modifiers, i32); 4] = [
    (Modifiers::SHIFT, 0x0200_0000),
    (Modifiers::CTRL, 0x0400_0000),
    (Modifiers::ALT, 0x0800_0000),
    (Modifiers::META, 0x1000_0000),
];
const ALL_BITS: i32 = 0x1e00_0000;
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

/// The keys of a binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    pub keys: Keys,
    /// Which of the further keys it does not have, and why.
    pub missing: Vec<(Shortcut, String)>,
}

/// What [`Kde::settle`] did.
#[derive(Default)]
pub(super) struct Settled {
    /// The bindings whose further keys are not dealt with, because the service did not answer.
    pub failed: BTreeSet<u64>,
    /// Those whose default is now what the app wants.
    pub is_default_ours: BTreeSet<u64>,
}

/// What the service answered.
#[derive(Default)]
pub(super) struct Answers {
    /// The keys by token. Whatever is missing, the service does not know or did not tell.
    pub keys: BTreeMap<u64, Found>,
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

    /// Gives each binding its further keys, and takes away those that it is no longer to have. For
    /// entries that the service has. Never as an answer to a change that the service reports, which may
    /// be of this.
    pub fn settle(
        &self,
        app_id: &str,
        bindings: &[Asked<'_>],
        parse: impl Fn(&str) -> Option<Shortcut>,
    ) -> Settled {
        let mut settled = Settled::default();
        let result = self.try_to_settle(app_id, bindings, parse, &mut settled);
        if let Err(error) = result {
            log::warn!("KDE did not take the shortcuts with more modifiers: {error}");
            let has_more = bindings.iter().filter(|it| !it.binding.also.is_empty());
            settled.failed = has_more.map(|it| it.binding.token).collect();
        }
        settled
    }

    fn try_to_settle(
        &self,
        app_id: &str,
        bindings: &[Asked<'_>],
        parse: impl Fn(&str) -> Option<Shortcut>,
        settled: &mut Settled,
    ) -> zbus::Result<()> {
        if bindings.is_empty() {
            return Ok(());
        }
        let connection = open(self.address.as_deref(), LONG_PATIENCE)?;
        if !is_running(&connection)? {
            return Ok(());
        }
        let set = |id: &ActionId, keys: &RawKeys| {
            let body = (id.to_vec(), keys);
            call::<()>(&connection, "setForeignShortcutKeys", &body)
        };
        // First everything that goes, as another shortcut may be waiting for it.
        let mut plans = Vec::new();
        for asked in bindings {
            let id = action_id(app_id, asked.binding);
            let raw: RawKeys = call(&connection, "shortcutKeys", &(id.to_vec(),))?;
            let default: RawKeys = call(&connection, "defaultShortcutKeys", &(id.to_vec(),))?;
            let Some(base) = base_of(asked, &raw, &default, &parse) else {
                continue;
            };
            let extras = extras_of(asked.binding, base);
            let mut plan = Plan::new(base, extras, raw, default);
            if plan.take_away() {
                set(&id, &plan.raw)?;
            }
            plans.push((asked.binding.token, id, plan));
        }
        for (token, id, mut plan) in plans {
            let mut free = Vec::new();
            for number in plan.additions() {
                let body = (key_of(number), app_id);
                if call(&connection, "globalShortcutAvailable", &body)? {
                    free.push(number);
                }
            }
            if !free.is_empty() {
                plan.raw.extend(free.into_iter().map(key_of));
                set(&id, &plan.raw)?;
                // Something else may have been faster.
                plan.raw = call(&connection, "shortcutKeys", &(id.to_vec(),))?;
            }
            // Only now: if this is the end, the next start finds keys that the default does not have, and
            // puts that right.
            let default = plan.new_default();
            if !is_same(&default, &plan.default) {
                let body = (id.to_vec(), &default, IS_DEFAULT);
                call::<RawKeys>(&connection, "setShortcutKeys", &body)?;
                if has(&default, plan.base) {
                    settled.is_default_ours.insert(token);
                }
            }
        }
        let _ = connection.close();
        Ok(())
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
                    Ok(Some((entry, found))) => {
                        answers.keys.insert(entry.token, found);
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
) -> zbus::Result<Option<(Entry, Found)>> {
    let binding = asked.binding;
    let id = action_id(app_id, binding);
    let raw: RawKeys = call(connection, "shortcutKeys", &(id.to_vec(),))?;
    if is_empty(&raw) {
        return Ok(None);
    }
    let default: RawKeys = call(connection, "defaultShortcutKeys", &(id.to_vec(),))?;
    let base = base_of(asked, &raw, &default, &parse);
    let found = match base {
        Some(base) => Found {
            keys: read_numbers(&raw, base, binding.shortcut, asked.text, &parse),
            missing: missing(&raw, &default, base, binding),
        },
        None => Found {
            keys: read(asked.text, raw.len(), &parse),
            missing: Vec::new(),
        },
    };
    let token = binding.token;
    Ok(Some((Entry { token, id, raw }, found)))
}

fn action_id(app_id: &str, binding: &Binding) -> ActionId {
    [app_id, &binding.id, "", ""].map(str::to_owned)
}

/// The number of a combination of one press. Not of an empty one, nor of several presses in a row.
fn number_of((key,): &(Vec<i32>,)) -> Option<i32> {
    let (first, rest) = key.split_first()?;
    (*first != 0 && rest.iter().all(|code| *code == 0)).then_some(*first)
}

fn key_of(number: i32) -> (Vec<i32>,) {
    (vec![number, 0, 0, 0],)
}

fn numbers(keys: &RawKeys) -> impl Iterator<Item = i32> + '_ {
    keys.iter().filter_map(number_of)
}

fn has(keys: &RawKeys, number: i32) -> bool {
    numbers(keys).any(|it| it == number)
}

fn modifiers_of(number: i32) -> Modifiers {
    let held = BITS.iter().filter(|(_, bit)| number & bit != 0);
    held.fold(Modifiers::NONE, |all, (one, _)| all | *one)
}

/// The same key with other modifiers.
fn with_modifiers(number: i32, modifiers: Modifiers) -> i32 {
    let held = BITS.iter().filter(|(one, _)| modifiers.contains(*one));
    held.fold(number & !ALL_BITS, |all, (_, bit)| all | bit)
}

fn is_same_key(a: i32, b: i32) -> bool {
    a & !ALL_BITS == b & !ALL_BITS
}

fn extras_of(binding: &Binding, base: i32) -> Vec<i32> {
    let also = binding.also.iter();
    also.map(|keys| with_modifiers(base, keys.modifiers))
        .collect()
}

/// The number of the binding's own keys: from the default, if that is what the app asked for, or from
/// the keys in use, if their wording can be read.
fn base_of(
    asked: &Asked<'_>,
    raw: &RawKeys,
    default: &RawKeys,
    parse: impl Fn(&str) -> Option<Shortcut>,
) -> Option<i32> {
    let own = asked.binding.shortcut;
    let fits = |number: &i32| modifiers_of(*number) == own.modifiers;
    if asked.is_default_ours
        && let Some(number) = numbers(default).find(fits)
    {
        return Some(number);
    }
    let Keys::Known(known) = read(asked.text, raw.len(), parse) else {
        return None;
    };
    let mut found = numbers(raw).filter(fits);
    found
        .next()
        .filter(|_| known.contains(&own) && found.next().is_none())
}

/// Reads the keys in use. Every combination of the binding's own key is known by its number. For the
/// others there is only the desktop's wording.
fn read_numbers(
    raw: &RawKeys,
    base: i32,
    own: Shortcut,
    text: &str,
    parse: impl Fn(&str) -> Option<Shortcut>,
) -> Keys {
    let of_key = numbers(raw).filter(|number| is_same_key(*number, base));
    let mut keys: Vec<Shortcut> = of_key
        .map(|number| Shortcut::new(modifiers_of(number), own.trigger))
        .collect();
    // The way it is asked for comes first.
    keys.sort_by_key(|keys| *keys != own);
    let is_used = |(key,): &&(Vec<i32>,)| key.iter().any(|code| *code != 0);
    let others = raw.iter().filter(is_used).count() - keys.len();
    if others == 0 {
        return Keys::Known(keys);
    }
    let words = text.split(", ").filter_map(|text| read_one(text, &parse));
    let words: Vec<Vec<Shortcut>> = words
        .filter(|words| !words.iter().any(|it| keys.contains(it)))
        .collect();
    if words.len() != others {
        return Keys::Unknown;
    }
    keys.extend(words.concat());
    Keys::Known(keys)
}

/// Which of its further keys a binding does not have. Only while it has its own: otherwise the user has
/// chosen others for it, and none were added.
fn missing(
    raw: &RawKeys,
    default: &RawKeys,
    base: i32,
    binding: &Binding,
) -> Vec<(Shortcut, String)> {
    if !has(raw, base) {
        return Vec::new();
    }
    let extras = binding.also.iter().zip(extras_of(binding, base));
    extras
        .filter(|(_, number)| !has(raw, *number))
        .map(|(keys, number)| {
            let why = match has(default, number) {
                true => "removed in the desktop's settings",
                false => "another program has it",
            };
            (*keys, why.to_owned())
        })
        .collect()
}

/// What is to become of the keys of one entry. The numbers of three lists decide it: what is wanted, what
/// the deck has given it (the default), and what it has.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Plan {
    /// The shortcut's own keys.
    base: i32,
    /// The further ones that are wanted.
    extras: Vec<i32>,
    raw: RawKeys,
    default: RawKeys,
}

impl Plan {
    fn new(base: i32, extras: Vec<i32>, mut raw: RawKeys, mut default: RawKeys) -> Self {
        // The service has an empty one in the place of a key that it did not take.
        for keys in [&mut raw, &mut default] {
            keys.retain(|(key,)| key.iter().any(|code| *code != 0));
        }
        Self {
            base,
            extras,
            raw,
            default,
        }
    }

    /// Whether the deck has added this one earlier, and it is no longer wanted.
    fn is_over(&self, key: &(Vec<i32>,)) -> bool {
        number_of(key).is_some_and(|number| {
            number != self.base
                && is_same_key(number, self.base)
                && has(&self.default, number)
                && !self.extras.contains(&number)
        })
    }

    /// Takes away what is no longer wanted. Whether there was something.
    fn take_away(&mut self) -> bool {
        let before = self.raw.len();
        let left: RawKeys = (self.raw.iter())
            .filter(|key| !self.is_over(key))
            .cloned()
            .collect();
        self.raw = left;
        self.raw.len() != before
    }

    /// What is to be added if it is free: not what the user has taken away. Nothing if the user has
    /// chosen other keys altogether.
    fn additions(&self) -> Vec<i32> {
        if !has(&self.raw, self.base) {
            return Vec::new();
        }
        let is_new = |number: &i32| !has(&self.raw, *number) && !has(&self.default, *number);
        self.extras.iter().copied().filter(is_new).collect()
    }

    /// The default, once `raw` is what the entry has.
    fn new_default(&self) -> RawKeys {
        if !has(&self.raw, self.base) {
            let default = self.default.iter();
            return default.filter(|key| !self.is_over(key)).cloned().collect();
        }
        if self.extras.is_empty() && !self.default.iter().any(|key| self.is_over(key)) {
            // The option was never on.
            return self.default.clone();
        }
        let is_given = |number: &i32| has(&self.raw, *number) || has(&self.default, *number);
        let given = self.extras.iter().copied().filter(is_given);
        std::iter::once(self.base)
            .chain(given)
            .map(key_of)
            .collect()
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
    let one = |text: &str| read_one(text, &parse);
    let keys: Option<Vec<Vec<Shortcut>>> = text.split(", ").map(one).collect();
    match keys {
        Some(keys) if keys.len() == count => Keys::Known(keys.concat()),
        _ => Keys::Unknown,
    }
}

/// One combination: two for a modifier alone.
fn read_one(text: &str, parse: impl Fn(&str) -> Option<Shortcut>) -> Option<Vec<Shortcut>> {
    match modifier_alone(text) {
        Some(keys) => Some(keys.map(|key| Shortcut::new(Modifiers::NONE, key)).to_vec()),
        None => parse(text).map(|shortcut| vec![shortcut]),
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

    const CTRL: i32 = 0x0400_0000;
    const SHIFT: i32 = 0x0200_0000;
    const F13: i32 = 0x0100_003c;
    const OTHER: i32 = 0x0100_0050;

    fn list(numbers: &[i32]) -> RawKeys {
        numbers.iter().copied().map(key_of).collect()
    }

    /// The keys and the default after a bind, with the combinations that something else has.
    fn settle(extras: &[i32], raw: &[i32], default: &[i32], taken: &[i32]) -> (RawKeys, RawKeys) {
        let mut plan = Plan::new(F13, extras.to_vec(), list(raw), list(default));
        plan.take_away();
        let free = plan.additions().into_iter();
        let free: Vec<_> = free.filter(|it| !taken.contains(it)).collect();
        plan.raw.extend(free.into_iter().map(key_of));
        let default = plan.new_default();
        (plan.raw, default)
    }

    #[test]
    fn the_further_keys_are_added_and_taken_away() {
        const ALL: [i32; 3] = [F13, F13 | CTRL, F13 | SHIFT];
        let extras = [F13 | CTRL, F13 | SHIFT];
        let all = (list(&ALL), list(&ALL));
        assert_eq!(settle(&extras, &[F13], &[F13], &[]), all, "first time");
        assert_eq!(settle(&extras, &ALL, &ALL, &[]), all, "no change");
        let plain = (list(&[F13]), list(&[F13]));
        assert_eq!(settle(&[], &ALL, &ALL, &[]), plain, "off");
        assert_eq!(settle(&[], &[F13], &[F13], &[]), plain, "never on");
        // Now another shortcut has one of them.
        let less = list(&[F13, F13 | SHIFT]);
        assert_eq!(
            settle(&[F13 | SHIFT], &ALL, &ALL, &[]),
            (less.clone(), less.clone())
        );
        // Ended after the keys and before the default.
        assert_eq!(settle(&extras, &ALL, &[F13], &[]), all);
        // Taken, and then free again.
        let taken = [F13 | CTRL];
        assert_eq!(
            settle(&extras, &[F13], &[F13], &taken),
            (less.clone(), less)
        );
        let (raw, default) = settle(&extras, &[F13, F13 | SHIFT], &[F13, F13 | SHIFT], &[]);
        assert!(is_same(&raw, &all.0) && is_same(&default, &all.1));
    }

    #[test]
    fn what_the_user_did_in_the_settings_stays() {
        const ALL: [i32; 3] = [F13, F13 | CTRL, F13 | SHIFT];
        let extras = [F13 | CTRL, F13 | SHIFT];
        // Removed there: it is remembered, until the option is switched off and on.
        let removed = [F13, F13 | SHIFT];
        let after = settle(&extras, &removed, &ALL, &[]);
        assert_eq!(after, (list(&removed), list(&ALL)));
        let off = settle(&[], &removed, &ALL, &[]);
        assert_eq!(off, (list(&[F13]), list(&[F13])));
        // Added there by hand before the option was on.
        let own = [F13, OTHER, F13 | CTRL];
        let (raw, default) = settle(&extras, &own, &[F13], &[]);
        assert!(is_same(&raw, &list(&[F13, OTHER, F13 | CTRL, F13 | SHIFT])));
        assert!(is_same(&default, &list(&ALL)));
        let (raw, _) = settle(&[], &own, &[F13], &[]);
        assert_eq!(raw, list(&own), "nothing of it is ours");
        // Other keys altogether: none are added, and those that the user left stay.
        let other = (list(&[OTHER]), list(&[F13]));
        assert_eq!(settle(&extras, &[OTHER], &[F13], &[]), other);
        let left = settle(&extras, &[F13 | CTRL], &ALL, &[]);
        assert_eq!(left, (list(&[F13 | CTRL]), list(&ALL)));
        let left = settle(&[], &[F13 | CTRL, OTHER], &ALL, &[]);
        assert_eq!(left, (list(&[OTHER]), list(&[F13])));
    }

    #[test]
    fn combinations_of_the_own_key_are_read_from_their_numbers() {
        let own: Shortcut = "F13".parse().unwrap();
        let read = |raw: &[i32], text: &str| {
            read_numbers(&list(raw), F13, own, text, |text| text.parse().ok())
        };
        let keys = |list: &[&str]| Keys::Known(list.iter().map(|it| it.parse().unwrap()).collect());
        let words = "Werkzeuge, Strg+Werkzeuge";
        assert_eq!(read(&[F13 | CTRL, F13], words), keys(&["F13", "Ctrl+F13"]));
        assert_eq!(
            read(&[F13, OTHER], "Werkzeuge, Meta+K"),
            keys(&["F13", "Meta+K"])
        );
        assert_eq!(read(&[F13, OTHER], "Werkzeuge, Andere"), Keys::Unknown);
        assert_eq!(with_modifiers(F13 | CTRL, Modifiers::SHIFT), F13 | SHIFT);
        assert_eq!(modifiers_of(F13 | CTRL | SHIFT).iter().count(), 2);
    }
}
