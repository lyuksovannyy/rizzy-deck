//! The history: entries, newest first, with the pinned ones in a section of their own.
//!
//! This is the model alone. It does not know the clipboard, the disk or the time; the
//! [engine](crate::Engine) brings them together. Entries are shared and never change in place, so a
//! view keeps a copy of the list at the cost of a pointer per entry.
//!
//! Earlier versions had several histories, called tabs. An index that has them is read as one
//! history with everything in it; see [`History::of_tabs`].

use crate::blobs::Blob;
use crate::error::{ClipboardError, Result};
use crate::kind::{Color, Kind};
use crate::sensitive::Masked;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Identifies an entry; never used twice.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct EntryId(pub u64);

/// Texts up to this many bytes are kept in the index; of longer ones it has the start, for the list
/// and the search.
pub const INLINE_TEXT: usize = 16 * 1024;

/// An image of an entry, for showing it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    /// The width of the image in pixels.
    pub width: u32,
    /// Its height.
    pub height: u32,
    /// A small version, as PNG.
    #[serde(with = "blob")]
    pub thumbnail: Arc<Blob>,
}

/// One format of an entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredFormat {
    /// The MIME type.
    pub mime: String,
    /// Its data. Without it, the data is the entry's text.
    #[serde(
        with = "blob::option",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub blob: Option<Arc<Blob>>,
}

/// A text that its application marked as a secret, such as a password. Nothing but
/// [`Engine::text_of`](crate::Engine::text_of) and [`Engine::content_of`](crate::Engine::content_of)
/// hands it out.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(Arc<str>);

impl Secret {
    pub(crate) fn new(text: &str) -> Self {
        Self(text.into())
    }

    pub(crate) fn text(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

/// The size of a secret is told in steps of this many bytes, so that it does not tell the length.
const SECRET_STEP: u64 = 1024;

/// Something that was copied.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Its name in this history.
    pub id: EntryId,
    /// What it is.
    pub kind: Kind,
    /// The plain text, or the paths of the files with one per line. Of a long text the start only;
    /// see [`Entry::is_whole`]. Empty for a [secret](Entry::secret), so that no search, list or
    /// preview has it by accident. To show it, take [`Entry::masked`].
    pub text: String,
    /// How long the whole text is, in bytes.
    pub text_size: u64,
    /// The formats that it is copied with.
    pub formats: Vec<StoredFormat>,
    /// Two entries with the same are the same.
    pub digest: String,
    /// The application it was copied in, if that was known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// What the user wrote about it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// When it was copied last, in seconds since 1970.
    pub copied: u64,
    /// How often it was copied.
    pub copies: u32,
    /// The image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
    /// The color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    /// What its application marked as a secret. Then it has nothing else: no text and no formats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<Secret>,
}

// The text and the note never reach a log.
impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry")
            .field("id", &self.id.0)
            .field("kind", &self.kind)
            .field("size", &self.size())
            .finish_non_exhaustive()
    }
}

impl Entry {
    /// Whether [`Entry::text`] is all of it.
    pub fn is_whole(&self) -> bool {
        self.text.len() as u64 == self.text_size
    }

    /// Whether it can be pasted as plain text.
    pub fn has_text(&self) -> bool {
        self.is_secret() || !self.text.is_empty()
    }

    /// Whether its application marked it as a secret.
    pub fn is_secret(&self) -> bool {
        self.secret.is_some()
    }

    /// Whether the user can edit its text.
    pub fn is_editable(&self) -> bool {
        !self.is_secret() && matches!(self.kind, Kind::Text | Kind::Link | Kind::Color)
    }

    /// The first `most` bytes of its text, with everything [sensitive](crate::sensitive) hidden. A
    /// secret is a row of dots, whatever its length. Lists of files are not looked at.
    pub fn masked(&self, most: usize) -> Masked {
        if self.is_secret() {
            return Masked::secret();
        }
        match self.kind {
            Kind::Files | Kind::Image => Masked::plain(&self.text, most),
            _ => Masked::start(&self.text, most, !self.is_whole()),
        }
    }

    /// Whether it is more than plain text.
    pub fn is_formatted(&self) -> bool {
        self.formats.iter().any(|format| {
            matches!(
                format.mime.as_str(),
                crate::content::HTML | crate::content::RTF
            )
        })
    }

