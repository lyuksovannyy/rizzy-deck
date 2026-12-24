//! Fuzzy matching for the command palette.
//!
//! The query is split at white space and every word must match the candidate, in any order. A word
//! matches when its characters appear in the candidate in order; case and Latin, Greek and Cyrillic
//! accents are ignored. Among all ways a word can match, the best scoring one is used: characters
//! count more at the start, at word starts, at camelCase humps and in unbroken runs, and gaps and
//! leftover length cost a little.
//!
//! Only the first [`MAX_CANDIDATE_CHARS`] characters of a candidate are looked at.

use std::cell::RefCell;
use std::ops::Range;
use unicode_normalization::char::{decompose_canonical, is_combining_mark};

/// How many characters of a candidate are searched. It bounds the time and memory that one huge
/// candidate, such as a pasted document, can take; titles are far shorter.
pub const MAX_CANDIDATE_CHARS: usize = 1024;

const MATCH: i32 = 16;
const BONUS_START: i32 = 12;
const BONUS_WORD: i32 = 9;
const BONUS_CAMEL: i32 = 7;
const BONUS_RUN: i32 = 10;
const GAP_START: i32 = 3;
const GAP_NEXT: i32 = 1;
const MAX_LENGTH_PENALTY: i32 = 12;
const IMPOSSIBLE: i32 = i32::MIN / 2;

/// How well a candidate matched.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FuzzyMatch {
    /// Higher is better; 0 only for an empty query. Comparable between candidates of one query.
    pub score: i32,
    /// Byte offsets in the candidate of the characters that matched, ascending.
    pub indices: Vec<usize>,
}

impl FuzzyMatch {
    /// The matched characters as byte ranges with neighbors joined, for highlighting `candidate`
    /// (the same string that was matched).
    pub fn ranges(&self, candidate: &str) -> Vec<Range<usize>> {
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for &start in &self.indices {
            let Some(c) = candidate.get(start..).and_then(|rest| rest.chars().next()) else {
                continue;
            };
            let end = start + c.len_utf8();
            match ranges.last_mut() {
                Some(last) if last.end == start => last.end = end,
                _ => ranges.push(start..end),
            }
        }
        ranges
    }
}

/// An item [`rank`] kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked<T> {
    /// The item.
    pub item: T,
    /// Its position in the input.
    pub index: usize,
    /// How it matched.
    pub matched: FuzzyMatch,
}

/// A prepared query, for matching many candidates.
#[derive(Debug, Clone)]
pub struct FuzzyMatcher {
    words: Vec<Vec<char>>,
}

/// Buffers reused between candidates.
#[derive(Default)]
struct Scratch {
    text: Vec<Char>,
    /// Best score with the current query character matched at each position.
    row: Vec<i32>,
    previous: Vec<i32>,
    /// For each query character and position, where the query character before it matched.
    from: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Char {
    folded: char,
    offset: usize,
    bonus: i32,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
}

impl FuzzyMatcher {
    /// Prepares `query`.
    pub fn new(query: &str) -> Self {
        Self {
            words: query
                .split_whitespace()
                .map(|word| word.chars().filter_map(fold).collect::<Vec<_>>())
                .filter(|word| !word.is_empty())
                .collect(),
        }
    }

    /// Whether the query is empty, so that everything matches with score 0.
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Matches one candidate. Allocates only the indices of a match.
    pub fn matches(&self, candidate: &str) -> Option<FuzzyMatch> {
        if self.is_empty() {
            return Some(FuzzyMatch::default());
        }
        SCRATCH.with_borrow_mut(|scratch| {
            scratch.read(candidate);
            if !self.words.iter().all(|word| scratch.contains(word)) {
                return None;
            }
            let mut indices = Vec::with_capacity(self.words.iter().map(Vec::len).sum());
            let mut score = 0;
            for word in &self.words {
                score += scratch.align(word, &mut indices)?;
            }
            if self.words.len() > 1 {
                indices.sort_unstable();
                indices.dedup();
            }
            let leftover = scratch.text.len().saturating_sub(indices.len());
            let penalty = i32::try_from(leftover / 4)
                .map_or(MAX_LENGTH_PENALTY, |p| p.min(MAX_LENGTH_PENALTY));
            Some(FuzzyMatch {
                score: (score - penalty).max(1),
                indices,
            })
        })
    }
}

impl Scratch {
    fn read(&mut self, candidate: &str) {
        self.text.clear();
        let mut before: Option<char> = None;
        for (offset, c) in candidate.char_indices().take(MAX_CANDIDATE_CHARS) {
            let Some(folded) = fold(c) else { continue };
            let bonus = match before {
                None => BONUS_START,
                Some(p) if !p.is_alphanumeric() && c.is_alphanumeric() => BONUS_WORD,
                Some(p) if p.is_lowercase() && c.is_uppercase() => BONUS_CAMEL,
                Some(p) if !p.is_numeric() && c.is_numeric() => BONUS_CAMEL,
                _ => 0,
            };
            self.text.push(Char {
                folded,
                offset,
                bonus,
            });
            before = Some(c);
        }
    }

