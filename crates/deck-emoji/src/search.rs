//! Finding entries.
//!
//! Every word of the query has to be found in an entry: in its name, a shortcode or a keyword. How
//! it was found decides the [`Tier`], and tiers come one after the other. Within one, what the user
//! picks often goes first, and then the closer match. The fuzzy matcher of the application is asked
//! last, and only when nothing else was found, because among 7000 entries it always finds
//! something.

use crate::data::{Catalog, Entry, Kind, normal};
use crate::usage::Usage;
use deck_core::fuzzy::FuzzyMatcher;
use std::cmp::Reverse;

/// More hits than this of a kind help nobody.
const MOST: usize = 240;
/// Shorter words are not looked for inside of others, nor approximately.
const MIN_INSIDE: usize = 3;

/// How an entry was found, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// The query is the character itself, or its code point.
    Literal,
    /// It is a shortcode, the name or an emoticon.
    Exact,
    /// A shortcode or the name starts with it.
    Prefix,
    /// Every word of it starts a word of the name or of an alias.
    Words,
    /// A word of it is inside a word of the name.
    Inside,
    /// The fuzzy matcher found it.
    Fuzzy,
}

/// An entry that was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Its index in [`Catalog::entries`].
    pub index: usize,
    /// How it was found.
    pub tier: Tier,
    /// How well, within the tier.
    score: i32,
    /// The form that was asked for, when the query was an emoji with a skin tone.
    pub form: Option<String>,
}

/// A hit with its entry.
#[derive(Debug, Clone)]
pub struct Found<'a> {
    /// The hit.
    pub hit: Hit,
    /// What it found.
    pub entry: &'a Entry,
}

impl Found<'_> {
    /// The text of the hit: the form that was asked for, or else the entry without a skin tone.
    pub fn text(&self) -> &str {
        self.hit.form.as_deref().unwrap_or(self.entry.text())
    }
}

/// What a query found.
#[derive(Debug, Clone, Default)]
pub struct Results<'a> {
    /// Emojis, best first.
    pub emojis: Vec<Found<'a>>,
    /// Symbols and kaomoji, best first.
    pub symbols: Vec<Found<'a>>,
}

impl Results<'_> {
    /// Whether nothing was found.
    pub fn is_empty(&self) -> bool {
        self.emojis.is_empty() && self.symbols.is_empty()
    }

    /// Whether the symbols are the better answer, so that they are shown first.
    pub fn symbols_first(&self) -> bool {
        let best = |list: &[Found]| list.first().map(|found| found.hit.tier);
        match (best(&self.emojis), best(&self.symbols)) {
            (Some(emoji), Some(symbol)) => symbol < emoji,
            (emoji, _) => emoji.is_none(),
        }
    }
}

/// The characters that a query of code points stands for: "U+1F600", "0x1F600", "1f600", or several
/// with spaces between them.
///
/// Four digits and more are taken for a code point; a word that is only letters, such as "face",
/// has to have the prefix.
pub fn code_points(query: &str) -> Option<String> {
    let parts = query.split_whitespace().map(|part| {
        let lower = part.to_ascii_lowercase();
        let digits = lower
            .strip_prefix("u+")
            .or_else(|| lower.strip_prefix("0x"))
            .or_else(|| lower.strip_prefix("\\u"));
        let is_marked = digits.is_some();
        let digits = digits
            .unwrap_or(&lower)
            .trim_matches(|c| matches!(c, '{' | '}'));
        let is_plausible =
            is_marked || digits.len() >= 4 && digits.bytes().any(|byte| byte.is_ascii_digit());
        if !is_plausible || !(1..=6).contains(&digits.len()) {
            return None;
        }
        char::from_u32(u32::from_str_radix(digits, 16).ok()?)
    });
    parts
        .collect::<Option<String>>()
        .filter(|it| !it.is_empty())
}