    /// What it takes, in bytes.
    pub fn size(&self) -> u64 {
        self.blobs().map(|blob| blob.size()).sum::<u64>() + self.inline_size()
    }

    /// What it takes in the index.
    fn inline_size(&self) -> u64 {
        let secret = (self.secret.as_ref()).map_or(0, |it| {
            (it.text().len() as u64).next_multiple_of(SECRET_STEP)
        });
        self.text.len() as u64 + secret
    }

    /// Every blob it needs.
    pub(crate) fn blobs(&self) -> impl Iterator<Item = &Arc<Blob>> {
        let formats = self
            .formats
            .iter()
            .filter_map(|format| format.blob.as_ref());
        formats.chain(self.picture.as_ref().map(|picture| &picture.thumbnail))
    }

    /// Takes over the formats that this one lacks and `old`, which is the same thing, has.
    fn keep_formats_of(&mut self, old: &Entry) {
        for format in &old.formats {
            if !self.formats.iter().any(|own| own.mime == format.mime) {
                self.formats.push(format.clone());
            }
        }
    }

    /// Takes over what `other`, which is the same thing from another tab, has and this one lacks.
    fn join(&mut self, other: &Entry) {
        self.keep_formats_of(other);
        self.copied = self.copied.max(other.copied);
        self.copies = self.copies.max(other.copies);
        if self.app.is_none() {
            self.app.clone_from(&other.app);
        }
        if self.note.is_empty() {
            self.note.clone_from(&other.note);
        } else if !other.note.is_empty() && !has_lines(&self.note, &other.note) {
            self.note = match has_lines(&other.note, &self.note) {
                true => other.note.clone(),
                false => format!("{}\n{}", self.note, other.note),
            };
        }
    }

    pub(crate) fn blobs_mut(&mut self) -> impl Iterator<Item = &mut Arc<Blob>> {
        let formats = self.formats.iter_mut();
        let formats = formats.filter_map(|format| format.blob.as_mut());
        formats.chain(self.picture.as_mut().map(|picture| &mut picture.thumbnail))
    }
}

/// Whether all lines of `some` are in `all`, one after the other.
fn has_lines(all: &str, some: &str) -> bool {
    let (all, some): (Vec<_>, Vec<_>) = (all.lines().collect(), some.lines().collect());
    some.is_empty() || all.windows(some.len()).any(|lines| lines == some)
}

/// What stays in the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The most entries, without the pinned ones.
    pub entries: usize,
    /// The oldest, in seconds.
    pub age: Option<u64>,
    /// The most bytes of everything together, the pinned entries as well.
    pub bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            entries: 500,
            age: None,
            bytes: 256 * 1024 * 1024,
        }
    }
}

/// An entry that was taken out, and where it was before anything was.
#[derive(Debug)]
struct Taken {
    pinned: bool,
    index: usize,
    entry: Arc<Entry>,
}

/// Entries that were taken out, with their places. Their data stays until this is dropped.
#[derive(Debug, Default)]
pub struct Removed {
    /// In the order of the lists that they were in.
    entries: Vec<Taken>,
    /// Which [clearing](crate::Engine::clear) came last before. After another one this cannot come
    /// back.
    pub(crate) era: u64,
}

impl Removed {
    /// How many entries were removed.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether none were.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Everything that is kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Saved")]
pub struct History {
    next: u64,
    /// The pinned entries, in the order that the user gave them.
    pinned: Vec<Arc<Entry>>,
    /// The others, the newest first.
    entries: Vec<Arc<Entry>>,
    /// Whether this was made of several histories, and nothing [ended](Self::end_joined) that yet.
    /// It is saved, because other changes may be before.
    #[serde(rename = "joined", skip_serializing_if = "std::ops::Not::not")]
    is_joined: bool,
}

/// A history as an index has it: of this version, or of one that had tabs.
#[derive(Deserialize)]
struct Saved {
    next: u64,
    pinned: Option<Vec<Arc<Entry>>>,
    entries: Option<Vec<Arc<Entry>>>,
    tabs: Option<Vec<SavedTab>>,
    #[serde(default)]
    joined: bool,
}

/// One of the histories of an earlier version. Its name is not taken over.
#[derive(Deserialize)]
struct SavedTab {
    id: u64,
    pinned: Vec<Arc<Entry>>,
    entries: Vec<Arc<Entry>>,
}

impl TryFrom<Saved> for History {
    type Error = &'static str;

