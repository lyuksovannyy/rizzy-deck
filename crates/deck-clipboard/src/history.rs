//! The history: entries in tabs, newest first, with the pinned ones in a section of their own.
//!
//! This is the model alone. It does not know the clipboard, the disk or the time; the
//! [engine](crate::Engine) brings them together. Entries are shared and never change in place, so a
//! view keeps a copy of the list at the cost of a pointer per entry.

use crate::blobs::Blob;
use crate::error::{ClipboardError, Result};
use crate::kind::{Color, Kind};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Identifies an entry; never used twice.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct EntryId(pub u64);

/// Identifies a tab; never used twice.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct TabId(pub u64);

/// The tab that receives what is copied.
pub const HISTORY: TabId = TabId(0);

/// What the default tab is called.
const HISTORY_NAME: &str = "History";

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

/// Something that was copied.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Its name in this history.
    pub id: EntryId,
    /// What it is.
    pub kind: Kind,
    /// The plain text, or the paths of the files with one per line. Of a long text the start only;
    /// see [`Entry::is_whole`].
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
        !self.text.is_empty()
    }

    /// Whether the user can edit its text.
    pub fn is_editable(&self) -> bool {
        matches!(self.kind, Kind::Text | Kind::Link | Kind::Color)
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
        let blobs = self.blobs().map(|blob| blob.size()).sum::<u64>();
        self.text.len() as u64 + blobs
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

    pub(crate) fn blobs_mut(&mut self) -> impl Iterator<Item = &mut Arc<Blob>> {
        let formats = self.formats.iter_mut();
        let formats = formats.filter_map(|format| format.blob.as_mut());
        formats.chain(self.picture.as_mut().map(|picture| &mut picture.thumbnail))
    }
}

/// A list of entries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    /// Its name in this history.
    pub id: TabId,
    /// What the user calls it.
    pub name: String,
    /// The pinned entries, in the order that the user gave them.
    pub pinned: Vec<Arc<Entry>>,
    /// The others, the newest first.
    pub entries: Vec<Arc<Entry>>,
}

impl Tab {
    fn new(id: TabId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            pinned: Vec::new(),
            entries: Vec::new(),
        }
    }

    /// The pinned entries, then the others.
    pub fn all(&self) -> impl Iterator<Item = &Arc<Entry>> {
        self.pinned.iter().chain(&self.entries)
    }

    /// How many entries there are.
    pub fn len(&self) -> usize {
        self.pinned.len() + self.entries.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// An entry that is the same, and whether it is pinned.
    fn same(&self, digest: &str) -> Option<(bool, usize)> {
        let find = |list: &[Arc<Entry>]| list.iter().position(|entry| entry.digest == digest);
        find(&self.pinned)
            .map(|index| (true, index))
            .or_else(|| find(&self.entries).map(|index| (false, index)))
    }

    /// Puts entries among the others by their time, above the ones of the same time.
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

    fn digests(&self) -> HashSet<String> {
        self.all().map(|entry| entry.digest.clone()).collect()
    }
}

/// What stays in the default history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The most entries, without the pinned ones.
    pub entries: usize,
    /// The oldest, in seconds.
    pub age: Option<u64>,
    /// The most bytes in all tabs together.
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
    tab: TabId,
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

/// All tabs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct History {
    next: u64,
    tabs: Vec<Tab>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            next: 1,
            tabs: vec![Tab::new(HISTORY, HISTORY_NAME)],
        }
    }
}

impl History {
    /// Every tab, the default one first.
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// Puts right what an index edited by hand may have wrong: the default tab exists and is first,
    /// and no name is given twice.
    pub(crate) fn repair(&mut self) {
        match self.tabs.iter().position(|tab| tab.id == HISTORY) {
            Some(0) => {}
            Some(index) => self.tabs[..=index].rotate_right(1),
            None => self.tabs.insert(0, Tab::new(HISTORY, HISTORY_NAME)),
        }
        let mut tabs = HashSet::new();
        self.tabs.retain(|tab| tabs.insert(tab.id));
        let mut seen = HashSet::new();
        for tab in &mut self.tabs {
            tab.pinned.retain(|entry| seen.insert(entry.id));
            tab.entries.retain(|entry| seen.insert(entry.id));
        }
        let entries = seen.iter().map(|id| id.0).max().unwrap_or(0);
        let tabs = tabs.iter().map(|id| id.0).max().unwrap_or(0);
        self.next = self.next.max(entries.max(tabs).saturating_add(1));
    }

    /// Changes every entry, or drops it.
    pub(crate) fn retain_mut(&mut self, mut keep: impl FnMut(&mut Entry) -> bool) {
        for tab in &mut self.tabs {
            for list in [&mut tab.pinned, &mut tab.entries] {
                list.retain_mut(|entry| keep(Arc::make_mut(entry)));
            }
        }
    }

