//! The catalog, read from the tables in `data/`.
//!
//! Fields are separated by tabs, and empty ones at the end are left out.
//!
//! | File | A line is |
//! |---|---|
//! | `emoji.txt` | text, version of Unicode Emoji, name, shortcodes, keywords, emoticons, skin tones |
//! | `symbols.txt` | code point, name, names in HTML, other names and keywords, label if invisible |
//! | `kaomoji.txt` | text, name |
//! | `aliases.txt` | text or code point of an entry above, what else people type for it |
//!
//! Keywords are separated by semicolons, other lists by spaces. `# ` starts a category and `## ` a
//! group in it. An emoji that begins with `+` is a variant of the one above without a `+`, by gender
//! or by direction. A skin tone is its digits, 1 to 5, followed by the emoji; two people have two.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;
use unicode_segmentation::UnicodeSegmentation as _;

const EMOJI: &str = include_str!("../data/emoji.txt");
const SYMBOLS: &str = include_str!("../data/symbols.txt");
const KAOMOJI: &str = include_str!("../data/kaomoji.txt");
const ALIASES: &str = include_str!("../data/aliases.txt");

/// Asks for the picture of a character that is also a text symbol.
const PICTURE: char = '\u{fe0f}';

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// An emoji of the standard.
    Emoji,
    /// A single character that is not an emoji, or its form as text.
    Symbol,
    /// A face made of several characters.
    Kaomoji,
}

/// A skin tone, by the Fitzpatrick scale as Unicode uses it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    /// The yellow of emojis without one.
    #[default]
    None,
    /// 🏻
    Light,
    /// 🏼
    MediumLight,
    /// 🏽
    Medium,
    /// 🏾
    MediumDark,
    /// 🏿
    Dark,
}

impl Tone {
    /// All of them, from none to the darkest.
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Light,
        Self::MediumLight,
        Self::Medium,
        Self::MediumDark,
        Self::Dark,
    ];

    /// What it is called.
    pub const fn title(self) -> &'static str {
        match self {
            Self::None => "no skin tone",
            Self::Light => "light skin tone",
            Self::MediumLight => "medium-light skin tone",
            Self::Medium => "medium skin tone",
            Self::MediumDark => "medium-dark skin tone",
            Self::Dark => "dark skin tone",
        }
    }

    fn from_digit(digit: u8) -> Self {
        Self::ALL
            .get(usize::from(digit.wrapping_sub(b'0')))
            .copied()
            .unwrap_or_default()
    }
}

/// An emoji with its skin tones, or without any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    /// What is inserted.
    pub text: &'static str,
    /// The tone of the first person, or the only one.
    pub tone: Tone,
    /// The tone of the second person, if it was given on its own.
    pub second: Option<Tone>,
}

impl Variant {
    /// Whether everybody in it has this tone.
    fn is_all(&self, tone: Tone) -> bool {
        self.tone == tone && self.second.is_none_or(|second| second == tone)
    }

    /// The tones in words; empty without any.
    pub fn tones(&self) -> String {
        match (self.tone, self.second) {
            (Tone::None, _) => String::new(),
            (tone, Some(second)) if second != tone => {
                format!("{}, {}", tone.title(), second.title())
            }
            (tone, _) => tone.title().to_owned(),
        }
    }
}

/// Something to pick.
#[derive(Debug)]
pub struct Entry {
    text: Box<str>,
    /// What it is.
    pub kind: Kind,
    /// The name in Unicode's words, lowercase except for proper names.
    pub name: &'static str,
    /// The version of Unicode Emoji that added it; empty for the rest.
    pub version: &'static str,
    /// What stands for a character that cannot be seen, such as "NBSP".
    pub label: Option<&'static str>,
    /// The index of the emoji that this one is a variant of, by gender or direction.
    pub base: Option<usize>,
    /// How many of the entries behind this one are variants of it.
    children: usize,
    codes: &'static str,
    keywords: &'static str,
    emoticons: &'static str,
    tones: &'static str,
    /// The name and the codes as [`crate::search`] reads them.
    pub(crate) terms: Terms,
}

/// What a query is compared with, as [`normal`] writes it.
#[derive(Debug, Default)]
pub(crate) struct Terms {
    pub name: Box<str>,
    pub codes: Vec<Box<str>>,
    /// Separated by semicolons.
    pub keywords: Cow<'static, str>,
    pub aliases: Vec<Alias>,
}

