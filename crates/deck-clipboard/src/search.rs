//! Finding entries as the user types.

use crate::history::{Entry, Tab};
use crate::kind::Kind;
use deck_core::fuzzy::FuzzyMatcher;
use std::ops::Range;
use std::sync::Arc;

/// How much of a text is matched loosely, letter by letter. In a longer one nearly any letters come
/// one after another somewhere, so beyond this the words have to be there as typed.
const LOOSE: usize = 160;

/// What a match in the note is worth more than one in the text: the user wrote it to find it.
const NOTE: i32 = 40;

/// What the words as typed are worth more than their letters somewhere.
const EXACT: i32 = 1000;

/// What to look for.
#[derive(Debug, Clone, Default)]
pub struct Search {
    /// What was typed.
    pub query: String,
    /// Only entries of this kind.
    pub kind: Option<Kind>,
}

/// A prepared [`Search`].
struct Prepared<'a> {
    matcher: FuzzyMatcher,
    words: Vec<String>,
    kind: Option<Kind>,
    query: &'a str,
}

impl Search {
    /// The entries that match. Without a query they keep their order; with one the best are first,
    /// and the pinned ones still come before the others.
    pub fn run(&self, tab: &Tab) -> Found {
        let prepared = Prepared {
            matcher: FuzzyMatcher::new(&self.query),
            words: self
                .query
                .split_whitespace()
                .map(str::to_lowercase)
                .collect(),
            kind: self.kind,
            query: self.query.trim(),
        };
        Found {
            pinned: prepared.list(&tab.pinned),
            entries: prepared.list(&tab.entries),
        }
    }
}

/// The result of a [`Search`].
#[derive(Debug, Clone, Default)]
pub struct Found {
    /// The pinned entries.
    pub pinned: Vec<Arc<Entry>>,
    /// The others.
    pub entries: Vec<Arc<Entry>>,
}

impl Prepared<'_> {
    fn list(&self, entries: &[Arc<Entry>]) -> Vec<Arc<Entry>> {
        let of_kind = entries
            .iter()
            .filter(|entry| self.kind.is_none_or(|kind| entry.kind == kind));
        if self.query.is_empty() {
            return of_kind.cloned().collect();
        }
        let mut found: Vec<(i32, &Arc<Entry>)> = of_kind
            .filter_map(|entry| Some((self.score(entry)?, entry)))
            .collect();
        // Stable, so that of two that match as well the newer one is first.
        found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        found.into_iter().map(|(_, entry)| entry.clone()).collect()
    }

    fn score(&self, entry: &Entry) -> Option<i32> {
        let mut best: Option<i32> = None;
        let mut offer = |score: i32| best = best.max(Some(score));
        if self.words.iter().all(|word| contains(&entry.text, word)) {
            offer(EXACT);
        }
        let start = start_of(&entry.text, LOOSE);
        if let Some(found) = self.matcher.matches(start) {
            offer(found.score);
        }
        if !entry.note.is_empty()
            && let Some(found) = self.matcher.matches(&entry.note)
        {
            let exact = self.words.iter().all(|word| contains(&entry.note, word));
            offer(found.score + NOTE + if exact { EXACT } else { 0 });
        }
        if let Some(app) = &entry.app
            && let Some(found) = self.matcher.matches(app)
        {
            offer(found.score);
        }
        // "firefox invoice": every word has to be somewhere.
        if best.is_some() || self.words.len() < 2 {
            return best;
        }
        let app = entry.app.as_deref().unwrap_or_default();
        let is_somewhere = |word: &String| {
            contains(&entry.text, word) || contains(&entry.note, word) || contains(app, word)
        };
        self.words.iter().all(is_somewhere).then_some(1)
    }
}

/// The first bytes of a text, up to the last whole character.
pub(crate) fn start_of(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes)]
}

/// Whether the text contains the word, which is in small letters, in any case.
fn contains(text: &str, word: &str) -> bool {
    find(text, word).is_some()
}