    /// Whether `word` is a subsequence: rejects most candidates cheaply.
    fn contains(&self, word: &[char]) -> bool {
        let mut text = self.text.iter();
        word.iter().all(|c| text.any(|t| t.folded == *c))
    }

    /// Finds the best alignment of `word`, appends its offsets and returns its score.
    fn align(&mut self, word: &[char], indices: &mut Vec<usize>) -> Option<i32> {
        let n = self.text.len();
        self.from.clear();
        self.from.resize(n * word.len(), 0);
        self.previous.clear();
        self.previous.resize(n, IMPOSSIBLE);
        self.row.clear();
        self.row.resize(n, IMPOSSIBLE);
        for (i, wanted) in word.iter().enumerate() {
            // The best end of the characters so far that leaves a gap before the current position.
            let (mut gap, mut gap_from) = (IMPOSSIBLE, 0);
            for (j, c) in self.text.iter().enumerate() {
                if i > 0 && j >= 2 {
                    let opened = self.previous[j - 2] - GAP_START;
                    if opened > gap - GAP_NEXT {
                        (gap, gap_from) = (opened, j - 2);
                    } else {
                        gap -= GAP_NEXT;
                    }
                }
                self.row[j] = IMPOSSIBLE;
                if c.folded != *wanted {
                    continue;
                }
                if i == 0 {
                    // The first character says the most about what the user means.
                    self.row[j] = MATCH + 2 * c.bonus;
                    continue;
                }
                let run = if j > 0 {
                    self.previous[j - 1] + BONUS_RUN + c.bonus / 2
                } else {
                    IMPOSSIBLE
                };
                let jump = gap + c.bonus;
                let (best, from) = if run >= jump {
                    (run, j.saturating_sub(1))
                } else {
                    (jump, gap_from)
                };
                if best > IMPOSSIBLE / 2 {
                    self.row[j] = best + MATCH;
                    self.from[i * n + j] = from as u32;
                }
            }
            std::mem::swap(&mut self.row, &mut self.previous);
        }
        // On a tie the earliest position wins.
        let (mut at, score) = self
            .previous
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, score)| *score > IMPOSSIBLE / 2)
            .reduce(|best, next| if next.1 > best.1 { next } else { best })?;
        let start = indices.len();
        for i in (0..word.len()).rev() {
            indices.push(self.text[at].offset);
            at = self.from[i * n + at] as usize;
        }
        indices[start..].reverse();
        Some(score)
    }
}

/// The character compared for `c`: lowercase without accents. `None` for a combining accent.
fn fold(c: char) -> Option<char> {
    if c.is_ascii() {
        return Some(c.to_ascii_lowercase());
    }
    if is_accent(c) {
        return None;
    }
    // Only accents are stripped: other scripts use decomposition for parts that matter.
    let (mut base, mut stripped) = (c, true);
    let mut first = true;
    decompose_canonical(c, |part| {
        if first {
            base = part;
            first = false;
        } else {
            stripped &= is_accent(part);
        }
    });
    let base = if stripped { base } else { c };
    let lower = base.to_lowercase().next().unwrap_or(base);
    // Letters that look accented but do not decompose.
    Some(match lower {
        'ø' => 'o',
        'ł' => 'l',
        'đ' | 'ð' => 'd',
        'ħ' => 'h',
        'ŧ' => 't',
        'ı' => 'i',
        'ß' => 's',
        'ς' => 'σ',
        other => other,
    })
}

fn is_accent(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}') && is_combining_mark(c)
}