    fn try_from(saved: Saved) -> Result<Self, Self::Error> {
        let mut history = match (saved.pinned, saved.entries, saved.tabs) {
            (Some(pinned), Some(entries), None) => Self {
                next: saved.next,
                pinned,
                entries,
                is_joined: saved.joined,
            },
            (None, None, Some(tabs)) => Self::of_tabs(saved.next, tabs),
            // Taking it for an empty one would write over it.
            _ => return Err("not a history"),
        };
        history.repair();
        Ok(history)
    }
}

impl Default for History {
    fn default() -> Self {
        Self {
            next: 1,
            pinned: Vec::new(),
            entries: Vec::new(),
            is_joined: false,
        }
    }
}

impl History {
    /// One history of the tabs that earlier versions had. The pinned entries of the default tab come
    /// first, then those of the others in their order; everything else is sorted by its time. What
    /// was in several tabs is there once, pinned if it was in one of them, with the formats and the
    /// notes of all.
    fn of_tabs(next: u64, mut tabs: Vec<SavedTab>) -> Self {
        /// The tab that received what was copied.
        const DEFAULT: u64 = 0;
        tabs.sort_by_key(|tab| tab.id != DEFAULT);
        let is_joined = tabs.iter().any(|tab| tab.id != DEFAULT);
        let mut history = Self {
            next,
            is_joined,
            ..Self::default()
        };
        let mut pinned = Vec::new();
        let mut entries = Vec::new();
        for tab in tabs {
            pinned.extend(tab.pinned);
            entries.push(tab.entries);
        }
        // Where the entry with a digest is.
        let mut places: HashMap<String, (bool, usize)> = HashMap::new();
        let mut others: Vec<Arc<Entry>> = Vec::new();
        let all = pinned.into_iter().map(|entry| (true, entry));
        for (is_pinned, entry) in all.chain(entries.into_iter().flatten().map(|it| (false, it))) {
            let twin = match places.get(&entry.digest) {
                Some((true, index)) => &mut history.pinned[*index],
                Some((false, index)) => &mut others[*index],
                None => {
                    let list = match is_pinned {
                        true => &mut history.pinned,
                        false => &mut others,
                    };
                    places.insert(entry.digest.clone(), (is_pinned, list.len()));
                    list.push(entry);
                    continue;
                }
            };
            Arc::make_mut(twin).join(&entry);
        }
        history.insert_by_time(others);
        history
    }

    /// Whether this was made of several histories. Then there may be more entries than the [`Limits`]
    /// allow, which did not count for those, and they are spared until something is copied or the
    /// settings change.
    pub(crate) fn is_joined(&self) -> bool {
        self.is_joined
    }

    /// From now on the limits hold for all entries. Whether they did not before.
    pub(crate) fn end_joined(&mut self) -> bool {
        std::mem::take(&mut self.is_joined)
    }

    /// The pinned entries, in the order that the user gave them.
    pub fn pinned(&self) -> &[Arc<Entry>] {
        &self.pinned
    }

    /// The others, the newest first.
    pub fn entries(&self) -> &[Arc<Entry>] {
        &self.entries
    }

    /// The pinned entries, then the others.
    pub fn all(&self) -> impl Iterator<Item = &Arc<Entry>> {
        self.pinned.iter().chain(&self.entries)
    }

    /// Puts right what an index edited by hand may have wrong: no name is given twice.
    fn repair(&mut self) {
        let mut seen = HashSet::new();
        self.pinned.retain(|entry| seen.insert(entry.id));
        self.entries.retain(|entry| seen.insert(entry.id));
        let last = seen.iter().map(|id| id.0).max().unwrap_or(0);
        self.next = self.next.max(last.saturating_add(1));
    }

    /// Changes every entry, or drops it.
    pub(crate) fn retain_mut(&mut self, mut keep: impl FnMut(&mut Entry) -> bool) {
        for list in [&mut self.pinned, &mut self.entries] {
            list.retain_mut(|entry| keep(Arc::make_mut(entry)));
        }
    }