/// Finds what matches the query. Nothing for an empty one.
pub fn search<'a>(catalog: &'a Catalog, query: &str, usage: &Usage) -> Results<'a> {
    let query = query.trim();
    if query.is_empty() {
        return Results::default();
    }
    let entries = catalog.entries();
    let mut hits: Vec<Hit> = Vec::new();
    // ":)" is an emoticon, not a colon and a bracket.
    let is_ascii_word = query.is_ascii() && query.len() > 1;
    let spelled = (!is_ascii_word).then(|| catalog.spell(query)).flatten();
    let literal = spelled.or_else(|| {
        let text = code_points(query)?;
        catalog.find(&text).map(|index| vec![(index, text)])
    });
    for (place, (index, text)) in literal.into_iter().flatten().enumerate() {
        if hits.iter().any(|hit| hit.index == index) {
            continue;
        }
        let entry = &entries[index];
        hits.push(Hit {
            index,
            tier: Tier::Literal,
            score: -(place as i32),
            form: (entry.text() != text && entry.is_form_of(&text)).then_some(text),
        });
    }
    let is_literal = |index: usize, hits: &[Hit]| {
        let mut literal = hits.iter().take_while(|hit| hit.tier == Tier::Literal);
        literal.any(|hit| hit.index == index)
    };
    let words = Query::new(query);
    let found: Vec<Hit> = (entries.iter().enumerate())
        .filter(|(index, _)| !is_literal(*index, &hits))
        .filter_map(|(index, entry)| words.hit(index, entry))
        .collect();
    hits.extend(found);
    if hits.is_empty() {
        let fuzzy = Fuzzy::new(&words);
        hits.extend(
            (entries.iter().enumerate()).filter_map(|(index, entry)| fuzzy.hit(index, entry)),
        );
    }

    let mut results = Results::default();
    hits.sort_by_cached_key(|hit| {
        let entry = &entries[hit.index];
        let weight = usage.weight(entry);
        (hit.tier, Reverse(weight), Reverse(hit.score), hit.index)
    });
    for hit in hits {
        let entry = &entries[hit.index];
        let list = match entry.kind {
            Kind::Emoji => &mut results.emojis,
            Kind::Symbol | Kind::Kaomoji => &mut results.symbols,
        };
        if list.len() < MOST {
            list.push(Found { hit, entry });
        }
    }
    results
}

/// A query as it is compared.
struct Query<'a> {
    raw: &'a str,
    /// As the names and shortcodes are stored; see [`normal`].
    phrase: String,
    words: Vec<String>,
    /// Digits alone are a number to write, not the start of an alias such as "1234".
    is_number: bool,
}

impl<'a> Query<'a> {
    fn new(raw: &'a str) -> Self {
        let phrase = normal(raw);
        let words = phrase.split(' ').filter(|word| !word.is_empty());
        Self {
            raw,
            words: words.map(str::to_owned).collect(),
            is_number: !phrase.is_empty()
                && phrase
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b' '),
            phrase,
        }
    }

    fn hit(&self, index: usize, entry: &Entry) -> Option<Hit> {
        let (tier, score) = self.compare(entry)?;
        // An emoji before its variants, unless the variant was meant.
        let score = score - i32::from(entry.base.is_some());
        Some(Hit {
            index,
            tier,
            score,
            form: None,
        })
    }

    fn compare(&self, entry: &Entry) -> Option<(Tier, i32)> {
        if let Some(place) = entry.emoticons().position(|emoticon| emoticon == self.raw) {
            return Some((Tier::Exact, 200 - place as i32));
        }
        if self.words.is_empty() {
            return None;
        }
        let terms = &entry.terms;
        // The usual shortcode says more than the later ones.
        let by_place = |place: usize| 100 - 4 * place.min(20) as i32;
        if let Some(place) = terms.codes.iter().position(|code| **code == *self.phrase) {
            // "alpha" and "Alpha" are different letters.
            let is_same_case = entry.shortcodes().any(|code| code == self.raw);
            return Some((Tier::Exact, by_place(place) + i32::from(is_same_case)));
        }
        if *terms.name == *self.phrase {
            return Some((Tier::Exact, 98));
        }
        if self.is_number {
            let same = entry.keywords().any(|keyword| keyword == self.phrase);
            return same.then_some((Tier::Words, 50));
        }
        // One letter starts hundreds of names, among which only a keyword says something.
        if self.phrase.len() > 1 {
            // The less is left, the closer.
            let left = |text: &str| Some(text.strip_prefix(&*self.phrase)?.len().min(40) as i32);
            let codes = terms.codes.iter().enumerate();
            let by_code = codes
                .filter_map(|(place, code)| Some(by_place(place) - left(code)?))
                .max();
            let by_name = left(&terms.name).map(|left| 96 - left);
            if let Some(score) = by_code.max(by_name) {
                return Some((Tier::Prefix, score));
            }
        }

        let mut tier = Tier::Words;
        let mut score = 0;
        if self.words.len() > 1 && entry.keywords().any(|keyword| keyword == self.phrase) {
            score += 100;
        }
        for word in &self.words {
            let (how, points) = word_in(word, entry)?;
            tier = tier.max(how);
            score += points;
        }
        Some((tier, score / self.words.len() as i32))
    }
}

