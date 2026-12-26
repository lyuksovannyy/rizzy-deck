use super::*;
use crate::content::TEXT;

fn entry(text: &str, copied: u64) -> Entry {
    Entry {
        id: EntryId::default(),
        kind: Kind::of_text(text),
        text: text.to_owned(),
        text_size: text.len() as u64,
        formats: vec![StoredFormat {
            mime: TEXT.to_owned(),
            blob: None,
        }],
        digest: text.to_owned(),
        app: None,
        note: String::new(),
        copied,
        copies: 1,
        picture: None,
        color: None,
    }
}

/// A history of these texts, copied one after another.
fn history(texts: &[&str]) -> (History, Vec<EntryId>) {
    let mut history = History::default();
    let ids = (texts.iter().enumerate())
        .map(|(at, text)| history.add(entry(text, at as u64)))
        .collect();
    (history, ids)
}

fn texts(list: &[Arc<Entry>]) -> Vec<&str> {
    list.iter().map(|entry| entry.text.as_str()).collect()
}

fn unpinned(history: &History) -> Vec<&str> {
    texts(&history.tabs()[0].entries)
}

fn pinned(history: &History) -> Vec<&str> {
    texts(&history.tabs()[0].pinned)
}

#[test]
fn the_newest_is_on_top_and_nothing_is_there_twice() {
    let (mut history, ids) = history(&["a", "b", "c"]);
    assert_eq!(unpinned(&history), ["c", "b", "a"]);
    let again = history.add(entry("a", 9));
    assert_eq!(again, ids[0]);
    assert_eq!(unpinned(&history), ["a", "c", "b"]);
    let top = &history.tabs()[0].entries[0];
    assert_eq!((top.copied, top.copies), (9, 2));
}

#[test]
fn copying_again_keeps_the_note_and_the_application() {
    let (mut history, ids) = history(&["a"]);
    history
        .change(ids[0], |entry| {
            entry.note = "mine".into();
            entry.app = Some("Editor".into());
        })
        .unwrap();
    history.add(entry("a", 5));
    let entry = history.entry(ids[0]).unwrap();
    assert_eq!(entry.note, "mine");
    assert_eq!(entry.app.as_deref(), Some("Editor"));
}

#[test]
fn a_pinned_entry_stays_where_it_is_when_it_is_copied_again() {
    let (mut history, ids) = history(&["a", "b", "c"]);
    history.set_pinned(&[ids[0], ids[1]], true);
    history.add(entry("b", 7));
    assert_eq!(pinned(&history), ["a", "b"]);
    assert_eq!(unpinned(&history), ["c"]);
    assert_eq!(history.entry(ids[1]).unwrap().copies, 2);
}

#[test]
fn pins_are_reordered_and_go_back_by_their_time() {
    let (mut history, ids) = history(&["a", "b", "c", "d"]);
    history.set_pinned(&[ids[1], ids[2], ids[3]], true);
    assert_eq!(pinned(&history), ["b", "c", "d"]);
    assert!(history.move_pin(ids[3], -1));
    assert_eq!(pinned(&history), ["b", "d", "c"]);
    assert!(history.move_pin(ids[1], 9));
    assert_eq!(pinned(&history), ["d", "c", "b"]);
    assert!(!history.move_pin(ids[1], 1));
    assert!(!history.move_pin(ids[0], 1), "it is not pinned");
    history.set_pinned(&[ids[1]], false);
    history.set_pinned(&[ids[3]], false);
    assert_eq!(unpinned(&history), ["d", "b", "a"]);
}

#[test]
fn a_clock_that_is_set_back_does_not_bury_new_entries() {
    let mut history = History::default();
    history.add(entry("a", 100));
    history.add(entry("b", 50));
    assert_eq!(unpinned(&history), ["b", "a"]);
    assert_eq!(history.tabs()[0].entries[0].copied, 100);
}

