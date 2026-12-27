//! From words to lines to text.

use crate::Area;
use std::fmt;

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

pub(super) fn text(lines: &[Line], keep_lines: bool) -> String {
    let mut text = String::new();
    for line in lines {
        let line_text = line.text();
        if text.is_empty() {
            text = line_text;
        } else if keep_lines {
            text.push_str(if line.starts_paragraph { "\n\n" } else { "\n" });
            text.push_str(&line_text);
        } else if line.starts_paragraph {
            text.push('\n');
            text.push_str(&line_text);
        } else {
            append(&mut text, &line_text);
        }
    }
    text
}

fn append(text: &mut String, next: &str) {
    let is_dense = text.ends_with(is_dense) && next.starts_with(is_dense);
    if !text.is_empty() && !is_dense {
        text.push(' ');
    }
    text.push_str(next);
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
    fn nothing_is_shown_in_a_log() {
        let line = line("hunter2", true);
        let shown = format!("{line:?} {:?}", line.words);
        assert!(!shown.contains("hunter2"));
    }
}