    fn next(&mut self) -> u64 {
        let next = self.next;
        self.next += 1;
        next
    }

    fn tab_mut(&mut self, id: TabId) -> Result<&mut Tab> {
        let tab = self.tabs.iter_mut().find(|tab| tab.id == id);
        tab.ok_or(ClipboardError::NoSuchTab)
    }

    /// A tab.
    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    /// Where an entry is: its tab, whether it is pinned, and its place there.
    fn find(&self, id: EntryId) -> Option<(usize, bool, usize)> {
        self.tabs.iter().enumerate().find_map(|(tab, list)| {
            let find = |list: &[Arc<Entry>]| list.iter().position(|entry| entry.id == id);
            find(&list.pinned)
                .map(|index| (tab, true, index))
                .or_else(|| find(&list.entries).map(|index| (tab, false, index)))
        })
    }

    fn list(&mut self, tab: usize, pinned: bool) -> &mut Vec<Arc<Entry>> {
        let tab = &mut self.tabs[tab];
        if pinned {
            &mut tab.pinned
        } else {
            &mut tab.entries
        }
    }

    /// An entry.
    pub fn entry(&self, id: EntryId) -> Option<&Arc<Entry>> {
        self.tabs
            .iter()
            .flat_map(Tab::all)
            .find(|entry| entry.id == id)
    }

    /// Whether the entry is pinned.
    pub fn is_pinned(&self, id: EntryId) -> bool {
        self.find(id).is_some_and(|(_, pinned, _)| pinned)
    }

    /// The tab of the entry.
    pub fn tab_of(&self, id: EntryId) -> Option<TabId> {
        self.find(id).map(|(tab, ..)| self.tabs[tab].id)
    }

    /// Adds something that was copied, on top of the default history. The same thing moves to the
    /// top instead of being added again, and stays where it is if it is pinned; it takes the
    /// formats of the new copy. A format that the new copy does not have is kept: copying the plain
    /// text of a formatted entry does not take its formatting away. The id of `entry` does not
    /// matter.
    pub fn add(&mut self, mut entry: Entry) -> EntryId {
        let history = &mut self.tabs[0];
        if let Some((pinned, index)) = history.same(&entry.digest) {
            let list = if pinned {
                &mut history.pinned
            } else {
                &mut history.entries
            };
            let old = &list[index];
            entry.id = old.id;
            entry.note.clone_from(&old.note);
            entry.copies = old.copies.saturating_add(1);
            entry.keep_formats_of(old);
            if entry.app.is_none() {
                entry.app.clone_from(&old.app);
            }
            let id = entry.id;
            if pinned {
                list[index] = Arc::new(entry);
            } else {
                list.remove(index);
                self.push(entry);
            }
            return id;
        }
        entry.id = EntryId(self.next());
        let id = entry.id;
        self.push(entry);
        id
    }

    /// Puts it on top of the default history.
    fn push(&mut self, mut entry: Entry) {
        let entries = &mut self.tabs[0].entries;
        // Clocks are set back now and then; the top stays the newest.
        let newest = entries.first().map_or(0, |first| first.copied);
        entry.copied = entry.copied.max(newest);
        entries.insert(0, Arc::new(entry));
    }

    /// Notes that an entry was used at this time. In the default history it moves to the top.
    pub fn used(&mut self, id: EntryId, now: u64) {
        let Some((tab, pinned, index)) = self.find(id) else {
            return;
        };
        if tab == 0 && !pinned {
            let entry = self.tabs[0].entries.remove(index);
            let mut entry = Arc::unwrap_or_clone(entry);
            entry.copied = now;
            self.push(entry);
        }
    }

    /// Takes the entries out for which `is_wanted` holds, in one pass over every list.
    fn take_where(&mut self, mut is_wanted: impl FnMut(&Entry, bool) -> bool) -> Vec<Taken> {
        let mut taken = Vec::new();
        for list in &mut self.tabs {
            let id = list.id;
            for (pinned, entries) in [(true, &mut list.pinned), (false, &mut list.entries)] {
                let mut index = 0;
                entries.retain(|entry| {
                    let goes = is_wanted(entry, pinned);
                    if goes {
                        taken.push(Taken {
                            tab: id,
                            pinned,
                            index,
                            entry: entry.clone(),
                        });
                    }
                    index += 1;
                    !goes
                });
            }
        }
        taken
    }

