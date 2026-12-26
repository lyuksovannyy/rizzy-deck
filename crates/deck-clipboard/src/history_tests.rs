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
        secret: None,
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
    texts(history.entries())
}

fn pinned(history: &History) -> Vec<&str> {
    texts(history.pinned())
}

#[test]
fn the_newest_is_on_top_and_nothing_is_there_twice() {
    let (mut history, ids) = history(&["a", "b", "c"]);
    assert_eq!(unpinned(&history), ["c", "b", "a"]);
    let again = history.add(entry("a", 9));
    assert_eq!(again, ids[0]);
    assert_eq!(unpinned(&history), ["a", "c", "b"]);
    let top = &history.entries()[0];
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
    assert_eq!(history.entries()[0].copied, 100);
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
    history.set_pinned(&[ids[1]], true);
    let bytes = |bytes| Limits {
        bytes,
        ..Limits::default()
    };
    assert_eq!(history.trim(&bytes(16), 0), 0);
    assert_eq!(history.trim(&bytes(13), 0), 1);
    assert_eq!(unpinned(&history), ["dddd", "cccc"]);
    assert_eq!(history.trim(&bytes(1), 0), 1);
    assert_eq!(unpinned(&history), ["dddd"]);
    assert_eq!(pinned(&history), ["bbbb"]);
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

    let removed = history.clear(false);
    assert_eq!(pinned(&history), ["a", "b"]);
    assert_eq!(unpinned(&history), [""; 0]);
    history.restore(removed);
    assert_eq!(history, before);

    let removed = history.clear(true);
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
fn an_entry_does_not_show_its_text_in_a_log() {
    let shown = format!("{:?}", entry("hunter2", 0));
    assert!(!shown.contains("hunter2"), "{shown}");
}

#[test]
fn many_entries_go_back_among_the_ones_that_came_meanwhile() {
    let (mut history, ids) = history(&["a", "b", "c", "d"]);
    history.set_pinned(&ids[..3], true);
    let removed = history.remove(&[ids[0], ids[2], ids[3]]);
    history.move_pin(ids[1], 1);
    history.add(entry("new", 9));
    history.restore(removed);
    assert_eq!(pinned(&history), ["a", "b", "c"]);
    assert_eq!(unpinned(&history), ["new", "d"]);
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
    let ids: Vec<_> = history.all().map(|entry| entry.id).collect();
    let before = history.clone();
    let started = std::time::Instant::now();
    let removed = history.remove(&ids);
    assert_eq!(history.all().count(), 0);
    history.restore(removed);
    assert_eq!(history, before);
    history.set_pinned(&ids, false);
    assert_eq!(history.entries()[0].text, "entry 49999");
    history.set_pinned(&ids, true);
    assert_eq!(history, before);
    assert_eq!(history.by_ids(&ids).len(), 50_000);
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

#[test]
fn using_an_entry_moves_it_to_the_top_unless_it_is_pinned() {
    let (mut history, ids) = history(&["a", "b", "c", "d"]);
    history.used(ids[0], 8);
    assert_eq!(unpinned(&history), ["a", "d", "c", "b"]);
    history.set_pinned(&[ids[1], ids[2]], true);
    history.used(ids[2], 9);
    assert_eq!(pinned(&history), ["b", "c"]);
}

#[test]
fn an_index_edited_by_hand_is_put_right() {
    let (mut broken, ids) = history(&["a", "b"]);
    broken.next = 0;
    broken.pinned.push(broken.entries[0].clone());
    let saved = serde_json::to_string(&broken).unwrap();
    let history: History = serde_json::from_str(&saved).unwrap();
    assert_eq!(unpinned(&history), ["a"]);
    assert_eq!(pinned(&history), ["b"]);
    assert!(history.next > ids[1].0);
}

#[test]
fn what_is_no_history_is_not_taken_for_an_empty_one() {
    for text in [
        "{}",
        r#"{"next": 1}"#,
        r#"{"next": 1, "pinned": []}"#,
        r#"{"next": 1, "pinned": [], "entries": [], "tabs": []}"#,
        r#"{"next": 1, "tabs": [{"id": 0}]}"#,
    ] {
        assert!(serde_json::from_str::<History>(text).is_err(), "{text}");
    }
}

/// An index of version 1 with these tabs: their number, their pinned entries and the others.
fn tabbed(tabs: &[(u64, &[Entry], &[Entry])]) -> History {
    let mut next = 100;
    let mut entries = |list: &[Entry]| -> Vec<Entry> {
        let list = list.iter().cloned().map(|mut entry| {
            next += 1;
            entry.id = EntryId(next);
            entry
        });
        list.collect()
    };
    let tabs: Vec<_> = (tabs.iter())
        .map(|(id, pinned, others)| {
            serde_json::json!({
                "id": id,
                "name": format!("Tab {id}"),
                "pinned": entries(pinned),
                "entries": entries(others),
            })
        })
        .collect();
    let saved = serde_json::json!({ "next": 1, "tabs": tabs });
    serde_json::from_value(saved).unwrap()
}

#[test]
fn the_tabs_of_an_earlier_version_become_one_history() {
    let history = tabbed(&[
        // The default one need not be the first.
        (
            7,
            &[entry("work pin", 5)],
            &[entry("w1", 30), entry("w2", 12)],
        ),
        (0, &[entry("pin", 9)], &[entry("new", 40), entry("old", 10)]),
        (8, &[], &[entry("s", 20)]),
    ]);
    assert!(history.is_joined());
    assert_eq!(pinned(&history), ["pin", "work pin"]);
    assert_eq!(unpinned(&history), ["new", "w1", "s", "w2", "old"]);
    let times: Vec<_> = history.all().map(|entry| entry.copied).collect();
    assert_eq!(times, [9, 5, 40, 30, 20, 12, 10]);
    assert!(history.all().all(|entry| entry.id.0 < history.next));

    let alone = tabbed(&[(0, &[], &[entry("a", 1)])]);
    assert!(!alone.is_joined(), "nothing came from elsewhere");
}

#[test]
fn what_was_in_several_tabs_is_there_once_with_all_that_it_had() {
    let noted = |text: &str, copied, note: &str, mime: &str| Entry {
        note: note.into(),
        formats: vec![StoredFormat {
            mime: mime.into(),
            blob: None,
        }],
        copies: copied as u32,
        ..entry(text, copied)
    };
    let history = tabbed(&[
        (0, &[], &[noted("x", 5, "one", "a"), noted("y", 4, "", "a")]),
        (3, &[noted("x", 2, "", "b")], &[noted("y", 9, "why", "a")]),
        (
            4,
            &[],
            &[noted("x", 3, "two", "a"), noted("y", 1, "why", "a")],
        ),
    ]);
    assert_eq!(pinned(&history), ["x"], "pinned in one of them");
    assert_eq!(unpinned(&history), ["y"]);
    let (x, y) = (&history.pinned()[0], &history.entries()[0]);
    assert_eq!((x.note.as_str(), x.copied, x.copies), ("one\ntwo", 5, 5));
    assert_eq!((y.note.as_str(), y.copied, y.copies), ("why", 9, 9));
    let formats: Vec<_> = x
        .formats
        .iter()
        .map(|format| format.mime.as_str())
        .collect();
    assert_eq!(formats, ["b", "a"]);
}

#[test]
fn the_same_note_is_not_there_twice() {
    let joined = |notes: [&str; 3]| {
        let [a, b, c] = notes.map(|note| Entry {
            note: note.into(),
            ..entry("x", 1)
        });
        let history = tabbed(&[(0, &[], &[a]), (1, &[], &[b]), (2, &[], &[c])]);
        history.entries()[0].note.clone()
    };
    assert_eq!(joined(["a\nb", "a\nb", "a\nb"]), "a\nb");
    assert_eq!(joined(["a\nb", "b", ""]), "a\nb");
    assert_eq!(joined(["b", "a\nb", "c"]), "a\nb\nc");
    // The lines are there, but do not say the same.
    assert_eq!(joined(["a\nb\nc", "a\nc", ""]), "a\nb\nc\na\nc");
}

fn secret(text: &str, copied: u64) -> Entry {
    Entry {
        text: String::new(),
        text_size: 0,
        formats: Vec::new(),
        secret: Some(Secret::new(text)),
        ..entry(text, copied)
    }
}

#[test]
fn a_text_that_was_a_secret_once_stays_one() {
    let (mut history, _) = history(&["a"]);
    let id = history.add(secret("hunter2", 5));
    assert_eq!(history.add(entry("hunter2", 6)), id);
    let kept = history.entry(id).unwrap();
    assert!(kept.is_secret() && kept.text.is_empty() && kept.formats.is_empty());
    assert_eq!((kept.copied, kept.copies), (6, 2));

    // The other way around, a password manager says so later.
    let id = history.add(entry("letmein", 7));
    assert_eq!(history.add(secret("letmein", 8)), id);
    let kept = history.entry(id).unwrap();
    assert!(kept.is_secret() && kept.text.is_empty() && kept.formats.is_empty());
    // What the user pinned to have it at hand is not taken away.
    let id = history.add(entry("jane", 9));
    history.set_pinned(&[id], true);
    history.add(secret("jane", 10));
    let kept = history.entry(id).unwrap();
    assert_eq!((kept.text.as_str(), kept.is_secret()), ("jane", false));
    // Nor is a secret shown because it is in a file that is imported.
    history.add(secret("s3cret", 11));
    history.add_pinned(vec![entry("s3cret", 0)]);
    assert!(history.pinned().last().unwrap().is_secret());

    assert!(history.drop_secrets());
    assert!(!history.drop_secrets());
    assert_eq!(pinned(&history), ["jane"]);
}

#[test]
fn a_secret_tells_neither_its_text_nor_its_length() {
    let (short, long) = (secret("x", 0), secret("correct horse battery staple", 0));
    assert_eq!(short.size(), long.size());
    assert_eq!(short.masked(99), long.masked(99));
    assert!(short.has_text() && !short.is_editable() && !short.is_formatted());
    let shown = format!("{long:?} {:?}", long.secret);
    assert!(!shown.contains("horse"), "{shown}");
}
