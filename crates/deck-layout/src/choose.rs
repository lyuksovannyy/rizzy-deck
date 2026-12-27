use crate::convert::{Converted, Keys, read, with_caps_lock};
use crate::model::{self, Model, has_inner_symbol, letters};
use crate::{Language, Layout, LayoutId, Table, data};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use zeroize::Zeroizing;

/// What a choice depends on besides the text and the layouts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    /// The layout that is active now, if the system tells. Of two equal candidates [`choose`] takes the
    /// one that was typed in it. For [`choose_typed`](crate::choose_typed) it tells whether the user has
    /// switched already.
    pub active: Option<LayoutId>,
    /// The layout that the last fix switched to.
    pub last_target: Option<LayoutId>,
    /// The user's setting: the languages of a layout, in place of [`Layout::languages`].
    pub languages: BTreeMap<LayoutId, Vec<Language>>,
    /// The user's setting: layouts to leave out. They are neither a source nor a target.
    pub skipped: BTreeSet<LayoutId>,
}

/// What the keys of a text give in another layout.
#[derive(Clone, PartialEq)]
pub struct Candidate {
    /// The text. Never log it.
    pub text: String,
    /// The layout to switch to.
    pub layout: LayoutId,
    /// The language it seems to be in.
    pub language: Option<Language>,
    /// Other layouts that give the same text.
    pub also: Vec<LayoutId>,
    /// How likely the text is, as a logarithm. Higher is better. Minus infinity if there is no data
    /// for any language of the layout.
    pub score: f32,
    /// The score for each letter that was converted.
    pub quality: f32,
}

/// Without the text.
impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Candidate")
            .field("length", &self.text.chars().count())
            .field("layout", &self.layout)
            .field("also", &self.also)
            .finish_non_exhaustive()
    }
}

/// What to do with a text. All lists have the best candidate first.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// It was typed in the wrong layout, and the first one is what was meant. There is always one.
    Convert(Vec<Candidate>),
    /// Ask the user.
    Unsure(Vec<Candidate>),
    /// It looks right as it is.
    LooksRight(Vec<Candidate>),
    /// It has no letters, or is the same in all layouts.
    Nothing,
}

/// The costs and limits of the choice. The numbers are natural logarithms of probabilities.
pub(crate) struct Limits {
    /// By how much a text has to be likelier than the original, and the other way round.
    pub(crate) margin: f32,
    /// The same if both are in the same script, as Russian and Ukrainian.
    pub(crate) same_script: f32,
    /// By how much it has to be likelier than the next one with other letters.
    pub(crate) lead: f32,
    /// How likely it has to be for each letter.
    pub(crate) quality: f32,
    /// The same for up to [`SHORT`] letters.
    pub(crate) short_quality: f32,
}

/// `lead` is measured, see `measure.rs`: below 2 more texts are changed to a wrong one, above it hardly
/// fewer are, but fewer are fixed. No limit from 0 to 5 changed a text that was right.
pub(crate) const LIMITS: Limits = Limits {
    margin: 4.0,
    same_script: 12.0,
    lead: 2.0,
    quality: -5.0,
    short_quality: -3.5,
};

/// So many letters give little evidence.
const SHORT: usize = 3;
/// A single short word is meant if it is among so many of the most frequent words.
const FREQUENT: usize = 2_000;
/// For going from a kept word to a converted one or back, and for each other language in the original.
pub(crate) const CHANGE: f32 = 8.0;
/// For a letter that has no counterpart in the other layout.
const LETTER_LEFT: f32 = 8.0;
/// By how much less a word without letters is converted if nothing else decides. More than the rounding
/// of a long text, and less than any cost.
const UNDECIDED: f32 = 0.05;
/// The first language of a layout has to be so much likelier to decide between layouts.
const LAYOUT_LEAD: f32 = 3.0;
/// More are of no use to anybody.
const MAX_CANDIDATES: usize = 6;

/// A layout that is in use, with what is needed to read it.
pub(crate) struct Side<'a> {
    pub(crate) layout: &'a Layout,
    pub(crate) table: &'a Table,
    pub(crate) keys: Keys,
    /// Its languages that have a table, and whether it is the first of its languages.
    pub(crate) languages: Vec<Written>,
}

pub(crate) struct Written {
    pub(crate) language: Language,
    pub(crate) model: &'static Model,
    pub(crate) first: bool,
}

/// The layouts in the order of the system, without input methods and without what the user left out.
pub(crate) fn sides<'a>(layouts: &'a [Layout], context: &Context) -> Vec<Side<'a>> {
    let side = |layout: &'a Layout| {
        if context.skipped.contains(&layout.id) {
            return None;
        }
        let table = layout.table()?;
        let languages = context.languages.get(&layout.id);
        let languages = languages.unwrap_or(&layout.languages).iter().enumerate();
        Some(Side {
            layout,
            table,
            keys: Keys::new(table),
            languages: languages
                .filter_map(|(at, language)| {
                    Some(Written {
                        language: language.clone(),
                        model: data::model(language)?,
                        first: at == 0,
                    })
                })
                .collect(),
        })
    };
    layouts.iter().filter_map(side).collect()
}