    /// Entries by their ids, in this order, without those that are gone.
    pub fn entries(&self, ids: &[EntryId]) -> Vec<Arc<Entry>> {
        if let [id] = ids {
            return self.entry(*id).cloned().into_iter().collect();
        }
        let wanted: HashSet<_> = ids.iter().collect();
        let all = self.tabs.iter().flat_map(Tab::all);
        let found = all.filter(|entry| wanted.contains(&entry.id));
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
        for list in &mut self.tabs {
            let of_tab = taken.extract_if(.., |taken| taken.tab == list.id);
            let new = of_tab.map(|taken| taken.entry);
            if pinned {
                list.pinned.extend(new);
            } else {
                let new = new.collect();
                list.insert_by_time(new);
            }
        }
    }

    /// Moves a pinned entry up or down among the pinned ones by this many places. Whether it moved.
    pub fn move_pin(&mut self, id: EntryId, by: isize) -> bool {
        let Some((tab, true, index)) = self.find(id) else {
            return false;
        };
        let pinned = &mut self.tabs[tab].pinned;
        let to = index.saturating_add_signed(by).min(pinned.len() - 1);
        if to == index {
            return false;
        }
        let entry = pinned.remove(index);
        pinned.insert(to, entry);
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

    /// Puts entries back where they were. If a tab is gone, they go to the default history; what was
    /// copied again meanwhile is not doubled.
    pub fn restore(&mut self, removed: Removed) {
        let mut ids: HashSet<_> = (self.tabs.iter().flat_map(Tab::all))
            .map(|entry| entry.id)
            .collect();
        let tabs: HashSet<_> = self.tabs.iter().map(|tab| tab.id).collect();
        let mut removed = removed.entries;
        for list in &mut self.tabs {
            let is_here = |taken: &mut Taken| {
                taken.tab == list.id || (list.id == HISTORY && !tabs.contains(&taken.tab))
            };
            let mut back: Vec<Taken> = removed.extract_if(.., is_here).collect();
            if back.is_empty() {
                continue;
            }
            let mut digests = list.digests();
            back.retain(|taken| {
                !ids.contains(&taken.entry.id) && digests.insert(taken.entry.digest.clone())
            });
            ids.extend(back.iter().map(|taken| taken.entry.id));
            let (pinned, others): (Vec<_>, Vec<_>) =
                back.into_iter().partition(|taken| taken.pinned);
            put_back(&mut list.pinned, pinned);
            if list.id == HISTORY {
                list.insert_by_time(others.into_iter().map(|taken| taken.entry).collect());
            } else {
                put_back(&mut list.entries, others);
            }
        }
    }

    /// Adds entries to the pinned ones of the default history, without those that are pinned there
    /// already. One that is there and not pinned is pinned. Returns how many are new.
    pub fn add_pinned(&mut self, new: Vec<Entry>) -> usize {
        let history = &self.tabs[0];
        let mut pinned: HashSet<String> = (history.pinned.iter())
            .map(|entry| entry.digest.clone())
            .collect();
        let new: Vec<_> = (new.into_iter())
            .filter(|entry| pinned.insert(entry.digest.clone()))
            .collect();
        let digests: HashSet<&str> = new.iter().map(|entry| entry.digest.as_str()).collect();
        let mut old: HashMap<String, Arc<Entry>> = HashMap::new();
        (self.tabs[0].entries).retain(|entry| {
            let is_same = digests.contains(entry.digest.as_str());
            if is_same {
                old.insert(entry.digest.clone(), entry.clone());
            }
            !is_same
        });
        let count = new.len();
        for mut entry in new {
            match old.get(&entry.digest) {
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
            self.tabs[0].pinned.push(Arc::new(entry));
        }
        count
    }

    /// Takes out everything of one tab, or of all, but the pinned entries unless they are asked for.
    pub fn clear(&mut self, tab: Option<TabId>, pinned: bool) -> Removed {
        let mut removed = Removed::default();
        for list in &mut self.tabs {
            if tab.is_some_and(|tab| tab != list.id) {
                continue;
            }
            let id = list.id;
            let taken = |pinned| {
                move |(index, entry)| Taken {
                    tab: id,
                    pinned,
                    index,
                    entry,
                }
            };
            if pinned {
                let pins = list.pinned.drain(..).enumerate();
                removed.entries.extend(pins.map(taken(true)));
            }
            let entries = list.entries.drain(..).enumerate();
            removed.entries.extend(entries.map(taken(false)));
        }
        removed
    }

    /// Changes an entry in its place.
    pub fn change(&mut self, id: EntryId, change: impl FnOnce(&mut Entry)) -> Result<()> {
        let (tab, pinned, index) = self.find(id).ok_or(ClipboardError::NoSuchEntry)?;
        let entry = Arc::make_mut(&mut self.list(tab, pinned)[index]);
        change(entry);
        entry.id = id;
        Ok(())
    }

    /// Moves entries to another tab, or puts copies there. What the tab has already is not doubled.
    pub fn put_in(&mut self, ids: &[EntryId], tab: TabId, copy: bool) -> Result<()> {
        let mut digests = (self.tab(tab)).ok_or(ClipboardError::NoSuchTab)?.digests();
        let places = places_of(ids);
        let own: HashSet<_> = (self.tab(tab).into_iter().flat_map(Tab::all))
            .map(|entry| entry.id)
            .collect();
        let is_wanted = |entry: &Entry| places.contains_key(&entry.id) && !own.contains(&entry.id);
        let mut found: Vec<(bool, Arc<Entry>)> = if copy {
            let mut found = Vec::new();
            for list in &self.tabs {
                for (pinned, entries) in [(true, &list.pinned), (false, &list.entries)] {
                    let wanted = entries.iter().filter(|entry| is_wanted(entry));
                    found.extend(wanted.map(|entry| (pinned, entry.clone())));
                }
            }
            found
        } else {
            let taken = self.take_where(|entry, _| is_wanted(entry)).into_iter();
            taken.map(|taken| (taken.pinned, taken.entry)).collect()
        };
        found.sort_by_key(|(_, entry)| places.get(&entry.id));
        found.retain(|(_, entry)| digests.insert(entry.digest.clone()));
        if copy {
            for (_, entry) in &mut found {
                Arc::make_mut(entry).id = EntryId(self.next());
            }
        }
        let target = self.tab_mut(tab)?;
        let (pinned, others): (Vec<_>, Vec<_>) = found.into_iter().partition(|(pinned, _)| *pinned);
        let entries = |list: Vec<(bool, Arc<Entry>)>| list.into_iter().map(|(_, entry)| entry);
        target.pinned.extend(entries(pinned));
        if tab == HISTORY {
            target.insert_by_time(entries(others).collect());
        } else {
            // The first one ends up on top.
            target.entries.splice(0..0, entries(others));
        }
        Ok(())
    }

    fn check_name(&self, name: &str, except: Option<TabId>) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ClipboardError::TabName("the tab needs a name"));
        }
        let taken = (self.tabs.iter())
            .any(|tab| Some(tab.id) != except && tab.name.eq_ignore_ascii_case(name));
        if taken {
            return Err(ClipboardError::TabName("another tab has this name"));
        }
        Ok(name.to_owned())
    }

    /// Adds a tab after the others.
    pub fn add_tab(&mut self, name: &str) -> Result<TabId> {
        let name = self.check_name(name, None)?;
        let id = TabId(self.next());
        self.tabs.push(Tab::new(id, name));
        Ok(id)
    }

    /// Gives a tab another name.
    pub fn rename_tab(&mut self, id: TabId, name: &str) -> Result<()> {
        if id == HISTORY {
            return Err(ClipboardError::DefaultTab);
        }
        let name = self.check_name(name, Some(id))?;
        self.tab_mut(id)?.name = name;
        Ok(())
    }

    /// Removes a tab with everything in it.
    pub fn remove_tab(&mut self, id: TabId) -> Result<()> {
        if id == HISTORY {
            return Err(ClipboardError::DefaultTab);
        }
        self.tab_mut(id)?;
        self.tabs.retain(|tab| tab.id != id);
        Ok(())
    }

    /// What everything takes, in bytes. Data that several entries share counts once.
    pub fn size(&self) -> u64 {
        let mut seen = HashSet::new();
        self.tabs
            .iter()
            .flat_map(Tab::all)
            .map(|entry| {
                let blobs = entry.blobs().filter(|blob| seen.insert(blob.hash()));
                entry.text.len() as u64 + blobs.map(|blob| blob.size()).sum::<u64>()
            })
            .sum()
    }

    /// Drops the oldest entries of the default history until the limits hold. Pinned entries and
    /// other tabs are never touched, and neither is the newest entry. Returns how many were dropped.
    pub fn trim(&mut self, limits: &Limits, now: u64) -> usize {
        let before = self.tabs[0].entries.len();
        self.tabs[0].entries.truncate(limits.entries);
        if let Some(age) = limits.age {
            let oldest = now.saturating_sub(age);
            let entries = &mut self.tabs[0].entries;
            entries.truncate(entries.partition_point(|entry| entry.copied >= oldest));
        }
        // Adding up what is shared takes a set, so it is only done when the plain sum is too much.
        let rough: u64 = (self.tabs.iter().flat_map(Tab::all))
            .map(|entry| entry.size())
            .sum();
        if rough > limits.bytes {
            let mut size = self.size();
            while size > limits.bytes && self.tabs[0].entries.len() > 1 {
                let mut over = size - limits.bytes;
                // Drop as many as it takes if nothing is shared, then look again.
                while over > 0 && self.tabs[0].entries.len() > 1 {
                    let Some(entry) = self.tabs[0].entries.pop() else {
                        break;
                    };
                    over = over.saturating_sub(entry.size().max(1));
                }
                size = self.size();
            }
        }
        before - self.tabs[0].entries.len()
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
