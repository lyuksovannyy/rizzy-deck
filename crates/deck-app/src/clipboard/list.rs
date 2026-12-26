//! What the list shows and what is selected in it, without a window.

use deck_clipboard::{Entry, EntryId, Found, HISTORY, Kind, Search, Tab, TabId};
use std::collections::HashSet;
use std::sync::Arc;

/// A line of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// The title of a section.
    Header(&'static str),
    /// An entry, by its place in [`List::rows`].
    Row(usize),
}

/// The entries of a tab that match, and the selection.
///
/// One entry is the current one, which the keys move. Several can be marked, for actions on all of
/// them.
#[derive(Debug, Default)]
pub struct List {
    tab: TabId,
    search: Search,
    rows: Vec<Arc<Entry>>,
    /// How many of `rows` are pinned; they come first.
    pinned: usize,
    lines: Vec<Line>,
    current: usize,
    /// Whether the user chose the current entry, so that it stays when others arrive.
    is_chosen: bool,
    marked: HashSet<EntryId>,
    /// Where a range of marked entries starts.
    anchor: Option<EntryId>,
}

impl List {
    /// The tab that is shown.
    pub fn tab(&self) -> TabId {
        self.tab
    }

    /// The kind that is shown, if not all are.
    pub fn kind(&self) -> Option<Kind> {
        self.search.kind
    }

    /// What finds the entries of the tab, for running it elsewhere.
    pub fn searching(&self) -> &Search {
        &self.search
    }

    /// Whether not all of the tab is shown.
    pub fn is_filtered(&self) -> bool {
        self.search.kind.is_some() || !self.search.query.trim().is_empty()
    }

    /// What is searched for.
    pub fn query(&self) -> &str {
        &self.search.query
    }

    /// Every entry shown, the pinned ones first.
    pub fn rows(&self) -> &[Arc<Entry>] {
        &self.rows
    }

    /// The lines, with the titles of the sections.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// The place of the current entry in [`Self::rows`].
    pub fn current(&self) -> usize {
        self.current
    }

    /// The current entry.
    pub fn entry(&self) -> Option<&Arc<Entry>> {
        self.rows.get(self.current)
    }

    /// Whether the entry at this place is pinned.
    pub fn is_pinned(&self, row: usize) -> bool {
        row < self.pinned
    }

    /// Whether the entry at this place is marked together with others.
    pub fn is_marked(&self, row: usize) -> bool {
        self.rows
            .get(row)
            .is_some_and(|entry| self.marked.contains(&entry.id))
    }

    /// What an action is about: the marked entries in the order of the list, or the current one.
    pub fn targets(&self) -> Vec<Arc<Entry>> {
        if self.marked.is_empty() {
            return self.entry().cloned().into_iter().collect();
        }
        let marked = |entry: &&Arc<Entry>| self.marked.contains(&entry.id);
        self.rows.iter().filter(marked).cloned().collect()
    }

    /// Whether every target is pinned.
    pub fn targets_are_pinned(&self) -> bool {
        match self.marked.is_empty() {
            true => self.is_pinned(self.current),
            false => {
                let rest = &self.rows[self.pinned..];
                !rest.iter().any(|entry| self.marked.contains(&entry.id))
            }
        }
    }

    /// The line of the entry at this place.
    pub fn line_of(&self, row: usize) -> usize {
        match self.pinned {
            0 => row,
            pinned if row < pinned => row + 1,
            _ => row + 2,
        }
    }

    /// Goes to another tab, whose entries follow with [`Self::take`]. The selection starts anew.
    pub fn set_tab(&mut self, tab: TabId) {
        if self.tab != tab {
            self.tab = tab;
            self.forget();
        }
    }

    /// Searches for something else; as [`Self::set_tab`].
    pub fn set_query(&mut self, query: &str) {
        if self.search.query != query {
            query.clone_into(&mut self.search.query);
            self.forget();
        }
    }

    /// Wants entries of one kind, or all of them; as [`Self::set_tab`].
    pub fn set_kind(&mut self, kind: Option<Kind>) {
        if self.search.kind != kind {
            self.search.kind = kind;
            self.forget();
        }
    }

    /// Shows this tab.
    pub fn show(&mut self, tab: &Tab) {
        self.set_tab(tab.id);
        self.take(self.search.run(tab));
    }

