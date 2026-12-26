//! Finding entries as the user types.

use crate::engine::Snapshot;
use crate::history::Entry;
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
    /// The entries that match. Of a [secret](Entry::secret) only the note and the application are
    /// looked at. Without a query they keep their order; with one the best are first,
    /// and the pinned ones still come before the others.
    pub fn run(&self, history: &Snapshot) -> Found {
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
            pinned: prepared.list(&history.pinned),
            entries: prepared.list(&history.entries),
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
        if let Some((score, _)) = loose(&self.matcher, &entry.text) {
            offer(score);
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

/// Finds the letters of a query in a text one after another, with their places, but only where every
/// run of them starts a word, and with no word in between: "gpush" finds "git push", "ana" does not
/// find "final version", and "ssh" does not find "serde/trait.Serialize.html".
fn loose(matcher: &FuzzyMatcher, text: &str) -> Option<(i32, Vec<Range<usize>>)> {
    let start = start_of(text, LOOSE);
    let found = matcher.matches(start)?;
    let ranges = found.ranges(start);
    let starts_word = |at: usize| {
        let before = start[..at].chars().next_back();
        let Some(first) = start[at..].chars().next().filter(|c| c.is_alphanumeric()) else {
            return false;
        };
        before.is_none_or(|before| {
            !before.is_alphanumeric() || (before.is_lowercase() && first.is_uppercase())
        })
    };
    let skips_word = |pair: &[Range<usize>]| {
        let between = pair[0].end..pair[1].start;
        (start[between.clone()].char_indices()).any(|(at, _)| starts_word(between.start + at))
    };
    let is_meant =
        ranges.iter().all(|range| starts_word(range.start)) && !ranges.windows(2).any(skips_word);
    is_meant.then_some((found.score, ranges))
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

fn words_of(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// Joins ranges that touch or overlap, as those of "foo oo" do.
fn joined(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|range| range.start);
    let mut joined: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match joined.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => joined.push(range),
        }
    }
    joined
}

/// The parts of a text to highlight for a query: its words where they are as typed, or else the
/// letters that match.
pub fn highlight(query: &str, shown: &str) -> Vec<Range<usize>> {
    let words = words_of(query);
    let exact: Vec<_> = words.iter().filter_map(|word| find(shown, word)).collect();
    if exact.len() < words.len()
        && let Some((_, ranges)) = loose(&FuzzyMatcher::new(query), shown)
    {
        return ranges;
    }
    joined(exact)
}

/// [`highlight`] for a note, whose letters match wherever they are.
pub fn highlight_note(query: &str, note: &str) -> Vec<Range<usize>> {
    let ranges = highlight(query, note);
    if !ranges.is_empty() || query.trim().is_empty() {
        return ranges;
    }
    let found = FuzzyMatcher::new(query).matches(note);
    found.map(|found| found.ranges(note)).unwrap_or_default()
}

/// Every place in a text that a query found, the first `most` of each word.
pub fn occurrences(query: &str, text: &str, most: usize) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for word in words_of(query) {
        let mut from = 0;
        for _ in 0..most {
            let Some(found) = find(&text[from..], &word) else {
                break;
            };
            ranges.push(from + found.start..from + found.end);
            from += found.end;
        }
    }
    match ranges.is_empty() {
        true => highlight(query, text),
        false => joined(ranges),
    }
}

/// How many characters of a line [`excerpt`] shows before what was found.
const CONTEXT: usize = 16;
/// How many characters it shows in all.
const EXCERPT: usize = 160;

/// The line of a text in which a query was found as typed, with some words around it, and the parts
/// to highlight. `None` if it is not in the text as typed.
pub fn excerpt(query: &str, text: &str) -> Option<(String, Vec<Range<usize>>)> {
    let words = words_of(query);
    let first = words.iter().filter_map(|word| find(text, word));
    let first = first.min_by_key(|range| range.start)?;
    let line_start = text[..first.start].rfind('\n').map_or(0, |at| at + 1);
    let before: Vec<(usize, char)> = text[line_start..first.start].char_indices().collect();
    let cut = before.len().saturating_sub(CONTEXT);
    // From the start of a word, if one is near.
    let word = (cut..before.len()).find(|at| *at == 0 || before[*at - 1].1.is_whitespace());
    let cut = word.unwrap_or(cut);
    let start = line_start + before.get(cut).map_or(0, |(at, _)| *at);
    let line = text[start..].lines().next().unwrap_or_default();
    let mut shown = if cut > 0 { "\u{2026}" } else { "" }.to_owned();
    let mut count = 0;
    for word in line.split_whitespace() {
        if count > 0 {
            shown.push(' ');
        }
        shown.extend(word.chars().take(EXCERPT - count));
        count += word.chars().count() + 1;
        if count >= EXCERPT {
            shown.push('\u{2026}');
            break;
        }
    }
    let ranges = words.iter().filter_map(|word| find(&shown, word)).collect();
    Some((shown, joined(ranges)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::EntryId;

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
            secret: None,
        })
    }

    fn history() -> Snapshot {
        let long = format!("{} The Needle in it", "straw ".repeat(100));
        Snapshot {
            revision: 0,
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
        let found = Search { query, kind }.run(&history());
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
    fn letters_inside_of_words_do_not_match() {
        let texts = [
            "Quarterly report, final version",
            "git rebase --interactive main",
            "fn main() { let needed = 1; }",
            "abcdefghijklmnopqrstuvwxyz",
        ];
        let entries = texts.iter().zip(1..);
        let history = Snapshot {
            entries: entries
                .map(|(text, id)| entry(id, text, "", None))
                .collect(),
            pinned: Vec::new(),
            ..history()
        };
        let count = |query: &str| {
            let query = query.to_owned();
            Search { query, kind: None }.run(&history).entries.len()
        };
        assert_eq!(count("ana"), 0);
        assert_eq!(count("needle"), 0);
        assert_eq!(count("grebase"), 1);
        assert_eq!(count("qrf"), 1);
        assert_eq!(count("qfv"), 0, "\"report\" is in between");
        assert_eq!(highlight("ana", texts[0]), []);
        assert_eq!(highlight_note("qry", "Quarterly").len(), 3);
    }

    #[test]
    fn a_hit_far_into_a_text_is_shown_with_its_line() {
        let text = format!(
            "first line\n{}\n  the    Needle is here\nlast",
            "straw\n".repeat(400)
        );
        let (shown, ranges) = excerpt("needle", &text).unwrap();
        assert_eq!(shown, "the Needle is here");
        assert_eq!(&shown[ranges[0].clone()], "Needle");
        let long = format!(
            "{} ünd the needle {}",
            "word ".repeat(50),
            "word ".repeat(50)
        );
        let (shown, ranges) = excerpt("needle", &long).unwrap();
        assert!(shown.starts_with('…') && shown.ends_with('…'), "{shown}");
        assert!(shown.chars().count() < 170);
        assert_eq!(&shown[ranges[0].clone()], "needle");
        assert_eq!(excerpt("hay", &text), None);
        assert_eq!(excerpt("", &text), None);
        assert_eq!(occurrences("straw", &text, 100).len(), 100);
        assert_eq!(occurrences("ünd word", &long, 3).len(), 4);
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

    #[test]
    fn letters_are_not_picked_from_all_over_a_text() {
        let link = "https://docs.rs/serde/latest/serde/trait.Serialize.html";
        assert!(highlight("ssh", link).is_empty());
        assert_eq!(highlight("gpo", "git push origin").len(), 3);
        assert!(highlight("gorigin", "git push origin").is_empty());
        assert_eq!(highlight("readfi", "readFile").len(), 1);
    }
}