#[test]
fn limits_drop_the_oldest_and_spare_the_pins() {
    let (mut history, ids) = history(&["a", "b", "c", "d", "e"]);
    history.set_pinned(&[ids[0]], true);
    let limits = Limits {
        entries: 2,
        ..Limits::default()
    };
    assert_eq!(history.trim(&limits, 10), 2);
    assert_eq!(unpinned(&history), ["e", "d"]);
    assert_eq!(pinned(&history), ["a"]);

    let limits = Limits {
        age: Some(6),
        ..Limits::default()
    };
    assert_eq!(history.trim(&limits, 10), 1);
    assert_eq!(unpinned(&history), ["e"]);
    assert_eq!(pinned(&history), ["a"]);
}

#[test]
fn the_budget_drops_the_oldest_but_never_the_newest() {
    let (mut history, ids) = history(&["aaaa", "bbbb", "cccc", "dddd"]);
    let tab = history.add_tab("Kept").unwrap();
    history.put_in(&[ids[1]], tab, false).unwrap();
    let bytes = |bytes| Limits {
        bytes,
        ..Limits::default()
    };
    assert_eq!(history.trim(&bytes(16), 0), 0);
    assert_eq!(history.trim(&bytes(13), 0), 1);
    assert_eq!(unpinned(&history), ["dddd", "cccc"]);
    assert_eq!(history.trim(&bytes(1), 0), 1);
    assert_eq!(unpinned(&history), ["dddd"]);
    assert_eq!(texts(&history.tab(tab).unwrap().entries), ["bbbb"]);
}

#[test]
fn removed_entries_go_back_where_they_were() {
    let (mut history, ids) = history(&["a", "b", "c", "d"]);
    history.set_pinned(&[ids[0], ids[1]], true);
    let before = history.clone();
    let removed = history.remove(&[ids[2], ids[0], ids[1], EntryId(99)]);
    assert_eq!(removed.len(), 3);
    assert_eq!(unpinned(&history), ["d"]);
    history.restore(removed);
    assert_eq!(history, before);

    let removed = history.clear(None, false);
    assert_eq!(pinned(&history), ["a", "b"]);
    assert_eq!(unpinned(&history), [""; 0]);
    history.restore(removed);
    assert_eq!(history, before);

    let removed = history.clear(Some(HISTORY), true);
    assert_eq!(removed.len(), 4);
    history.restore(removed);
    assert_eq!(history, before);
}

#[test]
fn what_was_copied_again_is_not_doubled_by_an_undo() {
    let (mut history, ids) = history(&["a", "b"]);
    let removed = history.remove(&[ids[0]]);
    history.add(entry("a", 9));
    history.restore(removed);
    assert_eq!(unpinned(&history), ["a", "b"]);
}

#[test]
fn entries_move_and_copy_between_tabs() {
    let (mut history, ids) = history(&["a", "b", "c"]);
    let work = history.add_tab(" Work ").unwrap();
    assert_eq!(history.tab(work).unwrap().name, "Work");
    history.put_in(&[ids[2], ids[1]], work, true).unwrap();
    assert_eq!(texts(&history.tab(work).unwrap().entries), ["c", "b"]);
    assert_eq!(unpinned(&history), ["c", "b", "a"]);
    assert_ne!(history.tab(work).unwrap().entries[0].id, ids[2]);

    history.put_in(&[ids[0], ids[1]], work, false).unwrap();
    assert_eq!(texts(&history.tab(work).unwrap().entries), ["a", "c", "b"]);
    assert_eq!(unpinned(&history), ["c"]);
    assert_eq!(history.tab_of(ids[0]), Some(work));

    // Back by its age.
    history.put_in(&[ids[0]], HISTORY, false).unwrap();
    assert_eq!(unpinned(&history), ["c", "a"]);
    let nowhere = history.put_in(&[ids[0]], TabId(99), false);
    assert!(matches!(nowhere, Err(ClipboardError::NoSuchTab)));
}

#[test]
fn tabs_have_names_of_their_own() {
    let mut history = History::default();
    let work = history.add_tab("Work").unwrap();
    assert!(history.add_tab("work").is_err());
    assert!(history.add_tab("  ").is_err());
    history.rename_tab(work, "WORK").unwrap();
    assert!(history.rename_tab(HISTORY, "x").is_err());
    assert!(history.remove_tab(HISTORY).is_err());
    history.remove_tab(work).unwrap();
    assert_eq!(history.tabs().len(), 1);
}