/// A line of `aliases.txt` has these.
#[derive(Debug)]
pub(crate) struct Alias {
    /// As it is written, such as "->", in lowercase.
    pub raw: Box<str>,
    /// As [`normal`] writes it; empty for one without letters and digits.
    pub normal: Box<str>,
    /// Smaller for the lines further up.
    pub rank: usize,
}

/// Lowercase and without accents, with everything that separates words in a name or a shortcode as
/// one space.
pub(crate) fn normal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let words = text.split(|c: char| c.is_whitespace() || matches!(c, '_' | '-' | ':' | ','));
    for word in words.filter(|word| !word.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        let letters = word.nfd().filter(|c| !is_combining_mark(*c));
        // "chef's kiss" is typed with either apostrophe, and mostly with none.
        let letters = letters.filter(|c| !matches!(c, '\'' | '\u{2019}'));
        out.extend(letters.flat_map(char::to_lowercase));
    }
    out
}

/// The words of a query in an order that does not depend on how they were typed.
pub(crate) fn sorted(phrase: &str) -> Vec<&str> {
    let mut words: Vec<&str> = phrase.split(' ').collect();
    words.sort_unstable();
    words
}

impl Entry {
    /// What is inserted. An emoji has no skin tone here; see [`Self::toned`].
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The shortcodes without colons, the usual one first; for a symbol its names in HTML.
    pub fn shortcodes(&self) -> impl Iterator<Item = &'static str> + use<> {
        self.codes.split(' ').filter(|code| !code.is_empty())
    }

    /// Other names, and words that have to do with it.
    pub fn keywords(&self) -> impl Iterator<Item = &'static str> + use<> {
        (self.keywords.split(';')).filter(|keyword| !keyword.is_empty())
    }

    /// Such as ":)", the ones that mean this emoji most first.
    pub fn emoticons(&self) -> impl Iterator<Item = &'static str> + use<> {
        (self.emoticons.split(' ')).filter(|emoticon| !emoticon.is_empty())
    }

    /// The emoji in every skin tone and combination of tones there is; empty if it has none.
    pub fn tones(&self) -> impl Iterator<Item = Variant> + use<> {
        let tones = self.tones.split(' ').filter(|tone| !tone.is_empty());
        tones.map(|tone| {
            let digits = tone.bytes().take_while(u8::is_ascii_digit).count();
            let code = tone.as_bytes();
            Variant {
                text: &tone[digits..],
                tone: Tone::from_digit(code[0]),
                second: (digits > 1).then(|| Tone::from_digit(code[1])),
            }
        })
    }

    /// Whether it comes in skin tones.
    pub fn has_tones(&self) -> bool {
        !self.tones.is_empty()
    }

    /// The emoji with everybody in it in this skin tone. Without one where it has none.
    pub fn toned(&self, tone: Tone) -> &str {
        if tone == Tone::None {
            return &self.text;
        }
        let mut tones = self.tones();
        tones
            .find(|variant| variant.is_all(tone))
            .map_or(&self.text, |variant| variant.text)
    }

    /// Whether `text` is this entry or one of its skin tones.
    pub fn is_form_of(&self, text: &str) -> bool {
        &*self.text == text || self.tones().any(|variant| variant.text == text)
    }

    /// The name of one of its forms, with the skin tones.
    pub fn name_of(&self, text: &str) -> String {
        let form = self.tones().find(|variant| variant.text == text);
        match form.map(|variant| variant.tones()) {
            // "kiss: woman, man, light skin tone"
            Some(tones) if self.name.contains(": ") => format!("{}, {tones}", self.name),
            Some(tones) => format!("{}: {tones}", self.name),
            None => self.name.to_owned(),
        }
    }
}

/// A part of a category: one subgroup of the standard, or one mood of kaomoji.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// The name in the file.
    pub name: &'static str,
    /// Its entries, as indices into [`Catalog::entries`].
    pub entries: Range<usize>,
}

/// A category of the picker.
#[derive(Debug)]
pub struct Category {
    /// Identifies it in settings and commands.
    pub id: &'static str,
    /// Its title.
    pub title: &'static str,
    /// What is in it.
    pub kind: Kind,
    /// Its entries, as indices into [`Catalog::entries`].
    pub entries: Range<usize>,
    /// The parts of it; empty for symbols.
    pub groups: Vec<Group>,
}