/// How likely a word is as it is: one number for each language in use, always in the same order. A
/// layout without a table for its language gives a guess, if it can type the word.
pub(crate) fn as_it_is(word: &str, sides: &[Side]) -> Vec<f32> {
    let mut scores = Vec::new();
    let mut seen: Vec<&Language> = Vec::new();
    for side in sides {
        for written in &side.languages {
            if !seen.contains(&&written.language) {
                seen.push(&written.language);
                scores.push(written.model.token(word));
            }
        }
        if side.languages.is_empty() {
            let typed = word
                .chars()
                .all(|c| !c.is_alphabetic() || side.keys.can_type(c));
            scores.push(if typed {
                model::unknown_language(word)
            } else {
                f32::NEG_INFINITY
            });
        }
    }
    scores
}

/// How likely a converted word is.
pub(crate) fn converted_score(model: &Model, word: &Converted) -> f32 {
    model.token(&word.text) - LETTER_LEFT * word.left as f32
}

/// Goes through the rows and takes one number of each. A change to another column costs
/// [`CHANGE`]. Returns the best sum and the columns.
fn best_path(rows: &[Vec<f32>]) -> (f32, Vec<usize>) {
    let mut sums = vec![0.0; rows.first().map_or(0, Vec::len)];
    let mut from = Vec::with_capacity(rows.len());
    for row in rows {
        let best = highest(&sums);
        let mut came = Vec::with_capacity(row.len());
        for (column, sum) in sums.iter_mut().enumerate() {
            let change = best.map_or(f32::NEG_INFINITY, |(_, best)| best - CHANGE);
            came.push(if *sum >= change {
                column
            } else {
                best.map_or(column, |(at, _)| at)
            });
            *sum = sum.max(change);
        }
        for (sum, own) in sums.iter_mut().zip(row) {
            *sum += own;
        }
        from.push(came);
    }
    let Some((mut at, sum)) = highest(&sums) else {
        return (f32::NEG_INFINITY, Vec::new());
    };
    let mut path = Vec::with_capacity(rows.len());
    for came in from.iter().rev() {
        path.push(at);
        at = came[at];
    }
    path.reverse();
    (sum, path)
}

/// The first of the highest numbers.
fn highest(numbers: &[f32]) -> Option<(usize, f32)> {
    let numbers = numbers.iter().copied().enumerate();
    numbers.reduce(|best, it| if it.1 > best.1 { it } else { best })
}

/// The words of a text, without the spaces.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut words = Vec::new();
    let mut start = None;
    for (at, c) in text.char_indices() {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(at),
            (true, Some(from)) => {
                words.push(from..at);
                start = None;
            }
            _ => {}
        }
    }
    words.extend(start.map(|from| from..text.len()));
    words
}

/// What is known about the best candidate, to decide whether it was meant.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts {
    /// Best minus original.
    pub(crate) margin: f32,
    /// Best minus the best one with other letters.
    pub(crate) lead: f32,
    pub(crate) quality: f32,
    pub(crate) letters: usize,
    /// It has other letters than the original.
    pub(crate) other_letters: bool,
    pub(crate) same_script: bool,
    /// It is a frequent word, and the original is no word.
    pub(crate) frequent: bool,
    /// It looks like something that is no text in any language.
    pub(crate) guarded: bool,
}

/// How a text looks next to what it would be in another layout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Look {
    /// It was typed in the wrong layout.
    Wrong,
    /// It could be either.
    #[default]
    Unclear,
    /// It is right as it is.
    Right,
}

impl Facts {
    pub(crate) fn new(original: &[&str], best: &[&str], quality: f32, frequent: bool) -> Self {
        let letters = best.iter().map(|word| model::letters(word)).sum();
        Self {
            margin: f32::NEG_INFINITY,
            lead: f32::INFINITY,
            quality,
            letters,
            other_letters: !same_letters(original, best),
            same_script: script(original) == script(best),
            frequent,
            guarded: original.iter().chain(best).any(|word| is_guarded(word))
                // In the original they can be letters of the other layout.
                || best.iter().any(|word| has_letters(word) && has_inner_symbol(word)),
        }
    }

    pub(crate) fn look(&self, limits: &Limits) -> Look {
        let margin = if self.same_script {
            limits.same_script
        } else {
            limits.margin
        };
        let quality = if self.letters <= SHORT {
            limits.short_quality
        } else {
            limits.quality
        };
        if self.margin <= -limits.margin {
            Look::Right
        } else if self.margin >= margin
            && self.lead >= limits.lead
            && self.letters > 1
            && self.other_letters
            && !self.guarded
            && (self.quality >= quality || self.frequent)
        {
            Look::Wrong
        } else {
            Look::Unclear
        }
    }
}

pub(crate) fn has_letters(word: &str) -> bool {
    word.chars().any(char::is_alphabetic)
}