#[test]
fn using_an_entry_moves_it_to_the_top_of_the_default_history_only() {
    let (mut history, ids) = history(&["a", "b", "c"]);
    history.used(ids[0], 8);
    assert_eq!(unpinned(&history), ["a", "c", "b"]);
    let work = history.add_tab("Work").unwrap();
    history.put_in(&[ids[1], ids[2]], work, false).unwrap();
    history.used(ids[2], 9);
    assert_eq!(texts(&history.tab(work).unwrap().entries), ["b", "c"]);
}

#[test]
fn an_index_edited_by_hand_is_put_right() {
    let (mut broken, ids) = history(&["a", "b"]);
    broken.next = 0;
    let twice = broken.tabs[0].entries[0].clone();
    broken.tabs[0].pinned.push(twice);
    broken.tabs.insert(0, Tab::new(TabId(7), "Work"));
    broken.repair();
    assert_eq!(broken.tabs()[0].id, HISTORY);
    assert_eq!(unpinned(&broken), ["a"]);
    assert_eq!(pinned(&broken), ["b"]);
    assert!(broken.next > ids[1].0 && broken.next > 7);

    let mut empty = History {
        next: 0,
        tabs: Vec::new(),
    };
    empty.repair();
    assert_eq!(empty, History::default());
}

#[test]
fn an_entry_does_not_show_its_text_in_a_log() {
    let shown = format!("{:?}", entry("hunter2", 0));
    assert!(!shown.contains("hunter2"), "{shown}");
}

#[test]
fn many_entries_go_back_among_the_ones_that_came_meanwhile() {
    let (mut history, ids) = history(&["a", "b", "c", "d"]);
    let work = history.add_tab("Work").unwrap();
    history.put_in(&ids, work, true).unwrap();
    history.set_pinned(&ids[..3], true);
    let removed = history.remove(&[ids[0], ids[2], ids[3]]);
    history.move_pin(ids[1], 1);
    history.add(entry("new", 9));
    history.restore(removed);
    assert_eq!(pinned(&history), ["a", "b", "c"]);
    assert_eq!(unpinned(&history), ["new", "d"]);

    let of_tab: Vec<_> = history.tab(work).unwrap().entries[..2]
        .iter()
        .map(|entry| entry.id)
        .collect();
    let removed = history.remove(&of_tab);
    history.remove_tab(work).unwrap();
    history.restore(removed);
    assert_eq!(history.tabs()[0].len(), 5, "nothing is doubled");
}

/// With a look at every entry for each entry this takes minutes.
#[test]
fn a_long_history_is_changed_as_a_whole() {
    let mut history = History::default();
    let entries: Vec<_> = (0..50_000)
        .map(|at| entry(&format!("entry {at}"), at))
        .collect();
    assert_eq!(history.add_pinned(entries.clone()), 50_000);
    assert_eq!(history.add_pinned(entries), 0);
    let ids: Vec<_> = history.tabs()[0].all().map(|entry| entry.id).collect();
    let before = history.clone();
    let started = std::time::Instant::now();
    let removed = history.remove(&ids);
    assert!(history.tabs()[0].is_empty());
    history.restore(removed);
    assert_eq!(history, before);
    history.set_pinned(&ids, false);
    assert_eq!(history.tabs()[0].entries[0].text, "entry 49999");
    history.set_pinned(&ids, true);
    assert_eq!(history, before);
    let work = history.add_tab("Work").unwrap();
    history.put_in(&ids, work, false).unwrap();
    assert_eq!(history.tab(work).unwrap().len(), 50_000);
    assert_eq!(history.entries(&ids).len(), 50_000);
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
}

#[test]
fn imported_entries_join_the_ones_that_are_there() {
    let (mut history, ids) = history(&["a", "b"]);
    let mut noted = entry("b", 0);
    noted.note = "from the file".into();
    assert_eq!(
        history.add_pinned(vec![noted, entry("c", 0), entry("c", 0)]),
        2
    );
    assert_eq!(pinned(&history), ["b", "c"]);
    assert_eq!(unpinned(&history), ["a"]);
    let b = history.entry(ids[1]).unwrap();
    assert_eq!((b.note.as_str(), b.copied), ("from the file", 1));
}