    /// Drops every secret, the pinned ones as well. Whether there was one.
    pub(crate) fn drop_secrets(&mut self) -> bool {
        let before = self.pinned.len() + self.entries.len();
        for list in [&mut self.pinned, &mut self.entries] {
            list.retain(|entry| !entry.is_secret());
        }
        before != self.pinned.len() + self.entries.len()
    }

    fn next(&mut self) -> u64 {
        let next = self.next;
        self.next += 1;
        next
    }

    fn list(&mut self, pinned: bool) -> &mut Vec<Arc<Entry>> {
        match pinned {
            true => &mut self.pinned,
            false => &mut self.entries,
        }
    }

    /// Whether the first entry that `is_it` is pinned, and its place there.
    fn position(&self, is_it: impl Fn(&Entry) -> bool) -> Option<(bool, usize)> {
        let find = |list: &[Arc<Entry>]| list.iter().position(|entry| is_it(entry));
        find(&self.pinned)
            .map(|index| (true, index))
            .or_else(|| find(&self.entries).map(|index| (false, index)))
    }

    fn find(&self, id: EntryId) -> Option<(bool, usize)> {
        self.position(|entry| entry.id == id)
    }

    /// An entry.
    pub fn entry(&self, id: EntryId) -> Option<&Arc<Entry>> {
        self.all().find(|entry| entry.id == id)
    }

    /// Whether the entry is pinned.
    pub fn is_pinned(&self, id: EntryId) -> bool {
        self.find(id).is_some_and(|(pinned, _)| pinned)
    }

    /// Adds something that was copied, on top. The same thing moves to the top instead of being added
    /// again, and stays where it is if it is pinned; it takes the formats of the new copy. A format
    /// that the new copy does not have is kept: copying the plain text of a formatted entry does not
    /// take its formatting away. The id of `entry` does not matter.
    ///
    /// A text that is there as a secret stays one when it is copied once more without the mark, and
    /// one that is there without becomes a secret, unless the user pinned it.
    pub fn add(&mut self, mut entry: Entry) -> EntryId {
        if let Some((pinned, index)) = self.position(|it| it.digest == entry.digest) {
            let old = self.list(pinned)[index].clone();
            let app = entry.app.take().or_else(|| old.app.clone());
            if old.is_secret() || (pinned && entry.is_secret()) {
                entry = Entry {
                    copied: entry.copied,
                    ..(*old).clone()
                };
            }
            entry.app = app;
            entry.id = old.id;
            entry.note.clone_from(&old.note);
            entry.copies = old.copies.saturating_add(1);
            if !entry.is_secret() {
                entry.keep_formats_of(&old);
            }
            let id = entry.id;
            if pinned {
                self.pinned[index] = Arc::new(entry);
            } else {
                self.entries.remove(index);
                self.push(entry);
            }
            return id;
        }
        entry.id = EntryId(self.next());
        let id = entry.id;
        self.push(entry);
        id
    }

    /// Puts it on top of the entries that are not pinned.
    fn push(&mut self, mut entry: Entry) {
        // Clocks are set back now and then; the top stays the newest.
        let newest = self.entries.first().map_or(0, |first| first.copied);
        entry.copied = entry.copied.max(newest);
        self.entries.insert(0, Arc::new(entry));
    }

    /// Notes that an entry was used at this time, which moves it to the top unless it is pinned.
    pub fn used(&mut self, id: EntryId, now: u64) {
        if let Some((false, index)) = self.find(id) {
            let mut entry = Arc::unwrap_or_clone(self.entries.remove(index));
            entry.copied = now;
            self.push(entry);
        }
    }

    /// Puts entries among the ones that are not pinned by their time, above the ones of the same
    /// time.
    fn insert_by_time(&mut self, mut new: Vec<Arc<Entry>>) {
        // Stable, so that two of the same time stay as they are.
        new.sort_by_key(|entry| std::cmp::Reverse(entry.copied));
        let mut merged = Vec::with_capacity(self.entries.len() + new.len());
        let mut new = new.into_iter().peekable();
        for old in self.entries.drain(..) {
            while let Some(entry) = new.next_if(|entry| entry.copied >= old.copied) {
                merged.push(entry);
            }
            merged.push(old);
        }
        merged.extend(new);
        self.entries = merged;
    }

