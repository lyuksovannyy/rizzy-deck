//! How likely a text is in a language: the frequency of its words, and of their letters for words that
//! are not in the table.

use std::collections::HashMap;
use zeroize::Zeroizing;

/// How much the table of words counts, and how much the letters.
const KNOWN: f32 = 0.85;
const LETTERS: f32 = 0.15;

/// For `hELLo`.
const ODD_CAPITALS: f32 = 4.0;
const COMMON_AT_EDGE: f32 = 2.5;
const OTHER_AT_EDGE: f32 = 5.0;
const INSIDE: f32 = 7.0;

/// A language.
pub(crate) struct Model {
    words: HashMap<&'static str, Word>,
    trigrams: HashMap<[char; 3], f32>,
    bigrams: HashMap<[char; 2], f32>,
    letters: HashMap<char, f32>,
    /// The sum of what follows two letters, one letter, and anything.
    after_two: HashMap<[char; 2], f32>,
    after_one: HashMap<char, f32>,
    all: f32,
}

#[derive(Clone, Copy)]
struct Word {
    frequency: f32,
    rank: usize,
}

impl Model {
    /// Reads a table; see [`data`](crate::data). A line that is not understood is left out.
    pub(crate) fn read(table: &'static str) -> Self {
        let mut model = Self {
            words: HashMap::new(),
            trigrams: HashMap::new(),
            bigrams: HashMap::new(),
            letters: HashMap::new(),
            after_two: HashMap::new(),
            after_one: HashMap::new(),
            all: 0.0,
        };
        let mut lines = table.lines();
        for line in lines.by_ref().take_while(|line| *line != "trigrams") {
            let mut items = line.split(' ');
            let Some(level) = items.next().and_then(|it| it.parse::<f32>().ok()) else {
                continue;
            };
            for word in items {
                let rank = model.words.len();
                let frequency = (-level / 10.0).exp();
                model.words.insert(word, Word { frequency, rank });
            }
        }
        for line in lines {
            let mut start = line.chars();
            let (Some(a), Some(b)) = (start.next(), start.next()) else {
                continue;
            };
            for item in start.as_str().split_whitespace() {
                let mut item = item.chars();
                let Some(c) = item.next() else { continue };
                let Ok(count) = item.as_str().parse::<f32>() else {
                    continue;
                };
                model.trigrams.insert([a, b, c], count);
                *model.bigrams.entry([b, c]).or_default() += count;
                *model.letters.entry(c).or_default() += count;
                *model.after_two.entry([a, b]).or_default() += count;
                *model.after_one.entry(b).or_default() += count;
                model.all += count;
            }
        }
        model
    }

    /// How many words and trigrams there are.
    #[cfg(test)]
    pub(crate) fn size(&self) -> (usize, usize) {
        (self.words.len(), self.trigrams.len())
    }

    /// The logarithm of how likely a word without spaces is, with its punctuation.
    pub(crate) fn token(&self, token: &str) -> f32 {
        words(token).map(|word| self.word(word)).sum::<f32>() - symbols(token)
    }

    fn word(&self, word: &str) -> f32 {
        let low = lower(word);
        let letters = LETTERS.ln() + self.spelling(&low);
        let score = match self.words.get(low.as_str()) {
            Some(word) => (KNOWN * word.frequency + letters.exp()).ln(),
            None => letters,
        };
        if usual_capitals(word) {
            score
        } else {
            score - ODD_CAPITALS
        }
    }

    /// The logarithm of how likely the letters are, each given the two before it.
    fn spelling(&self, low: &str) -> f32 {
        // Unseen letters are rare, not impossible.
        const FLOOR: f32 = 1e-4;
        // How many times the shorter context counts next to the longer one.
        const BACK_OFF: f32 = 30.0;
        let (mut a, mut b) = ('^', '^');
        let mut sum = 0.0;
        for c in low.chars().chain(['$']) {
            let of = |counted: Option<&f32>| counted.copied().unwrap_or(0.0);
            let one = (of(self.letters.get(&c)) + FLOOR) / (self.all + 1.0);
            let two = (of(self.bigrams.get(&[b, c])) + BACK_OFF * one)
                / (of(self.after_one.get(&b)) + BACK_OFF);
            let three = (of(self.trigrams.get(&[a, b, c])) + BACK_OFF * two)
                / (of(self.after_two.get(&[a, b])) + BACK_OFF);
            sum += three.ln();
            (a, b) = (b, c);
        }
        sum
    }

    /// Whether it consists of words of the table.
    pub(crate) fn knows(&self, token: &str) -> bool {
        self.rank(token).is_some()
    }

    /// The place of the word in the table, from 0 for the most frequent one. The last one if there
    /// are several, and `None` if one of them is not there, or there is none.
    pub(crate) fn rank(&self, token: &str) -> Option<usize> {
        let rank = |word| Some(self.words.get(lower(word).as_str())?.rank);
        words(token).map(rank).try_fold(None, |last, rank| {
            let rank = rank?;
            Some(last.max(Some(rank)))
        })?
    }
}

/// In small letters, with the apostrophe of the tables.
fn lower(word: &str) -> Zeroizing<String> {
    // Room for the few letters that are longer in lower case.
    let mut low = Zeroizing::new(String::with_capacity(2 * word.len() + 4));
    for c in word.chars() {
        match c {
            '’' | 'ʼ' => low.push('\''),
            _ => low.extend(c.to_lowercase()),
        }
    }
    low
}

