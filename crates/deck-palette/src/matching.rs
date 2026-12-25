//! Matching a query against the texts of a row.
//!
//! [`deck_core::fuzzy`] scores one word against one text, with numbers that grow with the word. Here
//! every word of the query may match the title or any other field, and the result is put on a common
//! scale: 100 for a title that contains the words as typed. That makes rows of different providers
//! comparable, and lets usage add a fixed number of points.

use deck_core::fuzzy::FuzzyMatcher;
use std::ops::Range;

/// The least fraction of a perfect score a word needs in the title. Characters that each stand alone
/// in the middle of words reach about half, and such a match means nothing.
const MIN_TITLE: f64 = 0.6;
/// The same for other fields: about the start of a word. Nobody sees why they matched, so anything
/// looser would look like a mistake.
const MIN_FIELD: f64 = 0.85;
const PREFIX_BONUS: f64 = 5.0;
const EXACT_BONUS: f64 = 10.0;

/// A text next to the title to find a row by.
#[derive(Debug, Clone, Copy)]
pub struct Field<'a> {
    /// The text.
    pub text: &'a str,
    /// What a match in it is worth next to one in the title, from 0 to 1.
    pub weight: f64,
}

impl<'a> Field<'a> {
    /// A field.
    pub fn new(text: &'a str, weight: f64) -> Self {
        Self { text, weight }
    }
}

/// How a row matched.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Matched {
    /// 0 for an empty query, up to about 115.
    pub score: f64,
    /// The byte ranges of the title that matched.
    pub title_matches: Vec<Range<usize>>,
}

/// A query prepared for matching many rows.
#[derive(Debug, Clone)]
pub struct TextMatcher {
    lower: String,
    words: Vec<Word>,
    /// Whether the query has something that no text can match.
    hopeless: bool,
}

#[derive(Debug, Clone)]
struct Word {
    matcher: FuzzyMatcher,
    /// The score of the word against itself.
    perfect: f64,
    /// Its length: longer words say more.
    weight: f64,
}

impl TextMatcher {
    /// Prepares `query`.
    pub fn new(query: &str) -> Self {
        let lower = query.trim().to_lowercase();
        let mut words = Vec::new();
        let mut hopeless = false;
        for word in query.split_whitespace() {
            let matcher = FuzzyMatcher::new(word);
            // Nothing but accents, which are ignored.
            if matcher.is_empty() {
                continue;
            }
            // A word longer than what the matcher reads of a text does not even match itself.
            let Some(itself) = matcher.matches(word) else {
                hopeless = true;
                break;
            };
            words.push(Word {
                matcher,
                perfect: f64::from(itself.score),
                weight: word.chars().count() as f64,
            });
        }
        hopeless |= words.is_empty() && !lower.is_empty();
        Self {
            lower,
            words,
            hopeless,
        }
    }

    /// Whether the query is empty, so that everything matches.
    pub fn is_empty(&self) -> bool {
        self.words.is_empty() && !self.hopeless
    }

    /// Matches a row, or returns `None` when a word of the query is in none of its texts.
    pub fn matches(&self, title: &str, fields: &[Field<'_>]) -> Option<Matched> {
        if self.is_empty() {
            return Some(Matched::default());
        }
        if self.hopeless {
            return None;
        }
        let mut indices = Vec::new();
        let (mut total, mut weights) = (0.0, 0.0);
        for word in &self.words {
            let mut best = 0.0;
            if let Some(found) = word.matcher.matches(title) {
                let quality = (f64::from(found.score) / word.perfect).min(1.0);
                if quality >= MIN_TITLE {
                    best = quality;
                    indices.extend(found.indices);
                }
            }
            for field in fields {
                if best >= field.weight {
                    continue;
                }
                let Some(found) = word.matcher.matches(field.text) else {
                    continue;
                };
                // Being long is no fault of a description, so what the matcher takes off for the rest
                // of the text (a point for every four characters, up to twelve) is given back.
                let rest = field
                    .text
                    .chars()
                    .count()
                    .saturating_sub(found.indices.len());
                let score = f64::from(found.score) + (rest / 4).min(12) as f64;
                let quality = (score / word.perfect).min(1.0);
                if quality >= MIN_FIELD {
                    best = f64::max(best, quality * field.weight);
                }
            }
            if best <= 0.0 {
                return None;
            }
            total += best * word.weight;
            weights += word.weight;
        }
        let mut score = 100.0 * total / weights;
        let title_lower = title.to_lowercase();
        if title_lower.starts_with(&self.lower) {
            score += PREFIX_BONUS;
            if title_lower.len() == self.lower.len() {
                score += EXACT_BONUS;
            }
        }
        indices.sort_unstable();
        indices.dedup();
        let title_matches = deck_core::fuzzy::FuzzyMatch { score: 0, indices }.ranges(title);
        Some(Matched {
            score,
            title_matches,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(query: &str, title: &str, fields: &[&str]) -> Option<f64> {
        let fields: Vec<_> = fields.iter().map(|text| Field::new(text, 0.8)).collect();
        TextMatcher::new(query)
            .matches(title, &fields)
            .map(|m| m.score)
    }

    #[test]
    fn better_titles_score_higher() {
        let exact = score("firefox", "Firefox", &[]).unwrap();
        let prefix = score("fire", "Firefox", &[]).unwrap();
        let initials = score("vsc", "Visual Studio Code", &[]).unwrap();
        let keyword = score("browser", "Firefox", &["browser"]).unwrap();
        assert!(exact > prefix, "{exact} {prefix}");
        assert!(prefix > initials, "{prefix} {initials}");
        assert!(exact > keyword, "{exact} {keyword}");
        assert!((60.0..=120.0).contains(&initials), "{initials}");
        assert!(score("ps", "Photoshop", &[]).is_some());
        assert!(score("chrm", "Google Chrome", &[]).is_some());
    }

    #[test]
    fn words_may_match_different_fields() {
        assert!(score("gimp image", "GIMP", &["image editor"]).is_some());
        assert!(score("gimp video", "GIMP", &["image editor"]).is_none());
        let long = "Keep running in the tray when the window is closed, and start there as well.";
        assert!(score("tra", "Close", &[long]).is_some());
    }

    #[test]
    fn strewn_characters_do_not_match() {
        assert_eq!(score("rust", "Bring up a list", &[]), None);
        assert_eq!(score("e", "Settings", &[]), None);
        assert_eq!(score("doc", "Files", &["order of clubs"]), None);
        assert_eq!(score("term", "Discord", &["Internet Messenger"]), None);
    }

    #[test]
    fn matches_are_highlighted() {
        let matched = TextMatcher::new("code vis")
            .matches("Visual Studio Code", &[])
            .unwrap();
        assert_eq!(matched.title_matches, [0..3, 14..18]);
    }

    #[test]
    fn an_empty_query_matches_with_zero() {
        assert_eq!(score("  ", "Anything", &[]), Some(0.0));
    }

    #[test]
    fn a_huge_word_matches_nothing() {
        let huge = "x".repeat(deck_core::fuzzy::MAX_CANDIDATE_CHARS + 1);
        assert!(!TextMatcher::new(&huge).is_empty());
        assert_eq!(score(&huge, "Anything", &["x"]), None);
        assert_eq!(score(&huge, &huge, &[]), None);
        assert_eq!(score(&format!("any {huge}"), "Anything", &[]), None);
        assert_eq!(score("\u{301}", "Anything", &[]), None);
        assert!(score("any \u{301}", "Anything", &[]).is_some());
    }
}