    /// Takes the entries out for which `is_wanted` holds, in one pass over every list.
    fn take_where(&mut self, mut is_wanted: impl FnMut(&Entry, bool) -> bool) -> Vec<Taken> {
        let mut taken = Vec::new();
        for (pinned, entries) in [(true, &mut self.pinned), (false, &mut self.entries)] {
            let mut index = 0;
            entries.retain(|entry| {
                let goes = is_wanted(entry, pinned);
                if goes {
                    let entry = entry.clone();
                    taken.push(Taken {
                        pinned,
                        index,
                        entry,
                    });
                }
                index += 1;
                !goes
            });
        }
        taken
    }

    /// Entries by their ids, in this order, without those that are gone.
    pub fn by_ids(&self, ids: &[EntryId]) -> Vec<Arc<Entry>> {
        if let [id] = ids {
            return self.entry(*id).cloned().into_iter().collect();
        }
        let wanted: HashSet<_> = ids.iter().collect();
        let found = self.all().filter(|entry| wanted.contains(&entry.id));
        let found: HashMap<_, _> = found.map(|entry| (entry.id, entry)).collect();
        let found = ids.iter().filter_map(|id| found.get(id));
        found.map(|entry| Arc::clone(entry)).collect()
    }

    /// Pins entries, below the ones that are pinned already, or unpins them.
    pub fn set_pinned(&mut self, ids: &[EntryId], pinned: bool) {
        let places = places_of(ids);
        let mut taken = self
            .take_where(|entry, is_pinned| is_pinned != pinned && places.contains_key(&entry.id));
        taken.sort_by_key(|taken| places.get(&taken.entry.id));
        let new = taken.into_iter().map(|taken| taken.entry);
        if pinned {
            self.pinned.extend(new);
        } else {
            self.insert_by_time(new.collect());
        }
    }

    /// Moves a pinned entry up or down among the pinned ones by this many places. Whether it moved.
    pub fn move_pin(&mut self, id: EntryId, by: isize) -> bool {
        let Some((true, index)) = self.find(id) else {
            return false;
        };
        let to = index
            .saturating_add_signed(by)
            .min(self.pinned.len().saturating_sub(1));
        if to == index {
            return false;
        }
        let entry = self.pinned.remove(index);
        self.pinned.insert(to, entry);
        true
    }

    /// Takes entries out.
    pub fn remove(&mut self, ids: &[EntryId]) -> Removed {
        let ids: HashSet<_> = ids.iter().collect();
        Removed {
            entries: self.take_where(|entry, _| ids.contains(&entry.id)),
            era: 0,
        }
    }

    /// Puts entries back where they were. What was copied again meanwhile is not doubled.
    pub fn restore(&mut self, removed: Removed) {
        let mut ids: HashSet<_> = self.all().map(|entry| entry.id).collect();
        let mut digests: HashSet<_> = self.all().map(|entry| entry.digest.clone()).collect();
        let mut back = removed.entries;
        back.retain(|taken| {
            ids.insert(taken.entry.id) && digests.insert(taken.entry.digest.clone())
        });
        let (pinned, others): (Vec<_>, Vec<_>) = back.into_iter().partition(|taken| taken.pinned);
        put_back(&mut self.pinned, pinned);
        self.insert_by_time(others.into_iter().map(|taken| taken.entry).collect());
    }

    /// Adds entries to the pinned ones, without those that are pinned already. One that is there and
    /// not pinned is pinned. Returns how many are new.
    pub fn add_pinned(&mut self, new: Vec<Entry>) -> usize {
        let mut pinned: HashSet<String> = (self.pinned.iter())
            .map(|entry| entry.digest.clone())
            .collect();
        let new: Vec<_> = (new.into_iter())
            .filter(|entry| pinned.insert(entry.digest.clone()))
            .collect();
        let digests: HashSet<&str> = new.iter().map(|entry| entry.digest.as_str()).collect();
        let mut old: HashMap<String, Arc<Entry>> = HashMap::new();
        self.entries.retain(|entry| {
            let is_same = digests.contains(entry.digest.as_str());
            if is_same {
                old.insert(entry.digest.clone(), entry.clone());
            }
            !is_same
        });
        let count = new.len();
        for mut entry in new {
            match old.get(&entry.digest) {
                // It stays hidden.
                Some(old) if old.is_secret() => {
                    self.pinned.push(old.clone());
                    continue;
                }
                Some(old) => {
                    entry.id = old.id;
                    entry.copies = old.copies;
                    entry.copied = entry.copied.max(old.copied);
                    if entry.note.is_empty() {
                        entry.note.clone_from(&old.note);
                    }
                    entry.keep_formats_of(old);
                }
                None => entry.id = EntryId(self.next()),
            }
            self.pinned.push(Arc::new(entry));
        }
        count
    }