fn is_joiner(c: char) -> bool {
    matches!(c, '\'' | '’' | 'ʼ' | '-')
}

/// The words of a text without spaces: letters, with apostrophes and hyphens between them.
fn words(token: &str) -> impl Iterator<Item = &str> {
    let pieces = token.split(|c: char| !c.is_alphabetic() && !is_joiner(c));
    let pieces = pieces.map(|it| it.trim_matches(is_joiner));
    pieces.filter(|it| !it.is_empty())
}

/// `hello`, `Hello`, `HELLO`, `Jan-Piet` or `O'Neil`.
fn usual_capitals(word: &str) -> bool {
    let title = |part: &str| !part.chars().skip(1).any(char::is_uppercase);
    !word.chars().any(char::is_lowercase) || word.split(is_joiner).all(title)
}

/// Punctuation that text has all the time. A hyphen at the edge of a word is rare: where a full stop and
/// a hyphen are on the same key of two layouts, the full stop was meant.
fn is_common(c: char) -> bool {
    matches!(
        c,
        '.' | ','
            | '!'
            | '?'
            | ';'
            | ':'
            | '"'
            | '('
            | ')'
            | '\''
            | '’'
            | '‘'
            | '“'
            | '”'
            | '„'
            | '«'
            | '»'
            | '–'
            | '—'
            | '…'
            | '¿'
            | '¡'
    )
}

/// The cost of the characters that are no letters and no digits.
fn symbols(token: &str) -> f32 {
    let cost =
        |all: &str, rest: &str, each| (all.chars().count() - rest.chars().count()) as f32 * each;
    let core = token.trim_matches(is_common);
    let inner = core.trim_matches(|c: char| !c.is_alphanumeric());
    let inside = inner.chars().filter(|c| is_inner_symbol(*c)).count();
    cost(token, core, COMMON_AT_EDGE) + cost(core, inner, OTHER_AT_EDGE) + inside as f32 * INSIDE
}

fn is_inner_symbol(c: char) -> bool {
    !c.is_alphanumeric() && !is_joiner(c)
}

/// Whether there is a symbol between letters or digits.
pub(crate) fn has_inner_symbol(token: &str) -> bool {
    let core = token.trim_matches(|c: char| !c.is_alphanumeric());
    core.chars().any(is_inner_symbol)
}

/// How many letters there are.
pub(crate) fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

/// The cost of the symbols, and a guess for each letter: for a language without a table.
pub(crate) fn unknown_language(token: &str) -> f32 {
    /// What the letters of ordinary text cost in the languages that have one.
    const LETTER: f32 = 2.0;
    -(LETTER * letters(token) as f32) - symbols(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Language, data};

    fn model(code: &str) -> &'static Model {
        data::model(&Language::parse(code).unwrap()).unwrap()
    }

    #[test]
    fn words_are_likelier_than_other_letters() {
        for (code, word, other) in [
            ("ru", "привет", "ghbdtn"),
            ("en", "water", "цфеук"),
            ("nl", "wereld", "wereldz"),
            // Not in the table: the letters decide.
            ("de", "verbandelung", "vrbndlngqx"),
            ("uk", "привіт", "привыт"),
        ] {
            assert!(
                model(code).token(word) > model(code).token(other) + 4.0,
                "{word}"
            );
        }
    }

    #[test]
    fn known_words_have_a_rank() {
        let en = model("en");
        assert!(en.rank("The").unwrap() < 5);
        assert!(en.knows("don’t") && en.knows("(water)") && en.knows("hello,world"));
        for text in ["", "123", "helllo", "hello,xqzt"] {
            assert!(!en.knows(text), "{text}");
        }
        assert!(en.rank("hello-the") == en.rank("hello") || en.rank("hello-the").is_none());
        assert_eq!(en.rank("the.hello"), en.rank("hello"));
    }

    #[test]
    fn symbols_cost_by_their_place() {
        for (token, cost) in [
            ("hello", 0.0),
            ("hello!", 2.5),
            ("(hello)", 5.0),
            ("hello$", 5.0),
            ("he$llo", 7.0),
            ("jan-piet's", 0.0),
            ("42", 0.0),
            ("?", 2.5),
            ("hello-", 5.0),
            ("", 0.0),
        ] {
            assert_eq!(symbols(token), cost, "{token}");
        }
        assert!(has_inner_symbol("a.b,") && !has_inner_symbol("(ab)!") && !has_inner_symbol("a-b"));
    }

    #[test]
    fn capitals_can_be_odd() {
        for word in ["hello", "Hello", "HELLO", "Jan-Piet", "O'Neil", "H"] {
            assert!(usual_capitals(word), "{word}");
        }
        for word in ["hELLO", "heLlo", "HeLLO", "McDonald"] {
            assert!(!usual_capitals(word), "{word}");
        }
    }

    #[test]
    fn any_letters_have_a_score() {
        let long = "ъ".repeat(5_000);
        for token in [long.as_str(), "漢字", "", "é", "\u{301}"] {
            assert!(model("en").token(token).is_finite());
        }
    }
}