/// The categories: the name in the file, the id and the title.
const EMOJI_CATEGORIES: [(&str, &str, &str); 9] = [
    ("Smileys & Emotion", "smileys", "Smileys and emotion"),
    ("People & Body", "people", "People and body"),
    ("Animals & Nature", "nature", "Animals and nature"),
    ("Food & Drink", "food", "Food and drink"),
    ("Travel & Places", "travel", "Travel and places"),
    ("Activities", "activities", "Activities"),
    ("Objects", "objects", "Objects"),
    ("Symbols", "signs", "Emoji symbols"),
    ("Flags", "flags", "Flags"),
];

const SYMBOL_CATEGORIES: [(&str, &str, &str); 16] = [
    ("arrows", "arrows", "Arrows"),
    ("math", "math", "Mathematics"),
    ("box", "box", "Lines, boxes and blocks"),
    ("geometric", "geometric", "Geometric shapes"),
    ("symbols", "symbols", "Miscellaneous and technical"),
    ("dingbats", "dingbats", "Dingbats"),
    ("currency", "currency", "Currency"),
    ("punctuation", "punctuation", "Punctuation and spaces"),
    ("letterlike", "letterlike", "Letterlike and fractions"),
    ("small", "small", "Superscripts and subscripts"),
    ("greek", "greek", "Greek"),
    ("latin", "latin", "Accented letters"),
    ("music", "music", "Music"),
    ("games", "games", "Chess, cards and dice"),
    ("braille", "braille", "Braille"),
    ("enclosed", "enclosed", "Enclosed letters and numbers"),
];

const KAOMOJI_CATEGORY: [(&str, &str, &str); 1] = [("kaomoji", "kaomoji", "Kaomoji")];

/// Everything there is to pick.
#[derive(Debug)]
pub struct Catalog {
    entries: Vec<Entry>,
    categories: Vec<Category>,
    /// Where the texts are, skin tones included, by [`bare`].
    by_text: HashMap<Box<str>, usize>,
    by_code: HashMap<&'static str, usize>,
}

/// The text without the selectors that ask for a picture, as it is often stored.
pub fn bare(text: &str) -> String {
    text.chars().filter(|c| *c != PICTURE).collect()
}