pub(crate) fn same_letters(one: &[&str], other: &[&str]) -> bool {
    fn low<'a>(words: &'a [&str]) -> impl Iterator<Item = char> + 'a {
        let chars = words.iter().flat_map(|word| word.chars());
        chars
            .filter(|c| c.is_alphabetic())
            .flat_map(char::to_lowercase)
    }
    low(one).eq(low(other))
}

/// The writing system of most of the letters. Any number that is the same for the same one will do.
fn script(words: &[&str]) -> Option<u32> {
    let mut counts = BTreeMap::new();
    for c in words
        .iter()
        .flat_map(|word| word.chars())
        .filter(|c| c.is_alphabetic())
    {
        let script = match u32::from(c) {
            0..=0x24f | 0x1e00..=0x1eff => 0,
            0x400..=0x52f => 1,
            other => 2 + (other >> 8),
        };
        *counts.entry(script).or_insert(0) += 1;
    }
    let most = counts.into_iter().max_by_key(|(_, count)| *count);
    most.map(|(script, _)| script)
}

/// Whether a word is an address, a path, an option of a command, a name in a program, or has digits
/// among its letters: nothing that the frequency of words says anything about.
pub(crate) fn is_guarded(word: &str) -> bool {
    if !has_letters(word) {
        return false;
    }
    let starts = |starts: &[&str]| starts.iter().any(|it| word.starts_with(it));
    let host = |after: &str| after.contains('.') || after == "localhost";
    let disk = || word.chars().nth(1) == Some(':') && word.contains('\\');
    word.contains("://")
        || starts(&["www.", "mailto:", "-", "/", "~/", "./", "../", "\\\\"])
        || word
            .split_once('@')
            .is_some_and(|(name, after)| !name.is_empty() && host(after))
        || disk()
        || word.chars().any(|c| c.is_ascii_digit())
        || is_camel_case(word)
}

/// `iPhone`, `MyClass` or `parseURL`, but not `hELLO`, which is Caps Lock.
fn is_camel_case(word: &str) -> bool {
    let (mut inside, mut small) = (false, 0);
    let (mut before, mut capitals) = (false, 0);
    for c in word.chars() {
        if c.is_uppercase() {
            inside |= before;
            capitals += 1;
        }
        small += usize::from(c.is_lowercase());
        before = c.is_lowercase();
    }
    let caps_lock =
        small == 1 && capitals > 1 && word.chars().next().is_some_and(char::is_lowercase);
    inside && !caps_lock
}

/// The original, a word of a few letters, is no word anywhere, and this is a frequent one.
pub(crate) fn is_frequent(original: &str, sides: &[Side], word: &str, model: &Model) -> bool {
    let known = |side: &Side| {
        side.languages.is_empty() || side.languages.iter().any(|it| it.model.knows(original))
    };
    (2..=SHORT).contains(&letters(word))
        && model.rank(word).is_some_and(|rank| rank < FREQUENT)
        && !sides.iter().any(known)
}

/// A layout that gives a text, and how likely the text is in its languages.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fit<'a> {
    pub(crate) layout: usize,
    /// The likeliest of its languages. `None` without a table for any.
    pub(crate) language: Option<&'a Language>,
    pub(crate) score: f32,
    /// Its first language, if that has a table.
    pub(crate) first: Option<&'a Language>,
    pub(crate) first_score: f32,
}

/// Which of several layouts that give the same text. Only those for the language of the text count,
/// or for one that is about as likely. A layout that has this language besides its first one gives way
/// to one whose first it is. Of the rest it is the one that was switched to last, or else the first one
/// in the order of the system.
pub(crate) fn preferred(fits: &[Fit], last_target: Option<usize>) -> Option<usize> {
    let best = fits
        .iter()
        .map(|it| it.score)
        .fold(f32::NEG_INFINITY, f32::max);
    let has_its_own = |fit: &Fit| {
        fit.first_score <= fit.score - LAYOUT_LEAD
            && fits
                .iter()
                .any(|it| it.first.is_some() && it.first == fit.language)
    };
    let close = |it: &&Fit| it.score > best - LAYOUT_LEAD || it.score == best;
    let left = || fits.iter().filter(close).filter(|it| !has_its_own(it));
    let last = left().find(|it| Some(it.layout) == last_target);
    last.or_else(|| left().min_by_key(|it| it.layout))
        .map(|it| it.layout)
}

/// A text that keys give in one or several layouts.
struct Found {
    text: Zeroizing<String>,
    /// The words that were converted, and what they were.
    converted: Vec<usize>,
    layouts: Vec<Reading>,
    /// Whether the keys were read in the layout that is active now, at least in one case.
    active: bool,
}

/// The text as one of the layouts gives it.
struct Reading {
    layout: usize,
    score: f32,
    quality: f32,
    language: Option<usize>,
    /// The score in the first language of the layout.
    own: f32,
}