    /// Shows what [`Self::searching`] found.
    pub fn take(&mut self, found: Found) {
        let kept = (self.is_chosen).then(|| self.entry().map(|entry| entry.id));
        let kept = kept.flatten();
        self.pinned = found.pinned.len();
        self.rows = found.pinned;
        self.rows.extend(found.entries);

        self.lines.clear();
        let is_searched = !self.search.query.trim().is_empty();
        let rest = match self.tab {
            _ if is_searched => "Results",
            HISTORY => "Recent",
            _ => "Entries",
        };
        for row in 0..self.rows.len() {
            if self.pinned > 0 && row == 0 {
                self.lines.push(Line::Header("Pinned"));
            }
            if self.pinned > 0 && row == self.pinned {
                self.lines.push(Line::Header(rest));
            }
            self.lines.push(Line::Row(row));
        }

        let shown: HashSet<_> = self.rows.iter().map(|entry| entry.id).collect();
        self.marked.retain(|id| shown.contains(id));
        self.anchor = self.anchor.filter(|id| shown.contains(id));
        let place = kept.and_then(|id| self.rows.iter().position(|entry| entry.id == id));
        self.current = match place {
            Some(place) => place,
            // The entry is gone, and its neighbour takes its place.
            None if self.is_chosen => self.current.min(self.rows.len().saturating_sub(1)),
            None => self.first(),
        };
    }

    /// Where the selection starts: at what was copied last, or at the best match.
    fn first(&self) -> usize {
        let is_searched = !self.search.query.trim().is_empty();
        if is_searched || self.pinned == self.rows.len() {
            0
        } else {
            self.pinned
        }
    }

    fn forget(&mut self) {
        self.is_chosen = false;
        self.unmark();
    }

    /// Unmarks everything. Returns whether something was marked.
    pub fn unmark(&mut self) -> bool {
        self.anchor = None;
        !std::mem::take(&mut self.marked).is_empty()
    }

    /// Makes the entry at this place the current one, and the only one that is selected.
    pub fn select(&mut self, row: usize) {
        self.unmark();
        self.go_to(row);
    }

    /// Stays with the current entry, wherever it goes.
    pub fn choose_current(&mut self) {
        self.is_chosen = true;
    }

    fn go_to(&mut self, row: usize) {
        self.is_chosen = true;
        self.current = row.min(self.rows.len().saturating_sub(1));
    }

    /// Marks the entry at this place, too, or unmarks it.
    pub fn toggle(&mut self, row: usize) {
        let Some(id) = self.rows.get(row).map(|entry| entry.id) else {
            return;
        };
        if self.marked.is_empty() {
            self.marked.extend(self.entry().map(|entry| entry.id));
        }
        if !self.marked.remove(&id) {
            self.marked.insert(id);
        }
        self.go_to(row);
        self.anchor = Some(id);
        // One alone is the current one.
        if let (1, true) = (self.marked.len(), self.marked.contains(&id)) {
            self.marked.clear();
        }
    }

    /// Marks everything between the start of the range and this place.
    pub fn extend_to(&mut self, row: usize) {
        let anchor = self.anchor.or_else(|| self.entry().map(|entry| entry.id));
        let start = anchor.and_then(|id| self.rows.iter().position(|entry| entry.id == id));
        self.go_to(row);
        let start = start.unwrap_or(self.current);
        let range = start.min(self.current)..=start.max(self.current);
        self.anchor = anchor;
        self.marked = match range.start() == range.end() {
            true => HashSet::new(),
            false => (self.rows[range].iter()).map(|entry| entry.id).collect(),
        };
    }

    /// Marks everything that is shown.
    pub fn mark_all(&mut self) {
        if self.rows.len() > 1 {
            self.marked = self.rows.iter().map(|entry| entry.id).collect();
        }
    }