impl Catalog {
    /// The catalog. The first call reads the tables, which takes a few milliseconds.
    pub fn get() -> &'static Self {
        static CATALOG: LazyLock<Catalog> = LazyLock::new(Catalog::read);
        &CATALOG
    }

    fn read() -> Self {
        let mut this = Self {
            entries: Vec::with_capacity(8192),
            categories: Vec::new(),
            by_text: HashMap::with_capacity(12_000),
            by_code: HashMap::new(),
        };
        this.read_table(EMOJI, Kind::Emoji, &EMOJI_CATEGORIES);
        this.read_table(SYMBOLS, Kind::Symbol, &SYMBOL_CATEGORIES);
        let [(_, id, title)] = KAOMOJI_CATEGORY;
        this.begin(id, title, Kind::Kaomoji);
        this.read_table(KAOMOJI, Kind::Kaomoji, &[]);
        this.index();
        this.read_aliases();
        this
    }

    fn index(&mut self) {
        let this = self;
        for (index, entry) in this.entries.iter().enumerate() {
            // An emoji comes before the same character as a symbol.
            this.by_text
                .entry(bare(&entry.text).into())
                .or_insert(index);
            for tone in entry.tones() {
                this.by_text.entry(bare(tone.text).into()).or_insert(index);
            }
            if entry.kind == Kind::Emoji
                && let Some(code) = entry.shortcodes().next()
            {
                this.by_code.entry(code).or_insert(index);
            }
        }
    }

    fn read_aliases(&mut self) {
        for (rank, line) in ALIASES.lines().enumerate() {
            let Some((text, aliases)) = line.split_once('\t') else {
                continue;
            };
            // A test makes sure that every line has its entry.
            if let Some(index) = self.find(&alias_text(text)) {
                let aliases = aliases.split(';').map(|alias| Alias {
                    raw: alias.to_lowercase().into(),
                    normal: match alias.contains(char::is_alphanumeric) {
                        true => normal(alias).into(),
                        false => Box::default(),
                    },
                    rank,
                });
                self.entries[index].terms.aliases.extend(aliases);
            }
        }
    }

    fn begin(&mut self, id: &'static str, title: &'static str, kind: Kind) {
        let at = self.entries.len();
        self.categories.push(Category {
            id,
            title,
            kind,
            entries: at..at,
            groups: Vec::new(),
        });
    }

    fn read_table(
        &mut self,
        table: &'static str,
        kind: Kind,
        known: &[(&'static str, &'static str, &'static str)],
    ) {
        for line in table.lines() {
            let at = self.entries.len();
            if line.is_empty() || line.starts_with("! ") {
                continue;
            }
            if let Some(name) = line.strip_prefix("## ") {
                if let Some(category) = self.categories.last_mut() {
                    let entries = at..at;
                    category.groups.push(Group { name, entries });
                }
                continue;
            }
            if let Some(name) = line.strip_prefix("# ") {
                // A test makes sure that every category of the tables is known.
                let found = known.iter().find(|(file, ..)| *file == name);
                let (_, id, title) = found.copied().unwrap_or((name, name, name));
                self.begin(id, title, kind);
                continue;
            }
            let group = self.categories.last().and_then(|it| it.groups.last());
            let entry = match kind {
                Kind::Emoji => Entry::emoji(line),
                Kind::Symbol => Entry::symbol(line),
                Kind::Kaomoji => Some(Entry::kaomoji(line, group.map_or("", |it| it.name))),
            };
            let Some((mut entry, is_variant)) = entry.map(|entry| {
                let is_variant = line.starts_with('+') && kind == Kind::Emoji;
                (entry, is_variant)
            }) else {
                continue;
            };
            if is_variant {
                let base = self.entries.iter().rposition(|entry| entry.base.is_none());
                entry.base = base;
                if let Some(base) = base {
                    self.entries[base].children += 1;
                }
            }
            self.entries.push(entry);
            if let Some(category) = self.categories.last_mut() {
                category.entries.end = at + 1;
                if let Some(group) = category.groups.last_mut() {
                    group.entries.end = at + 1;
                }
            }
        }
    }

    /// Every entry, in the order of the categories. The variants of an emoji follow it.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The categories: emojis as the standard has them, then symbols, then kaomoji.
    pub fn categories(&self) -> &[Category] {
        &self.categories
    }

    /// The category with this id.
    pub fn category(&self, id: &str) -> Option<&Category> {
        self.categories.iter().find(|category| category.id == id)
    }

    /// The ids and titles of all categories in their order, without reading the catalog.
    pub fn category_titles() -> impl Iterator<Item = (&'static str, &'static str)> {
        let known = EMOJI_CATEGORIES.iter().chain(&SYMBOL_CATEGORIES);
        (known.chain(&KAOMOJI_CATEGORY)).map(|(_, id, title)| (*id, *title))
    }

    /// The title of the category with this id, without reading the catalog.
    pub fn category_title(id: &str) -> Option<&'static str> {
        let found = Self::category_titles().find(|(it, _)| *it == id);
        found.map(|(_, title)| title)
    }

    /// The category of an entry.
    pub fn category_of(&self, index: usize) -> &Category {
        let after = (self.categories).partition_point(|category| category.entries.end <= index);
        &self.categories[after.min(self.categories.len() - 1)]
    }

    /// The entry that `text` is, or a skin tone of. Selectors for a picture do not matter.
    pub fn find(&self, text: &str) -> Option<usize> {
        let index = *self.by_text.get(bare(text).as_str())?;
        // "☀" alone is the symbol, and with a selector the emoji.
        if !text.contains(PICTURE)
            && self.entries[index].text() != text
            && self.entries[index].text().contains(PICTURE)
        {
            let symbol = self.symbol(text);
            return symbol.or(Some(index));
        }
        Some(index)
    }

    fn symbol(&self, text: &str) -> Option<usize> {
        let first = (self.categories.iter()).find(|category| category.kind == Kind::Symbol)?;
        let start = first.entries.start;
        let found = self.entries[start..]
            .iter()
            .position(|entry| entry.text() == text);
        found.map(|index| start + index)
    }

    /// The emoji that looks like the symbol at `index` and differs only in the selector for a
    /// picture, such as "☀️" for "☀".
    pub fn picture_of(&self, index: usize) -> Option<usize> {
        let entry = &self.entries[index];
        if entry.kind != Kind::Symbol {
            return None;
        }
        let first = *self.by_text.get(entry.text())?;
        (self.entries[first].kind == Kind::Emoji).then_some(first)
    }

    /// The emoji whose first shortcode is this.
    pub fn by_shortcode(&self, code: &str) -> Option<usize> {
        self.by_code.get(code).copied()
    }

    /// The emoji and its variants by gender and direction, as indices. The base comes first, whoever
    /// of them is asked for.
    pub fn family(&self, index: usize) -> Range<usize> {
        let base = self.entries[index].base.unwrap_or(index);
        base..base + 1 + self.entries[base].children
    }

    /// Whether there is another form to choose: a skin tone, a gender or a direction.
    pub fn has_forms(&self, index: usize) -> bool {
        self.entries[index].has_tones() || self.family(index).len() > 1
    }

    /// The entries that `text` is made of, if it is made of nothing else.
    pub(crate) fn spell(&self, text: &str) -> Option<Vec<(usize, String)>> {
        let mut found = Vec::new();
        for grapheme in text.graphemes(true).filter(|it| !it.trim().is_empty()) {
            found.push((self.find(grapheme)?, grapheme.to_owned()));
        }
        (!found.is_empty()).then_some(found)
    }
}