impl Found {
    /// The likeliest one.
    fn best(&self) -> &Reading {
        let mut best = &self.layouts[0];
        for reading in &self.layouts {
            if reading.score > best.score {
                best = reading;
            }
        }
        best
    }
}

/// Finds out what was meant by a text whose layout is not known.
pub fn choose(text: &str, layouts: &[Layout], context: &Context) -> Verdict {
    let (candidates, facts) = assess(text, layouts, context);
    let look = facts.map_or(Look::Unclear, |facts| facts.look(&LIMITS));
    if candidates.is_empty() || !has_letters(text) {
        return Verdict::Nothing;
    }
    match look {
        Look::Right => Verdict::LooksRight(candidates),
        Look::Unclear => Verdict::Unsure(candidates),
        Look::Wrong => Verdict::Convert(candidates),
    }
}

/// The candidates, the best one first, and what is known about that one. No facts if there is no table
/// for any language that it could be in.
pub(crate) fn assess(
    text: &str,
    layouts: &[Layout],
    context: &Context,
) -> (Vec<Candidate>, Option<Facts>) {
    let sides = sides(layouts, context);
    let ranges = words(text);
    let words: Vec<&str> = ranges.iter().map(|it| &text[it.clone()]).collect();
    let mut found: Vec<Found> = Vec::new();
    for source in 0..sides.len() {
        let active = context.active.as_ref() == Some(&sides[source].layout.id);
        for dead_first in [false, true] {
            let units = words
                .iter()
                .map(|word| sides[source].keys.of(word, dead_first));
            let units: Vec<_> = units.collect();
            if dead_first {
                let direct = words.iter().map(|word| sides[source].keys.of(word, false));
                if direct.zip(&units).all(|(direct, dead)| direct == *dead) {
                    continue;
                }
            }
            for target in (0..sides.len()).filter(|target| *target != source) {
                let (from, to) = (&sides[source], &sides[target]);
                let capitals = with_caps_lock(&words, &units, from.table, to.table);
                for units in [Some(&units), capitals.as_ref()].into_iter().flatten() {
                    let read = units.iter().map(|units| read(units, from.table, to.table));
                    let read: Vec<_> = read.collect();
                    convert_words(text, &ranges, &read, (from, to, target), active, &mut found);
                }
            }
        }
    }
    if found.is_empty() {
        return (Vec::new(), None);
    }

    // The sort is stable: of equal ones the first in the order of the system stays first.
    found.sort_by(|one, other| {
        let by_score = other.best().score.total_cmp(&one.best().score);
        by_score.then(other.active.cmp(&one.active))
    });
    let rows: Vec<_> = words.iter().map(|word| as_it_is(word, &sides)).collect();
    let original = best_path(&rows).0;
    let facts = facts(&found, &words, original, &sides);

    let place = |id: &LayoutId| sides.iter().position(|side| side.layout.id == *id);
    let last_target = context.last_target.as_ref().and_then(place);
    let candidate = |found: Found| {
        let fits = found.layouts.iter().map(|it| {
            let languages = &sides[it.layout].languages;
            let first = languages.iter().find(|it| it.first);
            Fit {
                layout: it.layout,
                language: it.language.map(|at| &languages[at].language),
                score: it.score,
                first: first.map(|it| &it.language),
                first_score: it.own,
            }
        });
        let fits: Vec<_> = fits.collect();
        let layout = preferred(&fits, last_target).unwrap_or_default();
        let best = found.best();
        let there = found.layouts.iter().find(|it| it.layout == layout);
        let also = found
            .layouts
            .iter()
            .map(|it| it.layout)
            .filter(|it| *it != layout);
        // As it is called there: of two languages that are as likely, the other one may be of another
        // layout.
        let language = there.and_then(|it| it.language);
        let language = language.map(|at| &sides[layout].languages[at].language);
        Candidate {
            layout: sides[layout].layout.id.clone(),
            language: language.or(sides[layout].layout.languages.first()).cloned(),
            also: also.map(|it| sides[it].layout.id.clone()).collect(),
            score: best.score,
            quality: best.quality,
            text: found.text.as_str().into(),
        }
    };
    let candidates = found
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(candidate)
        .collect();
    (candidates, facts)
}