fn find(text: &str, word: &str) -> Option<Range<usize>> {
    if word.is_ascii() {
        // Nearly always so, and without a copy of the text.
        let (text, word) = (text.as_bytes(), word.as_bytes());
        let first = *word.first()?;
        let upper = first.to_ascii_uppercase();
        let last = text.len().checked_sub(word.len())?;
        let at = (0..=last).find(|at| {
            (text[*at] == first || text[*at] == upper)
                && text[*at..*at + word.len()].eq_ignore_ascii_case(word)
        })?;
        return Some(at..at + word.len());
    }
    let mut chars = text.char_indices();
    loop {
        let rest = chars.as_str();
        let at = text.len() - rest.len();
        let mut left = word.chars();
        let mut end = at;
        let mut whole = true;
        'word: for c in rest.chars() {
            for lower in c.to_lowercase() {
                match left.next() {
                    Some(expected) if expected == lower => {}
                    Some(_) => {
                        whole = false;
                        break 'word;
                    }
                    None => break 'word,
                }
            }
            end += c.len_utf8();
            if left.as_str().is_empty() {
                break;
            }
        }
        if whole && left.as_str().is_empty() {
            return Some(at..end);
        }
        chars.next()?;
    }
}

/// The parts of a shown text to highlight for a query: its words where they are as typed, or else
/// the letters that match.
pub fn highlight(query: &str, shown: &str) -> Vec<Range<usize>> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let exact: Vec<_> = words.iter().filter_map(|word| find(shown, word)).collect();
    if exact.len() < words.len() {
        let start = start_of(shown, LOOSE);
        return FuzzyMatcher::new(query)
            .matches(start)
            .map(|found| found.ranges(start))
            .unwrap_or(exact);
    }
    let mut ranges = exact;
    ranges.sort_by_key(|range| range.start);
    // Words may overlap: "foo oo".
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{EntryId, HISTORY};

    fn entry(id: u64, text: &str, note: &str, app: Option<&str>) -> Arc<Entry> {
        Arc::new(Entry {
            id: EntryId(id),
            kind: Kind::of_text(text),
            text: text.into(),
            text_size: text.len() as u64,
            formats: Vec::new(),
            digest: String::new(),
            app: app.map(Into::into),
            note: note.into(),
            copied: 0,
            copies: 1,
            picture: None,
            color: None,
        })
    }

    fn tab() -> Tab {
        let long = format!("{} The Needle in it", "straw ".repeat(100));
        Tab {
            id: HISTORY,
            name: "History".into(),
            pinned: vec![entry(1, "git push --force", "", Some("Konsole"))],
            entries: vec![
                entry(2, "https://example.com/pull/7", "", Some("Firefox")),
                entry(3, &long, "", None),
                entry(4, "12345", "Invoice number", Some("Firefox")),
                entry(5, "#ff0000", "", None),
                entry(6, "Größe ÜBER alles", "", None),
                entry(7, "gone pushing daisies", "", None),
            ],
        }
    }

    fn found(query: &str, kind: Option<Kind>) -> (Vec<u64>, Vec<u64>) {
        let query = query.to_owned();
        let found = Search { query, kind }.run(&tab());
        let ids = |list: Vec<Arc<Entry>>| list.iter().map(|entry| entry.id.0).collect();
        (ids(found.pinned), ids(found.entries))
    }

    #[test]
    fn without_a_query_the_order_stays() {
        assert_eq!(found("  ", None), (vec![1], vec![2, 3, 4, 5, 6, 7]));
        assert_eq!(found("", Some(Kind::Link)), (vec![], vec![2]));
        assert_eq!(found("", Some(Kind::Color)), (vec![], vec![5]));
    }

    #[test]
    fn texts_notes_and_applications_are_searched() {
        assert_eq!(found("gpush", None), (vec![1], vec![7]));
        assert_eq!(found("needle", None).1, [3]);
        assert_eq!(found("invoice", None).1, [4]);
        assert_eq!(found("konsole", None).0, [1]);
        assert_eq!(found("firefox", Some(Kind::Text)).1, [4]);
        assert_eq!(found("firefox pull", None).1, [2]);
        assert_eq!(found("über grösse", None).1, [] as [u64; 0]);
        assert_eq!(
            found("über", None).1,
            [6, 4],
            "as typed before \"n-u-m-ber\""
        );
    }

    #[test]
    fn letters_far_apart_in_a_long_text_do_not_match() {
        // "s…w…e…d…i…t" is in the long one, in this order.
        assert_eq!(found("swedit", None).1, [] as [u64; 0]);
    }

    #[test]
    fn matches_are_highlighted_where_they_are() {
        let text = "Größe ÜBER alles";
        let shown = |query| -> Vec<&str> {
            let ranges = highlight(query, text).into_iter();
            ranges.map(|range| &text[range]).collect()
        };
        assert_eq!(shown("über"), ["ÜBER"]);
        assert_eq!(shown("ALLES größe"), ["Größe", "alles"]);
        assert_eq!(shown("all lles"), ["alles"]);
        assert_eq!(shown(""), [""; 0]);
        assert_eq!(shown("xyz"), [""; 0]);
    }
}