    /// Moves the current entry. Single steps go around at the ends, unless they extend the marked
    /// range.
    pub fn move_by(&mut self, by: isize, extend: bool) {
        let count = self.rows.len();
        if count == 0 {
            return;
        }
        let row = match by {
            1 if !extend => (self.current + 1) % count,
            -1 if !extend => (self.current + count - 1) % count,
            _ => self.current.saturating_add_signed(by).min(count - 1),
        };
        if extend {
            self.extend_to(row);
        } else {
            self.select(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_clipboard::content::Content;
    use deck_clipboard::{Config, Engine, Options};

    /// An engine with these texts, copied in this order.
    fn engine(texts: &[&str]) -> (tempfile::TempDir, Engine, Vec<EntryId>) {
        let folder = tempfile::tempdir().unwrap();
        let options = Options::new(folder.path(), Config::default());
        let (engine, _) = Engine::open(options).unwrap();
        let add = |text: &&str| engine.add(Content::text(*text), None).unwrap();
        let ids = texts.iter().map(add).collect();
        (folder, engine, ids)
    }

    fn list(engine: &Engine) -> List {
        let mut list = List::default();
        list.show(&engine.snapshot().tabs[0]);
        list
    }

    fn texts(entries: &[Arc<Entry>]) -> Vec<&str> {
        entries.iter().map(|entry| entry.text.as_str()).collect()
    }

    #[test]
    fn pinned_entries_come_first_and_the_newest_is_selected() {
        let (_folder, engine, ids) = engine(&["a", "b", "c"]);
        engine.set_pinned(&ids[..1], true);
        let list = list(&engine);
        assert_eq!(texts(list.rows()), ["a", "c", "b"]);
        assert_eq!(list.entry().unwrap().text, "c");
        assert_eq!(
            list.lines(),
            [
                Line::Header("Pinned"),
                Line::Row(0),
                Line::Header("Recent"),
                Line::Row(1),
                Line::Row(2)
            ]
        );
        assert_eq!([0, 1, 2].map(|row| list.line_of(row)), [1, 3, 4]);
    }

    #[test]
    fn a_chosen_entry_stays_selected_when_another_arrives() {
        let (_folder, engine, _) = engine(&["a", "b"]);
        let mut list = list(&engine);
        engine.add(Content::text("c"), None).unwrap();
        list.show(&engine.snapshot().tabs[0]);
        assert_eq!(list.entry().unwrap().text, "c", "nobody chose \"b\"");
        list.move_by(1, false);
        engine.add(Content::text("d"), None).unwrap();
        list.show(&engine.snapshot().tabs[0]);
        assert_eq!(list.entry().unwrap().text, "b");
    }

    #[test]
    fn the_neighbour_takes_the_place_of_a_removed_entry() {
        let (_folder, engine, ids) = engine(&["a", "b", "c"]);
        let mut list = list(&engine);
        list.select(1);
        drop(engine.remove(&ids[1..2]));
        list.show(&engine.snapshot().tabs[0]);
        assert_eq!(list.entry().unwrap().text, "a");
        drop(engine.remove(&ids[..1]));
        list.show(&engine.snapshot().tabs[0]);
        assert_eq!(list.entry().unwrap().text, "c");
    }

    #[test]
    fn a_search_selects_the_best_match_even_if_it_is_pinned() {
        let (_folder, engine, ids) = engine(&["pinned word", "word", "other"]);
        engine.set_pinned(&ids[..1], true);
        let mut list = list(&engine);
        list.set_query("word");
        list.show(&engine.snapshot().tabs[0]);
        assert_eq!(texts(list.rows()), ["pinned word", "word"]);
        assert_eq!(list.current(), 0);
        assert_eq!(list.lines()[2], Line::Header("Results"));
    }

    #[test]
    fn ranges_and_single_entries_can_be_marked() {
        let (_folder, engine, ids) = engine(&["a", "b", "c", "d"]);
        let mut list = list(&engine);
        assert_eq!(texts(&list.targets()), ["d"]);
        list.move_by(1, true);
        list.move_by(1, true);
        assert_eq!(texts(&list.targets()), ["d", "c", "b"]);
        list.move_by(-1, true);
        assert_eq!(texts(&list.targets()), ["d", "c"]);
        list.toggle(3);
        assert_eq!(texts(&list.targets()), ["d", "c", "a"]);
        list.toggle(0);
        list.toggle(1);
        list.toggle(3);
        list.toggle(3);
        assert_eq!(texts(&list.targets()), ["a"]);
        assert!(!list.unmark());
        list.mark_all();
        assert_eq!(list.targets().len(), 4);
        assert!(!list.targets_are_pinned());
        engine.set_pinned(&ids, true);
        list.show(&engine.snapshot().tabs[0]);
        assert!(list.targets_are_pinned());
        list.move_by(1, false);
        assert_eq!(list.targets().len(), 1);
    }

    #[test]
    fn the_selection_goes_around_and_survives_an_empty_list() {
        let (_folder, engine, _) = engine(&["a", "b"]);
        let mut list = list(&engine);
        list.move_by(-1, false);
        assert_eq!(list.current(), 1);
        list.move_by(1, false);
        assert_eq!(list.current(), 0);
        list.move_by(50, false);
        assert_eq!(list.current(), 1);
        list.set_query("nothing like that");
        list.show(&engine.snapshot().tabs[0]);
        assert!(list.targets().is_empty() && list.lines().is_empty());
        list.move_by(1, false);
        list.extend_to(3);
        list.toggle(3);
        assert!(list.entry().is_none());
    }
}