    /// Takes everything out, but the pinned entries unless they are asked for.
    pub fn clear(&mut self, pinned: bool) -> Removed {
        Removed {
            entries: self.take_where(|_, is_pinned| pinned || !is_pinned),
            era: 0,
        }
    }

    /// Changes an entry in its place.
    pub fn change(&mut self, id: EntryId, change: impl FnOnce(&mut Entry)) -> Result<()> {
        let (pinned, index) = self.find(id).ok_or(ClipboardError::NoSuchEntry)?;
        let entry = Arc::make_mut(&mut self.list(pinned)[index]);
        change(entry);
        entry.id = id;
        Ok(())
    }

    /// What everything takes, in bytes. Data that several entries share counts once.
    pub fn size(&self) -> u64 {
        let mut seen = HashSet::new();
        self.all()
            .map(|entry| {
                let blobs = entry.blobs().filter(|blob| seen.insert(blob.hash()));
                entry.inline_size() + blobs.map(|blob| blob.size()).sum::<u64>()
            })
            .sum()
    }

    /// Drops the oldest entries until the limits hold. Pinned entries are never touched, and neither
    /// is the newest entry. Returns how many were dropped.
    pub fn trim(&mut self, limits: &Limits, now: u64) -> usize {
        let before = self.entries.len();
        self.entries.truncate(limits.entries);
        if let Some(age) = limits.age {
            let oldest = now.saturating_sub(age);
            let fresh = self.entries.partition_point(|entry| entry.copied >= oldest);
            self.entries.truncate(fresh);
        }
        // Adding up what is shared takes a set, so it is only done when the plain sum is too much.
        let rough: u64 = self.all().map(|entry| entry.size()).sum();
        if rough > limits.bytes {
            let mut size = self.size();
            while size > limits.bytes && self.entries.len() > 1 {
                let mut over = size - limits.bytes;
                // Drop as many as it takes if nothing is shared, then look again.
                while over > 0 && self.entries.len() > 1 {
                    let Some(entry) = self.entries.pop() else {
                        break;
                    };
                    over = over.saturating_sub(entry.size().max(1));
                }
                size = self.size();
            }
        }
        before - self.entries.len()
    }
}

/// Which place each id has.
fn places_of(ids: &[EntryId]) -> HashMap<EntryId, usize> {
    let ids = ids.iter().enumerate();
    ids.map(|(place, id)| (*id, place)).collect()
}

/// Puts entries back to their places in a list that may have changed since. `back` is in the order
/// of these places.
fn put_back(list: &mut Vec<Arc<Entry>>, back: Vec<Taken>) {
    if back.is_empty() {
        return;
    }
    let mut merged = Vec::with_capacity(list.len() + back.len());
    let mut rest = list.drain(..);
    for taken in back {
        let missing = taken.index.saturating_sub(merged.len());
        merged.extend(rest.by_ref().take(missing));
        merged.push(taken.entry);
    }
    merged.extend(rest);
    *list = merged;
}

/// Blobs in the index.
mod blob {
    use super::{Arc, Blob, Deserialize, Serialize};
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(blob: &Arc<Blob>, serializer: S) -> Result<S::Ok, S::Error> {
        Blob::serialize(blob, serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<Blob>, D::Error> {
        Blob::deserialize(deserializer).map(Arc::new)
    }

    pub mod option {
        use super::*;

        pub fn serialize<S: Serializer>(
            blob: &Option<Arc<Blob>>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            blob.as_deref().serialize(serializer)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Arc<Blob>>, D::Error> {
            Ok(Option::<Blob>::deserialize(deserializer)?.map(Arc::new))
        }
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