/// How one word of a query is found in an entry.
fn word_in(word: &str, entry: &Entry) -> Option<(Tier, i32)> {
    let terms = &entry.terms;
    let mut best = None;
    for text in std::iter::once(&terms.name).chain(&terms.codes) {
        for part in text.split(' ') {
            if part == word {
                return Some((Tier::Words, 60));
            }
            if best < Some(45) && part.starts_with(word) {
                best = Some(45);
            }
        }
    }
    for keyword in entry.keywords() {
        if keyword.eq_ignore_ascii_case(word) {
            return Some((Tier::Words, 55));
        }
        if best < Some(30) && word.len() > 1 {
            let mut parts = keyword.split([' ', '-']);
            if parts.any(|part| part.starts_with(word)) {
                best = Some(30);
            }
        }
    }
    if let Some(points) = best {
        return Some((Tier::Words, points));
    }
    let is_inside = word.len() >= MIN_INSIDE
        && (terms.name.contains(word) || terms.codes.iter().any(|code| code.contains(word)));
    is_inside.then_some((Tier::Inside, 20))
}

/// The last resort, for a letter that was left out.
struct Fuzzy {
    matcher: Option<FuzzyMatcher>,
    letters: usize,
}

impl Fuzzy {
    fn new(query: &Query) -> Self {
        let is_long_enough = query
            .words
            .iter()
            .all(|word| word.len() >= MIN_INSIDE && word.chars().all(char::is_alphabetic));
        Self {
            letters: query.words.iter().map(String::len).sum(),
            matcher: (is_long_enough && !query.words.is_empty())
                .then(|| FuzzyMatcher::new(&query.phrase)),
        }
    }

    fn hit(&self, index: usize, entry: &Entry) -> Option<Hit> {
        let matcher = self.matcher.as_ref()?;
        let terms = &entry.terms;
        let scores = std::iter::once(&terms.name)
            .chain(&terms.codes)
            .filter_map(|text| {
                let found = matcher.matches(text)?;
                self.is_close(&found.indices, text).then_some(found.score)
            });
        Some(Hit {
            index,
            tier: Tier::Fuzzy,
            score: scores.max()?,
            form: None,
        })
    }

    /// Whether the letters are close enough together to be meant: few pieces, and few letters
    /// between the first and the last that are not part of the match.
    fn is_close(&self, indices: &[usize], text: &str) -> bool {
        let (Some(first), Some(last)) = (indices.first(), indices.last()) else {
            return false;
        };
        let starts_word = *first == 0 || text.as_bytes()[first - 1] == b' ';
        let gaps = indices.windows(2).filter(|pair| pair[1] != pair[0] + 1);
        starts_word
            && gaps.count() <= 1 + self.letters / 5
            && last - first < self.letters + 2 + self.letters / 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(query: &str) -> Results<'static> {
        search(Catalog::get(), query, &Usage::default())
    }

    #[track_caller]
    fn first(query: &str, expected: &str) {
        let results = found(query);
        let list = match results.symbols_first() {
            true => &results.symbols,
            false => &results.emojis,
        };
        let texts: Vec<_> = list.iter().take(8).map(Found::text).collect();
        assert_eq!(texts.first(), Some(&expected), "{query:?} found {texts:?}");
    }

    #[track_caller]
    fn among(query: &str, expected: &str, most: usize) {
        let results = found(query);
        let list = results.emojis.iter().chain(&results.symbols);
        let texts: Vec<_> = list.map(Found::text).collect();
        let place = texts.iter().position(|text| *text == expected);
        assert!(
            place.is_some_and(|place| place < most),
            "{query:?}: {expected} at {place:?} of {:?}",
            &texts[..texts.len().min(12)]
        );
    }

    #[test]
    fn finds_by_name_and_by_the_aliases_of_every_source() {
        // Names of CLDR.
        first("grinning face", "😀");
        first("red heart", "❤️");
        first("flag: Japan", "🇯🇵");
        // GitHub, Slack, Discord.
        first("tada", "🎉");
        first(":+1:", "👍");
        first("thumbsup", "👍");
        first("hankey", "💩");
        first("smiling_imp", "😈");
        first("slight_smile", "🙂");
        first("sweat_smile", "😅");
        first("flag_ua", "🇺🇦");
        // Keywords of CLDR, of British English, and of emojilib.
        among("lol", "😂", 6);
        among("ttyl", "👋", 3);
        among("aubergine", "🍆", 1);
        among("lgbt", "🏳️‍🌈", 12);
    }

    #[test]
    fn emoticons_mean_one_emoji_first() {
        first(":)", "🙂");
        first("<3", "❤️");
        first(";)", "😉");
        first(":(", "☹️");
        first("</3", "💔");
        first(":P", "😛");
    }

