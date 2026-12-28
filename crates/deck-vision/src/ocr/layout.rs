//! From words to lines to text.

use crate::Area;
use std::fmt;
use std::ops::Range;

/// A word that was read.
#[derive(Clone, PartialEq)]
pub struct Word {
    /// What it says.
    pub text: String,
    /// Where it is in the picture.
    pub area: Area,
    /// How sure the engine is, from 0 to 100. Below 60 it is often wrong. `None` if it does not say.
    pub confidence: Option<f32>,
}

impl Word {
    /// Whether it is likely enough to be wrong that a person should look at it.
    pub fn is_doubtful(&self) -> bool {
        self.confidence.is_some_and(|confidence| confidence < 60.0)
    }
}

/// A line of words that were read.
#[derive(Clone, PartialEq)]
pub struct Line {
    /// Its words, in the order they are read in. Never empty.
    pub words: Vec<Word>,
    /// Whether a new paragraph begins here, which also the first line does.
    pub starts_paragraph: bool,
}

// The text stays out of logs.
impl fmt::Debug for Word {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Word({:?}, {:?})", self.area, self.confidence)
    }
}

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Line({} words)", self.words.len())
    }
}

impl Line {
    /// The words with spaces between them, where the script has any.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for word in &self.words {
            append(&mut text, &word.text);
        }
        text
    }

    /// Where the line is in the picture.
    pub fn area(&self) -> Option<Area> {
        self.words.iter().map(|word| word.area).reduce(Area::union)
    }
}

/// The words of a line that is known only as a whole, each with where it begins, in UTF-16 units.
#[cfg(any(target_os = "macos", test))]
pub(super) fn words_in(line: &str) -> impl Iterator<Item = (usize, &str)> {
    line.split_whitespace().map(|word| {
        // Both are in the same text.
        let start = word.as_ptr() as usize - line.as_ptr() as usize;
        (line[..start].encode_utf16().count(), word)
    })
}

/// The whole text. `found` hears of each word and where in the text it is, in bytes.
pub(super) fn write(
    lines: &[Line],
    keep_lines: bool,
    mut found: impl FnMut(Range<usize>, &Word),
) -> String {
    let mut text = String::new();
    for line in lines {
        for (index, word) in line.words.iter().enumerate() {
            let is_start = index == 0 && !text.is_empty();
            match (is_start, keep_lines, line.starts_paragraph) {
                (true, true, true) => text.push_str("\n\n"),
                (true, true, false) | (true, false, true) => text.push('\n'),
                _ => space(&mut text, &word.text),
            }
            let start = text.len();
            text.push_str(&word.text);
            found(start..text.len(), word);
        }
    }
    text
}

fn append(text: &mut String, next: &str) {
    space(text, next);
    text.push_str(next);
}

/// A space before the next word, where there has to be one.
fn space(text: &mut String, next: &str) {
    let is_dense = text.ends_with(is_dense) && next.starts_with(is_dense);
    if !text.is_empty() && !is_dense {
        text.push(' ');
    }
}

/// Chinese characters, kana, and the punctuation and wide letters used with them. Not Korean, which
/// has spaces.
fn is_dense(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{30ff}' | '\u{3190}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'
        | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, starts_paragraph: bool) -> Line {
        let area = Area {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        let words = text.split(' ').map(|text| Word {
            text: text.into(),
            area,
            confidence: None,
        });
        Line {
            words: words.collect(),
            starts_paragraph,
        }
    }

    fn text(lines: &[Line], keep_lines: bool) -> String {
        write(lines, keep_lines, |_, _| {})
    }

    #[test]
    fn doubtful_words_are_found_in_the_text() {
        let mut lines = [line("one tw\u{f6}", true), line("three", false)];
        lines[0].words[1].confidence = Some(59.0);
        lines[1].words[0].confidence = Some(60.0);
        for keep_lines in [true, false] {
            let mut doubtful = Vec::new();
            let text = write(&lines, keep_lines, |place, word| {
                if word.is_doubtful() {
                    doubtful.push(place);
                }
            });
            assert_eq!(doubtful.len(), 1);
            assert_eq!(&text[doubtful[0].clone()], "tw\u{f6}");
        }
    }

    #[test]
    fn lines_are_kept_or_joined() {
        let lines = [
            line("one two", true),
            line("three", false),
            line("four", true),
        ];
        assert_eq!(text(&lines, true), "one two\nthree\n\nfour");
        assert_eq!(text(&lines, false), "one two three\nfour");
        assert_eq!(text(&[], true), "");
    }

    #[test]
    fn scripts_without_spaces_get_none() {
        for (words, joined) in [
            (
                "\u{65e5} \u{672c}\u{8a9e} \u{3067}\u{3059} \u{3002}",
                "\u{65e5}\u{672c}\u{8a9e}\u{3067}\u{3059}\u{3002}",
            ),
            (
                "\u{7248}\u{672c} 5 GPU \u{5bf9}",
                "\u{7248}\u{672c} 5 GPU \u{5bf9}",
            ),
            (
                "\u{d55c}\u{ad6d}\u{c5b4} \u{bb38}\u{c7a5}",
                "\u{d55c}\u{ad6d}\u{c5b4} \u{bb38}\u{c7a5}",
            ),
        ] {
            assert_eq!(line(words, true).text(), joined);
        }
        let lines = [line("\u{65e5}\u{672c}", true), line("\u{8a9e}", false)];
        assert_eq!(text(&lines, false), "\u{65e5}\u{672c}\u{8a9e}");
    }

    #[test]
    fn words_are_found_in_a_line() {
        let words: Vec<_> = words_in(" \u{1f600}\u{e4}  b\u{a0}c").collect();
        assert_eq!(words, [(1, "\u{1f600}\u{e4}"), (6, "b"), (8, "c")]);
        assert_eq!(words_in(" ").count(), 0);
    }

    #[test]
    fn nothing_is_shown_in_a_log() {
        let line = line("hunter2", true);
        let shown = format!("{line:?} {:?}", line.words);
        assert!(!shown.contains("hunter2"));
    }
}