/// Adds the text with all words converted, and, if it is better to keep some of them, the text with
/// only the others converted.
fn convert_words(
    text: &str,
    ranges: &[Range<usize>],
    read: &[Converted],
    (from, to, layout): (&Side, &Side, usize),
    active: bool,
    found: &mut Vec<Found>,
) {
    let word = |at: usize| &text[ranges[at].clone()];
    let all: Vec<usize> = (0..ranges.len()).collect();
    if to.languages.is_empty() {
        let reading = Reading {
            layout,
            score: f32::NEG_INFINITY,
            quality: f32::NEG_INFINITY,
            language: None,
            own: f32::NEG_INFINITY,
        };
        add(
            found,
            assemble(text, ranges, read, &all),
            all,
            reading,
            active,
        );
        return;
    }
    for (language, written) in to.languages.iter().enumerate() {
        let scores: Vec<f32> = read
            .iter()
            .map(|it| converted_score(written.model, it))
            .collect();
        let has_none = |at: usize| !has_letters(word(at)) && !has_letters(&read[at].text);
        let row = |at: usize| {
            if has_none(at) {
                // An amount or a symbol goes with the words around it, whatever it looks like. Between
                // a word that is kept and one that is not, it is kept.
                return vec![scores[at] - UNDECIDED, scores[at]];
            }
            // What is not a word is not kept, whatever the rest looks like.
            let known = from.languages.iter().filter(|it| it.model.knows(word(at)));
            let known = known.map(|it| it.model.token(word(at)));
            vec![scores[at], known.fold(f32::NEG_INFINITY, f32::max)]
        };
        let rows: Vec<_> = (0..ranges.len()).map(row).collect();
        let (mut mixed_score, path) = best_path(&rows);
        for at in (0..ranges.len()).filter(|at| has_none(*at)) {
            // Now what it really costs.
            let real = match path[at] {
                0 => scores[at],
                _ => written.model.token(word(at)),
            };
            mixed_score += real - rows[at][path[at]];
        }
        let mixed: Vec<usize> = all.iter().copied().filter(|at| path[*at] == 0).collect();
        for (converted, score) in [(&all, scores.iter().sum()), (&mixed, mixed_score)] {
            let changed = || {
                let converted = converted.iter().copied();
                converted.filter(|at| has_letters(&read[*at].text))
            };
            let letters: usize = changed().map(|at| letters(&read[at].text)).sum();
            let quality = changed().map(|at| scores[at]).sum::<f32>() / letters.max(1) as f32;
            let reading = Reading {
                layout,
                score,
                quality,
                language: Some(language),
                own: if written.first {
                    score
                } else {
                    f32::NEG_INFINITY
                },
            };
            add(
                found,
                assemble(text, ranges, read, converted),
                converted.clone(),
                reading,
                active,
            );
            if converted.len() == mixed.len() {
                break;
            }
        }
    }

    fn assemble(
        text: &str,
        ranges: &[Range<usize>],
        read: &[Converted],
        converted: &[usize],
    ) -> Option<Zeroizing<String>> {
        let length: usize = read.iter().map(|it| it.text.len()).sum();
        let mut whole = Zeroizing::new(String::with_capacity(length + text.len()));
        let mut end = 0;
        for at in converted {
            whole.push_str(&text[end..ranges[*at].start]);
            whole.push_str(&read[*at].text);
            end = ranges[*at].end;
        }
        whole.push_str(&text[end..]);
        (whole.as_str() != text).then_some(whole)
    }

    fn add(
        found: &mut Vec<Found>,
        text: Option<Zeroizing<String>>,
        converted: Vec<usize>,
        reading: Reading,
        active: bool,
    ) {
        let Some(text) = text else { return };
        let Some(same) = found.iter_mut().find(|it| it.text == text) else {
            found.push(Found {
                text,
                converted,
                layouts: vec![reading],
                active,
            });
            return;
        };
        same.active |= active;
        match same
            .layouts
            .iter_mut()
            .find(|it| it.layout == reading.layout)
        {
            Some(known) => {
                let own = known.own.max(reading.own);
                if reading.score > known.score {
                    *known = reading;
                }
                known.own = own;
            }
            None => same.layouts.push(reading),
        }
    }
}