/// Matches `candidate` against `query`, or returns `None` when a word of the query is not in it.
///
/// An empty query matches everything with score 0. For many candidates use [`rank`] or
/// [`FuzzyMatcher`], which prepare the query once.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    FuzzyMatcher::new(query).matches(candidate)
}

/// Keeps the items whose key matches `query`, best first. Items with equal scores keep their
/// input order, so an empty query returns everything unchanged.
pub fn rank<T, F>(query: &str, items: impl IntoIterator<Item = T>, key: F) -> Vec<Ranked<T>>
where
    F: for<'a> Fn(&'a T) -> &'a str,
{
    let matcher = FuzzyMatcher::new(query);
    let mut ranked: Vec<_> = items
        .into_iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let matched = matcher.matches(key(&item))?;
            Some(Ranked {
                item,
                index,
                matched,
            })
        })
        .collect();
    ranked.sort_by_key(|ranked| std::cmp::Reverse(ranked.matched.score));
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best<'a>(query: &str, items: &[&'a str]) -> Vec<&'a str> {
        rank(query, items.iter().copied(), |s| s)
            .into_iter()
            .map(|r| r.item)
            .collect()
    }

    fn matched(query: &str, candidate: &str) -> String {
        let m = fuzzy_match(query, candidate).unwrap_or_else(|| panic!("{query:?}"));
        let ranges = m.ranges(candidate);
        ranges
            .into_iter()
            .map(|r| &candidate[r])
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn an_empty_query_keeps_everything_in_order() {
        assert_eq!(fuzzy_match("", "x"), Some(FuzzyMatch::default()));
        assert_eq!(fuzzy_match(" \t", ""), Some(FuzzyMatch::default()));
        assert_eq!(best("", &["b", "a", "c"]), ["b", "a", "c"]);
    }

    #[test]
    fn only_subsequences_match() {
        assert!(fuzzy_match("abc", "aXbXc").is_some());
        assert!(fuzzy_match("acb", "abc").is_none());
        assert!(fuzzy_match("aa", "a").is_none());
        assert!(fuzzy_match("a", "").is_none());
        assert!(fuzzy_match("abcd", "abc").is_none());
    }

    #[test]
    fn case_and_accents_do_not_matter() {
        assert_eq!(matched("resume", "Résumé"), "Résumé");
        assert_eq!(matched("RÉSUMÉ", "resume"), "resume");
        assert_eq!(matched("lodz", "Łódź"), "Łódź");
        assert_eq!(matched("їжа", "Їжа"), "Їжа");
        // The accent as a separate character, in the candidate and in the query.
        assert_eq!(matched("cafe", "Cafe\u{301} x"), "Cafe");
        assert!(fuzzy_match("cafe\u{301}", "café").is_some());
    }

    #[test]
    fn scripts_without_accents_are_left_alone() {
        assert!(fuzzy_match("한", "하").is_none());
        assert!(fuzzy_match("が", "か").is_none());
        assert_eq!(matched("設定", "音声設定"), "設定");
    }

    #[test]
    fn indices_are_byte_offsets() {
        let m = fuzzy_match("bd", "éb→d").unwrap();
        assert_eq!(m.indices, [2, 6]);
        assert_eq!(m.ranges("éb→d"), [2..3, 6..7]);
        assert!(m.ranges("é").is_empty(), "another string must not panic");
    }

    #[test]
    fn the_best_alignment_wins_over_the_first() {
        assert_eq!(matched("rec", "Direct Recorder"), "Rec");
        assert_eq!(matched("fb", "foo fab FooBar"), "F|B");
        assert_eq!(matched("vol", "Vivid old Volume"), "Vol");
        assert_eq!(matched("a", "banana"), "a");
        assert_eq!(fuzzy_match("a", "banana").unwrap().indices, [1]);
    }

    #[test]
    fn ranking_prefers_what_people_mean() {
        assert_eq!(
            best("set", &["Reset", "Sunset", "Settings"])[0],
            "Settings",
            "prefix"
        );
        assert_eq!(
            best("tr", &["Starter", "Go To Recorder"])[0],
            "Go To Recorder",
            "word starts"
        );
        assert_eq!(best("ob", &["foobar", "fooBar"])[0], "fooBar", "camelCase");
        assert_eq!(best("cam", &["xcxaxm", "xxxcam"])[0], "xxxcam", "runs");
        assert_eq!(
            best("mix", &["Mixer settings", "Mixer"])[0],
            "Mixer",
            "length"
        );
        assert_eq!(best("abc", &["a....bc", "a..bc"])[0], "a..bc", "gaps");
        assert_eq!(
            best("audio_in", &["audio in", "audio_in"]),
            ["audio_in"],
            "separators in the query are literal"
        );
    }

    #[test]
    fn every_word_must_match_in_any_order() {
        assert_eq!(matched("rec tog", "Toggle Recorder"), "Tog|Rec");
        assert!(fuzzy_match("rec foo", "Toggle Recorder").is_none());
        // Two words may share characters without reporting them twice.
        let m = fuzzy_match("rec re", "Record").unwrap();
        assert_eq!(m.indices, [0, 1, 2]);
    }

    #[test]
    fn equal_scores_keep_the_input_order() {
        let ranked = rank("a", ["a1", "a2", "a3"], |s| s);
        assert_eq!(
            ranked.iter().map(|r| r.index).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert!(ranked.iter().all(|r| r.matched.score > 0));
    }

    #[test]
    fn scores_stay_positive_for_terrible_matches() {
        let far = format!("x{}a{}b", "-".repeat(400), "-".repeat(400));
        let m = fuzzy_match("ab", &far).unwrap();
        assert_eq!(m.score, 1);
        assert_eq!(m.indices, [401, 802]);
    }

    #[test]
    fn huge_candidates_are_searched_only_at_the_start() {
        let text = format!("needle{}tail", "-".repeat(2_000_000));
        assert_eq!(matched("needle", &text), "needle");
        assert!(fuzzy_match("tail", &text).is_none());
        let word = "-".repeat(200);
        assert!(fuzzy_match(&word, &text).is_some());
        SCRATCH.with_borrow(|scratch| {
            assert!(scratch.text.capacity() <= 2 * MAX_CANDIDATE_CHARS);
            assert!(scratch.from.capacity() <= 2 * MAX_CANDIDATE_CHARS * word.len());
        });
    }

    /// The dynamic program against trying every alignment.
    #[test]
    fn alignment_is_optimal() {
        fn score(text: &[Char], at: &[usize]) -> i32 {
            let mut total = MATCH + 2 * text[at[0]].bonus;
            for pair in at.windows(2) {
                let bonus = text[pair[1]].bonus;
                total += MATCH
                    + match (pair[1] - pair[0] - 1) as i32 {
                        0 => BONUS_RUN + bonus / 2,
                        gap => bonus - GAP_START - (gap - 1) * GAP_NEXT,
                    };
            }
            total
        }
        for text in ["aBab-ab a", "a-b-aBaab", "bbaab aBa", "aaaa Aab bA"] {
            let mut scratch = Scratch::default();
            scratch.read(text);
            let word: Vec<char> = "aab".chars().collect();
            let n = scratch.text.len();
            let mut expected = IMPOSSIBLE;
            for i in 0..n {
                for j in i + 1..n {
                    for k in j + 1..n {
                        let at = [i, j, k];
                        if at
                            .iter()
                            .zip(&word)
                            .all(|(p, c)| scratch.text[*p].folded == *c)
                        {
                            expected = expected.max(score(&scratch.text, &at));
                        }
                    }
                }
            }
            let mut indices = Vec::new();
            assert_eq!(scratch.align(&word, &mut indices), Some(expected), "{text}");
            assert_eq!(score(&scratch.text, &indices), expected, "ASCII offsets");
        }
    }

    #[test]
    fn twenty_thousand_candidates_are_fast() {
        let items: Vec<String> = (0..20_000)
            .map(|i| format!("Recorder: Toggle Scene Source {i} (Übersicht)"))
            .collect();
        let start = std::time::Instant::now();
        let ranked = rank("rec tog 19", &items, |s| s.as_str());
        let elapsed = start.elapsed();
        println!("20 000 candidates: {elapsed:?}, {} matched", ranked.len());
        assert!(ranked[0].item.contains("19"));
        // Far above the real cost (see the printed time), so that a busy machine and an
        // unoptimized build pass, while an accidentally quadratic matcher does not.
        assert!(elapsed.as_millis() < 3000, "{elapsed:?}");
    }
}