impl Entry {
    fn emoji(line: &'static str) -> Option<Self> {
        let mut fields = line.trim_start_matches('+').split('\t');
        let mut next = || fields.next().unwrap_or_default();
        let text = next();
        let version = next();
        let mut entry = Self::new(text.into(), Kind::Emoji, next());
        entry.version = version;
        entry.codes = next();
        entry.keywords = next();
        entry.emoticons = next();
        entry.tones = next();
        entry.terms = Terms::of(entry.name, entry.codes, entry.keywords);
        Some(entry)
    }

    fn symbol(line: &'static str) -> Option<Self> {
        let mut fields = line.split('\t');
        let mut next = || fields.next().unwrap_or_default();
        let text = char::from_u32(u32::from_str_radix(next(), 16).ok()?)?;
        let mut entry = Self::new(text.to_string().into(), Kind::Symbol, next());
        entry.codes = next();
        entry.keywords = next();
        entry.label = Some(next()).filter(|label| !label.is_empty());
        entry.terms = Terms::of(entry.name, entry.codes, entry.keywords);
        Some(entry)
    }

    fn kaomoji(line: &'static str, words: &'static str) -> Self {
        let (text, name) = line.split_once('\t').unwrap_or((line, line));
        let mut entry = Self::new(text.into(), Kind::Kaomoji, name);
        entry.keywords = words;
        entry.terms = Terms::of(name, "", words);
        entry
    }

    fn new(text: Box<str>, kind: Kind, name: &'static str) -> Self {
        Self {
            text,
            kind,
            name,
            version: "",
            label: None,
            base: None,
            children: 0,
            codes: "",
            keywords: "",
            emoticons: "",
            tones: "",
            terms: Terms::default(),
        }
    }
}

impl Terms {
    fn of(name: &str, codes: &str, keywords: &'static str) -> Self {
        let is_normal =
            |byte: u8| byte.is_ascii() && !byte.is_ascii_uppercase() && !b"_-:,'".contains(&byte);
        let codes = codes.split(' ').filter(|code| !code.is_empty());
        Self {
            name: normal(name).into(),
            codes: codes.map(|code| normal(code).into()).collect(),
            // Most of them are normal as they are in the table.
            keywords: if keywords.bytes().all(is_normal) {
                Cow::Borrowed(keywords)
            } else {
                let words: Vec<_> = keywords.split(';').map(normal).collect();
                Cow::Owned(words.join(";"))
            },
            aliases: Vec::new(),
        }
    }
}

/// The text that a line of `aliases.txt` is about.
fn alias_text(field: &str) -> Cow<'_, str> {
    let code = field.strip_prefix("U+");
    let c = code.and_then(|code| char::from_u32(u32::from_str_radix(code, 16).ok()?));
    c.map_or(Cow::Borrowed(field), |c| Cow::Owned(c.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_alias_belongs_to_an_entry() {
        let catalog = Catalog::get();
        let mut seen = std::collections::HashSet::new();
        for line in ALIASES.lines().filter(|line| !line.starts_with("! ")) {
            let (field, aliases) = line.split_once('\t').unwrap_or_else(|| panic!("{line}"));
            let text = alias_text(field);
            let index = catalog.find(&text).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(catalog.entries()[index].text(), text, "{line}");
            assert!(seen.insert(index), "{line} twice");
            assert!(aliases.split(';').all(|alias| !alias.is_empty()), "{line}");
        }
    }

    #[test]
    fn accents_and_apostrophes_do_not_matter() {
        assert_eq!(normal("Café_NAÏVE-señor"), "cafe naive senor");
        assert_eq!(normal("chef\u{2019}s kiss"), normal("chef's kiss"));
        assert_eq!(normal(":flag_ua:"), "flag ua");
    }
}