fn facts(found: &[Found], words: &[&str], original: f32, sides: &[Side]) -> Option<Facts> {
    let best = &found[0];
    let reading = best.best();
    let model = sides[reading.layout]
        .languages
        .get(reading.language?)?
        .model;
    let ranges = self::words(&best.text);
    // An accent alone takes the space bar, so there can be more words than there were. Then it is not
    // known which is which, and all of them count.
    let new: Vec<&str> = ranges.iter().map(|it| &best.text[it.clone()]).collect();
    let (old, new): (Vec<&str>, Vec<&str>) = if new.len() == words.len() {
        best.converted
            .iter()
            .map(|at| (words[*at], new[*at]))
            .unzip()
    } else {
        (words.to_vec(), new)
    };
    let frequent = match (words, new.as_slice()) {
        ([original], [word]) => is_frequent(original, sides, word, model),
        _ => false,
    };
    let other = found[1..]
        .iter()
        .find(|it| !same_letters(&[&it.text], &[&best.text]));
    let mut facts = Facts::new(&old, &new, reading.quality, frequent);
    facts.margin = reading.score - original;
    facts.lead = other.map_or(f32::INFINITY, |other| reading.score - other.best().score);
    Some(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::add_locales;
    use crate::testing::*;

    /// A US and a Russian layout, with a Dutch locale.
    fn us_ru() -> Vec<Layout> {
        let mut layouts = vec![us(), ru()];
        add_locales(&mut layouts, &[Language::parse("nl").unwrap()]);
        layouts
    }

    fn converted(text: &str, layouts: &[Layout]) -> Candidate {
        match choose(text, layouts, &Context::default()) {
            Verdict::Convert(candidates) => candidates.into_iter().next().unwrap(),
            _ => panic!("{text:?}: {:?}", assess(text, layouts, &Context::default())),
        }
    }

    #[test]
    fn the_examples_with_a_dutch_layout() {
        for layouts in [[ru(), us(), nl()], [nl(), ru(), us()], [us(), nl(), ru()]] {
            let russian = converted("ghbdtn vbh", &layouts);
            assert_eq!(russian.text, "привет мир");
            assert_eq!(russian.layout.as_str(), "ru");
            assert_eq!(russian.language.unwrap().code(), "ru");
            let dutch = converted("рфддщ цукудв!", &layouts);
            assert_eq!(dutch.text, "hallo wereld!");
            assert_eq!(dutch.layout.as_str(), "nl");
            assert_eq!(dutch.language.unwrap().code(), "nl");
            assert_eq!(dutch.also, [us().id]);
        }
    }

    #[test]
    fn the_examples_without_a_dutch_layout() {
        // With a Dutch locale, as on the machine this was written for, and without one.
        for layouts in [us_ru(), vec![ru(), us()]] {
            let russian = converted("ghbdtn vbh", &layouts);
            assert_eq!(
                (russian.text.as_str(), russian.layout.as_str()),
                ("привет мир", "ru")
            );
            let dutch = converted("рфддщ цукудв!", &layouts);
            assert_eq!(
                (dutch.text.as_str(), dutch.layout.as_str()),
                ("hallo wereld!", "us")
            );
            assert!(dutch.also.is_empty());
        }
        let dutch = converted("рфддщ цукудв!", &us_ru());
        assert_eq!(dutch.language.unwrap().code(), "nl");
    }

    #[test]
    fn other_texts_that_were_typed_in_the_wrong_layout() {
        for (text, expected) in [
            ("Ghbdtn? rfr ltkf&", "Привет, как дела?"),
            ("GHBDTN", "ПРИВЕТ"),
            ("cj,frf", "собака"),
            ("lf", "да"),
            ("руддщ", "hello"),
            ("Dct\n\tgjyznyj/ ", "Все\n\tпонятно. "),
            ("hello ghbdtn world", "hello привет world"),
            // Amounts stay as the words that are kept.
            ("hello 50$ ghbdtn", "hello 50$ привет"),
            ("I paid 50$ ghbdtn lheu", "I paid 50$ привет друг"),
            ("ghbdtn 50$ hello friend", "привет 50$ hello friend"),
            ("ghbdtn 50$ lheu", "привет 50; друг"),
            ("$ ghbdtn", "; привет"),
        ] {
            assert_eq!(converted(text, &us_ru()).text, expected);
        }
    }

    /// Some Russian letters are on keys that Caps Lock leaves alone in a US layout.
    #[test]
    fn caps_lock_acts_on_the_letters_of_each_layout() {
        for (text, expected) in [
            ("GHBDTN", "ПРИВЕТ"),
            ("[JHJIJ", "ХОРОШО"),
            (",ELTN", "БУДЕТ"),
            ("'NJ LJV", "ЭТО ДОМ"),
            ("CJ,FRF", "СОБАКА"),
            ("GJ;FKEQCNF", "ПОЖАЛУЙСТА"),
            ("ghbdtn CJ,FRF", "привет СОБАКА"),
            // With Shift, the same letters are on other characters.
            ("{JHJIJ", "ХОРОШО"),
            ("CJ<FRF", "СОБАКА"),
            // And back: these keys are no letters in the US layout.
            ("РУДДЩБ ЦЩКДВ", "HELLO, WORLD"),
            ("ВЩТЭЕ ЛТЩЦ", "DON'T KNOW"),
            // A sentence and not Caps Lock.
            ("{jhjij", "Хорошо"),
            ("<eltn", "Будет"),
        ] {
            assert_eq!(converted(text, &us_ru()).text, expected, "{text}");
        }
        let ukrainian = converted("'LYFYYZ", &[us(), ua()]);
        assert_eq!(ukrainian.text, "ЄДНАННЯ");
    }

    #[test]
    fn a_layout_for_the_language_is_switched_to() {
        for (layouts, last) in [
            ([us_ru(), vec![de()]].concat(), None),
            ([us_ru(), vec![de()]].concat(), Some(us().id)),
            ([vec![de()], us_ru()].concat(), Some(de().id)),
        ] {
            let context = Context {
                last_target: last,
                ..Context::default()
            };
            for (text, expected) in [("рфддщ цукудв!", "hallo wereld!"), ("пщув", "goed")]
            {
                let Verdict::Convert(found) = choose(text, &layouts, &context) else {
                    panic!("not converted");
                };
                let language = found[0].language.as_ref().unwrap().code();
                assert_eq!(
                    (&*found[0].text, found[0].layout.as_str(), language),
                    (expected, "us", "nl")
                );
            }
        }
    }

    #[test]
    fn a_word_of_two_languages_goes_to_the_last_target() {
        // `hallo` is Dutch and German.
        let layouts = [us_ru(), vec![de()]].concat();
        for (last, expected) in [(None, "us"), (Some(us().id), "us"), (Some(de().id), "de")] {
            let context = Context {
                last_target: last,
                ..Context::default()
            };
            let Verdict::Convert(found) = choose("рфддщ", &layouts, &context) else {
                panic!("not converted");
            };
            assert_eq!(found[0].layout.as_str(), expected);
        }
        // The layout for Dutch goes before one that is for English first.
        let layouts = [us_ru(), vec![nl()]].concat();
        assert_eq!(converted("рфддщ цукудв!", &layouts).layout, nl().id);
    }

    #[test]
    fn the_other_texts_come_after_the_one_that_was_meant() {
        let layouts = [us(), de(), ru()];
        let Verdict::Convert(found) = choose("ghbdtn/", &layouts, &Context::default()) else {
            panic!("not converted");
        };
        let texts: Vec<_> = found.iter().map(|it| &*it.text).collect();
        assert_eq!(texts[..2], ["привет.", "привет?"]);
    }

    #[test]
    fn right_or_unclear_texts_are_left() {
        for layouts in [us_ru(), vec![us(), ru(), nl()], vec![ru(), us()]] {
            for text in [
                "hello world",
                "привет мир",
                "I'm sorry",
                "git commit -m",
                "rm -rf",
                "xK9#mQ2v",
                "kjk",
                "d",
                "ш",
                "https://github.com",
                "реезыЖ..пшергиюсщь",
                "me@example.com",
                "/usr/bin/env",
                "parseUrl",
                "iPhone",
                "ok",
                "gRPC",
                "привет world",
            ] {
                let verdict = choose(text, &layouts, &Context::default());
                assert!(!matches!(verdict, Verdict::Convert(_)), "{text:?}");
            }
            for text in ["hello world", "привет мир", "I'm sorry", "привет world"] {
                let verdict = choose(text, &layouts, &Context::default());
                assert!(
                    matches!(verdict, Verdict::LooksRight(_)),
                    "{text:?}: {verdict:?}"
                );
            }
        }
        for text in ["", " ", "123", "3.14", "漢字"] {
            assert_eq!(
                choose(text, &us_ru(), &Context::default()),
                Verdict::Nothing
            );
        }
        for text in ["hello", "привет"] {
            assert_eq!(choose(text, &[us()], &Context::default()), Verdict::Nothing);
        }
    }

    #[test]
    fn the_last_target_decides_between_equal_layouts() {
        let layouts = [ru(), us(), nl()];
        let mut context = Context::default();
        for last in [us(), nl()] {
            context.last_target = Some(last.id.clone());
            let Verdict::Convert(water) = choose("цфеук", &layouts, &context) else {
                panic!("not converted");
            };
            assert_eq!(
                (water[0].text.as_str(), &water[0].layout),
                ("water", &last.id)
            );
            // Not when the language is clear.
            let Verdict::Convert(dutch) = choose("рфддщ цукудв!", &layouts, &context)
            else {
                panic!("not converted");
            };
            assert_eq!(dutch[0].layout, nl().id);
        }
        context.last_target = None;
        let Verdict::Convert(water) = choose("цфеук", &layouts, &context) else {
            panic!("not converted");
        };
        assert_eq!(water[0].layout, us().id);
    }

    #[test]
    fn the_active_layout_decides_between_equal_texts() {
        // The key of the full stop on a Russian keyboard gives a slash on a US one, and Shift and the
        // key of the question mark give it on a German one.
        let layouts = [us(), de(), ru()];
        for (active, expected) in [(us(), "привет."), (de(), "привет?")] {
            let context = Context {
                active: Some(active.id),
                ..Context::default()
            };
            let Verdict::Convert(found) = choose("ghbdtn/", &layouts, &context) else {
                panic!("not converted");
            };
            assert_eq!(found[0].text, expected);
        }
        // Another layout gives the same text first.
        for (layouts, active, typed, expected) in [
            ([de(), us_intl(), us(), ru()], us(), "ghbdtn/", "привет."),
            ([us(), de(), nl(), ru()], nl(), "ltkf&", "дела:"),
        ] {
            let context = Context {
                active: Some(active.id),
                ..Context::default()
            };
            let Verdict::Convert(found) = choose(typed, &layouts, &context) else {
                panic!("not converted");
            };
            assert_eq!(found[0].text, expected);
            assert!(found[1..].iter().all(|it| it.text != expected));
        }
    }

    #[test]
    fn a_close_second_makes_it_unclear() {
        let facts = Facts {
            margin: 20.0,
            lead: LIMITS.lead,
            quality: -2.0,
            letters: 6,
            other_letters: true,
            same_script: false,
            frequent: false,
            guarded: false,
        };
        assert_eq!(facts.look(&LIMITS), Look::Wrong);
        for facts in [
            Facts {
                lead: LIMITS.lead - 0.1,
                ..facts
            },
            Facts {
                margin: 3.9,
                ..facts
            },
            Facts {
                margin: 11.9,
                same_script: true,
                ..facts
            },
            Facts {
                quality: -5.1,
                ..facts
            },
            Facts {
                quality: -3.6,
                letters: 3,
                ..facts
            },
            Facts {
                letters: 1,
                ..facts
            },
            Facts {
                guarded: true,
                ..facts
            },
            Facts {
                other_letters: false,
                ..facts
            },
        ] {
            assert_eq!(facts.look(&LIMITS), Look::Unclear, "{facts:?}");
        }
        assert_eq!(
            Facts {
                margin: -4.0,
                ..facts
            }
            .look(&LIMITS),
            Look::Right
        );
        let frequent = Facts {
            quality: -5.1,
            letters: 2,
            frequent: true,
            ..facts
        };
        assert_eq!(frequent.look(&LIMITS), Look::Wrong);
    }

    #[test]
    fn a_layout_without_data_is_only_offered() {
        let mut unknown = ru();
        unknown.id = LayoutId::new("xx");
        unknown.languages = Vec::new();
        for text in ["ghbdtn vbh", "привет"] {
            let layouts = [us(), unknown.clone()];
            let verdict = choose(text, &layouts, &Context::default());
            assert!(
                matches!(verdict, Verdict::Unsure(_) | Verdict::LooksRight(_)),
                "{verdict:?}"
            );
        }
        // Text of that layout is not taken for a word of another one.
        let layouts = [us(), unknown.clone()];
        let verdict = choose("ыру", &layouts, &Context::default());
        assert!(matches!(verdict, Verdict::Unsure(_)), "{verdict:?}");
        // Its languages can be set.
        let mut context = Context::default();
        context.languages.insert(unknown.id.clone(), ru().languages);
        assert!(matches!(
            choose("ghbdtn vbh", &layouts, &context),
            Verdict::Convert(_)
        ));
    }

    #[test]
    fn layouts_can_be_left_out() {
        let context = Context {
            skipped: [ru().id].into(),
            ..Context::default()
        };
        assert_eq!(choose("ghbdtn", &[us(), ru()], &context), Verdict::Nothing);
        let layouts = [us(), ru(), input_method()];
        let found = converted("ghbdtn", &layouts);
        assert!(found.layout == ru().id && found.also.is_empty());
    }

    #[test]
    fn dead_keys_are_tried_both_ways() {
        // On a Dutch keyboard a dead key and `u`, which are `[` and `u` on a US one, or AltGr and `u`,
        // which gives nothing there.
        let (Verdict::Unsure(found) | Verdict::LooksRight(found)) =
            choose("bedrüfn", &[us(), nl(), ru()], &Context::default())
        else {
            panic!("nothing to choose from");
        };
        assert!(found.iter().any(|it| it.text == "bedr[ufn"));
        assert!(found.iter().any(|it| it.text == "иувкüат"));
    }

    #[test]
    fn guards_know_what_is_no_text() {
        for word in [
            "https://github.com",
            "www.example.com",
            "me@example.com",
            "root@localhost",
            "/usr/bin",
            "~/x",
            "./run",
            "C:\\Users",
            "-rf",
            "abc123",
            "2nd",
            "camelCase",
            "MyClass",
            "iPhone",
            "parseURL",
        ] {
            assert!(is_guarded(word), "{word}");
        }
        for word in [
            "hello",
            "Hello!",
            "hELLO",
            "123",
            "-",
            "@home",
            "O'Neil",
            "ПРИВЕТ",
            "a@",
        ] {
            assert!(!is_guarded(word), "{word}");
        }
    }

    #[test]
    fn the_best_path_pays_for_changes() {
        let no = f32::NEG_INFINITY;
        for (rows, sum, path) in [
            (vec![vec![-1.0, -2.0], vec![-1.0, -2.0]], -2.0, vec![0, 0]),
            // A change costs more than it gains, and then less.
            (vec![vec![-1.0, -5.0], vec![-5.0, -1.0]], -6.0, vec![0, 0]),
            (
                vec![vec![-1.0, -50.0], vec![-50.0, -1.0]],
                -10.0,
                vec![0, 1],
            ),
            (vec![vec![-90.0, no], vec![-1.0, no]], -91.0, vec![0, 0]),
            (vec![], no, vec![]),
        ] {
            assert_eq!(best_path(&rows), (sum, path));
        }
    }

    #[test]
    fn long_texts_are_possible() {
        let text = "ghbdtn vbh ".repeat(900);
        assert_eq!(converted(&text, &us_ru()).text, "привет мир ".repeat(900));
    }

    #[test]
    fn nothing_prints_the_text() {
        let verdict = choose("ghbdtn", &[us(), ru()], &Context::default());
        let printed = format!("{verdict:?}");
        assert!(printed.contains("length: 6") && printed.contains("ru"));
        assert!(!printed.contains("привет") && !printed.contains("ghbdtn"));
    }
}