    #[test]
    fn the_exact_shortcode_comes_first_then_the_prefix() {
        first("heart", "❤️");
        first("joy", "😂");
        first("smile", "😄");
        first("fire", "🔥");
        first("ok", "🆗");
        let results = found("hear");
        assert_eq!(results.emojis[0].text(), "❤️");
        assert_eq!(results.emojis[0].hit.tier, Tier::Prefix);
        let tiers: Vec<_> = results.emojis.iter().map(|found| found.hit.tier).collect();
        assert!(tiers.is_sorted());
    }

    #[test]
    fn words_may_be_in_any_order_and_from_different_sources() {
        first("face tears joy", "😂");
        first("cat heart", "😻");
        among("up thumb", "👍", 2);
        among("woman run", "🏃‍♀️", 3);
        among("running woman right", "🏃‍♀️‍➡️", 1);
    }

    #[test]
    fn finds_symbols_by_the_name_and_by_html() {
        first("rightwards arrow", "→");
        first("rarr", "→");
        first("hellip", "…");
        first("alpha", "α");
        first("infin", "∞");
        among("euro", "€", 12);
        among("no-break space", "\u{a0}", 40);
        among("zwsp", "\u{200b}", 1);
        among("shrug", "¯\\_(ツ)_/¯", 6);
        among("table flip", "(╯°□°)╯︵ ┻━┻", 1);
    }

    #[test]
    fn finds_an_entry_by_itself_and_by_its_code_point() {
        for query in ["U+1F600", "u+1f600", "1f600", "0x1F600", "\\u{1F600}", "😀"] {
            first(query, "😀");
            assert_eq!(found(query).emojis[0].hit.tier, Tier::Literal, "{query}");
        }
        first("U+2192", "→");
        first("2192", "→");
        first("→", "→");
        first("$", "$");
        first("U+1F1EF U+1F1F5", "🇯🇵");
        // As text it is the symbol, and as a picture the emoji.
        first("☀", "☀");
        first("☀\u{fe0f}", "☀️");
        let both = found("🎉❤️");
        let texts: Vec<_> = both.emojis.iter().map(Found::text).collect();
        assert_eq!(texts, ["🎉", "❤️"]);
        assert_eq!(found("👋🏽").emojis[0].text(), "👋🏽");
    }

    #[test]
    fn words_of_hexadecimal_digits_are_words() {
        assert_eq!(code_points("face"), None);
        assert_eq!(code_points("U+face"), Some("\u{face}".into()));
        assert_eq!(code_points("123"), None);
        assert_eq!(code_points("d800"), None, "half of a pair");
        assert_eq!(code_points("U+"), None);
        among("face", "😀", 200);
    }

    #[test]
    fn plain_text_finds_nothing() {
        for query in ["hello world", "123", "asdfgh", "rizzy deck", "42", "привет"] {
            let results = found(query);
            let texts: Vec<_> = (results.emojis.iter().chain(&results.symbols))
                .map(|found| (found.text().to_owned(), found.entry.name, found.hit.tier))
                .collect();
            assert!(results.is_empty(), "{query:?} found {texts:?}");
        }
        assert!(found("").is_empty());
        assert!(found("   ").is_empty());
    }

    #[test]
    fn forgives_a_letter_that_is_missing() {
        among("strwberry", "🍓", 1);
        among("avocdo", "🥑", 1);
        assert_eq!(found("strwberry").emojis[0].hit.tier, Tier::Fuzzy);
        // Not needed when there is something better.
        assert!(
            found("straw")
                .emojis
                .iter()
                .all(|it| it.hit.tier < Tier::Fuzzy)
        );
        among("berry", "🍓", 5);
    }

    #[test]
    fn what_is_used_goes_first_within_a_tier() {
        let catalog = Catalog::get();
        let mut usage = Usage::default();
        for _ in 0..3 {
            usage.record("💙");
        }
        let results = search(catalog, "love", &usage);
        let place = results.emojis.iter().position(|it| it.text() == "💙");
        let before = found("love");
        let place_before = before.emojis.iter().position(|it| it.text() == "💙");
        assert!(place < place_before, "{place:?} {place_before:?}");
        // But not before an exact shortcode.
        assert_eq!(search(catalog, "heart", &usage).emojis[0].text(), "❤️");
        // A skin tone counts for its emoji.
        usage.record("👋🏿");
        let bye = search(catalog, "bye", &usage);
        assert_eq!(bye.emojis[0].entry.text(), "👋");
    }
}
