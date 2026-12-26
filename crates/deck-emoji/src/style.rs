//! Text in the letters of another style.
//!
//! Unicode has whole alphabets for mathematics, enclosed letters, flags and phonetics, which people
//! use to write text that looks different where no font can be chosen. `data/styles.txt` has the
//! ones that exist, taken from the names and decompositions of the standard, so that letters outside
//! of the regular block (ℬ, ℎ, ℭ, ℤ) are the right ones. Only characters of Unicode 16 and older
//! are used, since whoever reads the text needs a font with them.
//!
//! Each style converts the characters it has and keeps the rest.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;
use unicode_segmentation::UnicodeSegmentation as _;

const TABLES: &str = include_str!("../data/styles.txt");

/// Keeps two regional indicators from joining into a flag.
const APART: char = '\u{200b}';
/// More than this is not converted.
pub const MAX_CHARS: usize = 2000;

/// How a style is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Make {
    /// Letters from the table with this name.
    Table(&'static str),
    /// The same, with capitals for small letters, because there are no others.
    Capitals(&'static str),
    Regional,
    Keycaps,
    UpsideDown,
    Mirrored,
    /// Every character with this mark on it, spaces included.
    Mark(char),
    Wide,
    Zalgo,
}

/// A way to write text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    /// Identifies it.
    pub id: &'static str,
    /// Its name.
    pub title: &'static str,
    make: Make,
}

/// A text in a style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Styled {
    /// The style.
    pub style: &'static Style,
    /// The text.
    pub text: String,
}

const fn style(id: &'static str, title: &'static str, make: Make) -> Style {
    Style { id, title, make }
}

/// Every style, in the order of the list.
pub const STYLES: [Style; 30] = [
    style("regional", "Regional indicators", Make::Regional),
    style("keycap", "Keycaps", Make::Keycaps),
    style("circled", "Bubble", Make::Table("circled")),
    style(
        "negative-circled",
        "Bubble, filled",
        Make::Capitals("negative-circled"),
    ),
    style("squared", "Squared", Make::Capitals("squared")),
    style(
        "negative-squared",
        "Squared, filled",
        Make::Capitals("negative-squared"),
    ),
    style(
        "parenthesized",
        "Parenthesized",
        Make::Table("parenthesized"),
    ),
    style("fullwidth", "Fullwidth", Make::Table("fullwidth")),
    style("bold", "Bold", Make::Table("bold")),
    style("italic", "Italic", Make::Table("italic")),
    style("bold-italic", "Bold italic", Make::Table("bold-italic")),
    style("script", "Script", Make::Table("script")),
    style("bold-script", "Bold script", Make::Table("bold-script")),
    style("fraktur", "Fraktur", Make::Table("fraktur")),
    style("bold-fraktur", "Bold fraktur", Make::Table("bold-fraktur")),
    style(
        "double-struck",
        "Double-struck",
        Make::Table("double-struck"),
    ),
    style("sans", "Sans-serif", Make::Table("sans")),
    style("sans-bold", "Sans-serif bold", Make::Table("sans-bold")),
    style(
        "sans-italic",
        "Sans-serif italic",
        Make::Table("sans-italic"),
    ),
    style(
        "sans-bold-italic",
        "Sans-serif bold italic",
        Make::Table("sans-bold-italic"),
    ),
    style("monospace", "Monospace", Make::Table("monospace")),
    style(
        "small-capitals",
        "Small capitals",
        Make::Table("small-capitals"),
    ),
    style("superscript", "Superscript", Make::Table("superscript")),
    style("subscript", "Subscript", Make::Table("subscript")),
    style("upside-down", "Upside down", Make::UpsideDown),
    style("strikethrough", "Strikethrough", Make::Mark('\u{336}')),
    style("underline", "Underline", Make::Mark('\u{332}')),
    style("wide", "Wide", Make::Wide),
    style("mirrored", "Mirrored", Make::Mirrored),
    style("zalgo", "Zalgo, light", Make::Zalgo),
];

/// Turned by half a circle. The other direction is read from the same pairs.
const TURNED: &str = "aɐbqcɔdpeǝfɟgƃhɥiᴉjɾkʞlꞁmɯnurɹtʇvʌwʍyʎ\
    A∀BꓭCƆDᗡEƎFℲG⅁JſKꓘLꓶMWPԀQꝹRꓤTꓕU∩VΛY⅄2↊3↋4ㄣ5ဌ697ㄥ\
    .˙,'?¿!¡\"„&⅋_‾;⸵()[]{}<>";

/// The letters and digits that look the same turned.
const SAME_TURNED: &str = "HINOSXZosxz018";

/// As a mirror shows it.
const MIRRORED: &str = "aɒbdcɔeɘfʇgǫhʜjꞁkʞnᴎpqrɿsƨtƚyʏzƹ\
    BᙠCƆDᗡEƎFꟻGᎮJႱKꓘL⅃NИPꟼQỌRЯSƧZƸ2ς3Ɛ()[]{}<>?⸮/\\";

/// The letters and digits that look the same in a mirror.
const SAME_MIRRORED: &str = "AHIMOTUVWXYilmovwx018";

type Letters = HashMap<char, char>;

static LETTERS: LazyLock<HashMap<&str, Letters>> = LazyLock::new(|| {
    let lines = TABLES.lines().filter(|line| !line.starts_with('!'));
    let tables = lines.filter_map(|line| {
        let mut fields = line.split('\t');
        let (name, plain, styled) = (fields.next()?, fields.next()?, fields.next()?);
        Some((name, plain.chars().zip(styled.chars()).collect()))
    });
    tables.collect()
});

/// Both directions of a table of pairs.
fn pairs(table: &str) -> Letters {
    let chars: Vec<char> = table.chars().collect();
    let mut letters = Letters::new();
    let (pairs, _) = chars.as_chunks::<2>();
    for [from, to] in pairs {
        letters.insert(*from, *to);
    }
    for [from, to] in pairs {
        letters.entry(*to).or_insert(*from);
    }
    letters
}

static TURNS: LazyLock<Letters> = LazyLock::new(|| pairs(TURNED));
static MIRRORS: LazyLock<Letters> = LazyLock::new(|| pairs(MIRRORED));

impl Style {
    /// The style with this id.
    pub fn find(id: &str) -> Option<&'static Self> {
        STYLES.iter().find(|style| style.id == id)
    }

    /// Whether the name of the style is true for this text. Letters that cannot be turned, such as
    /// Cyrillic ones, would only change their order.
    fn is_for(&self, text: &str) -> bool {
        let (table, same) = match self.make {
            Make::UpsideDown => (&TURNS, SAME_TURNED),
            Make::Mirrored => (&MIRRORS, SAME_MIRRORED),
            _ => return true,
        };
        let mut letters = text.nfd().filter(|c| c.is_alphanumeric());
        letters.any(|c| table.contains_key(&c) || same.contains(c))
    }

    /// The text in this style. What the style has no character for stays as it is.
    pub fn apply(&self, text: &str) -> String {
        match self.make {
            Make::Table(table) => letters(text, |c| LETTERS.get(table)?.get(&c).copied()),
            Make::Capitals(table) => letters(text, |c| {
                let table = LETTERS.get(table)?;
                let small = || table.get(&c.to_ascii_uppercase());
                table.get(&c).or_else(small).copied()
            }),
            Make::Regional => regional(text),
            Make::Keycaps => keycaps(text),
            Make::UpsideDown => backwards(text, &TURNS),
            Make::Mirrored => backwards(text, &MIRRORS),
            Make::Mark(mark) => marked(text, |_, grapheme| {
                let is_break = grapheme.contains(['\n', '\r']);
                (!is_break).then(|| mark.to_string())
            }),
            Make::Wide => wide(text),
            Make::Zalgo => marked(text, |place, grapheme| {
                let is_letter = grapheme.chars().next().is_some_and(char::is_alphanumeric);
                is_letter.then(|| zalgo(place, grapheme))
            }),
        }
    }
}

/// The text in every style that says something new about it, in the order of [`STYLES`]: not the
/// ones that leave it as it is, nor the ones that make the same of it as an earlier one.
pub fn styled(text: &str) -> impl Iterator<Item = Styled> + use<> {
    let text: String = text.trim().chars().take(MAX_CHARS).collect();
    let mut seen = HashSet::from([text.clone()]);
    STYLES.iter().filter_map(move |style| {
        let made = style.is_for(&text).then(|| style.apply(&text))?;
        seen.insert(made.clone())
            .then_some(Styled { style, text: made })
    })
}

/// Whether there is something to style: a letter or a digit that is not part of an emoji.
pub fn is_plain_text(text: &str) -> bool {
    text.graphemes(true).any(|grapheme| {
        let mut chars = grapheme.chars();
        chars.next().is_some_and(char::is_alphanumeric) && !chars.any(|c| c == '\u{20e3}')
    })
}

/// Replaces characters one by one. An accented letter without a counterpart becomes its base letter
/// in the style with the accent on it.
fn letters(text: &str, of: impl Fn(char) -> Option<char>) -> String {
    let mut out = String::with_capacity(text.len() * 4);
    for c in text.chars() {
        if let Some(styled) = of(c) {
            out.push(styled);
            continue;
        }
        let mut parts = std::iter::once(c).nfd();
        let base = parts.next().filter(|base| *base != c).and_then(&of);
        match base {
            Some(base) => {
                out.push(base);
                out.extend(parts);
            }
            None => out.push(c),
        }
    }
    out
}

fn regional(text: &str) -> String {
    let table = LETTERS.get("regional");
    let is_letter = |c: &char| ('\u{1f1e6}'..='\u{1f1ff}').contains(c);
    let mut out = String::new();
    // Whether the last character was made here.
    let mut was_made = false;
    for c in text.chars() {
        let made = table.and_then(|table| table.get(&c.to_ascii_uppercase()));
        let letter = made.copied().unwrap_or(c);
        // Flags that are in the text stay: only what was made here is kept apart.
        if (made.is_some() || was_made) && is_letter(&letter) && out.ends_with(|c| is_letter(&c)) {
            out.push(APART);
        }
        out.push(letter);
        was_made = made.is_some();
    }
    out
}

fn keycaps(text: &str) -> String {
    let mut out = String::new();
    for grapheme in text.graphemes(true) {
        out.push_str(grapheme);
        if grapheme.len() == 1
            && grapheme.contains(|c: char| c.is_ascii_digit() || "#*".contains(c))
        {
            out.push_str("\u{fe0f}\u{20e3}");
        }
    }
    out
}

/// The parts of a text that are keycaps such as 1️⃣, with neighbors as one, by their bytes.
pub fn keycap_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (start, grapheme) in text.grapheme_indices(true) {
        if !grapheme.ends_with('\u{20e3}') {
            continue;
        }
        let end = start + grapheme.len();
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
    ranges
}

fn backwards(text: &str, table: &Letters) -> String {
    let lines = text.split('\n').map(|line| {
        let turned = line
            .graphemes(true)
            .rev()
            .map(|grapheme| letters(grapheme, |c| table.get(&c).copied()));
        turned.collect::<String>()
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Puts marks behind every character that `mark` returns some for.
fn marked(text: &str, mark: impl Fn(usize, &str) -> Option<String>) -> String {
    let mut out = String::new();
    for (place, grapheme) in text.graphemes(true).enumerate() {
        out.push_str(grapheme);
        out.extend(mark(place, grapheme));
    }
    out
}

fn wide(text: &str) -> String {
    let mut out = String::new();
    let mut inside_line = false;
    for grapheme in text.graphemes(true) {
        let is_break = grapheme.contains(['\n', '\r']);
        if inside_line && !is_break {
            out.push(' ');
        }
        out.push_str(grapheme);
        inside_line = !is_break;
    }
    out
}

/// One mark above and sometimes one below, always the same for the same text.
fn zalgo(place: usize, grapheme: &str) -> String {
    const ABOVE: [char; 6] = [
        '\u{30d}', '\u{30e}', '\u{311}', '\u{306}', '\u{35b}', '\u{33e}',
    ];
    const BELOW: [char; 6] = [
        '\u{316}', '\u{317}', '\u{324}', '\u{32f}', '\u{34e}', '\u{35c}',
    ];
    let seed = grapheme.bytes().fold(place * 7 + 3, |seed, byte| {
        seed.wrapping_mul(31).wrapping_add(byte.into())
    });
    let mut marks = String::from(ABOVE[seed % ABOVE.len()]);
    if seed % 3 != 0 {
        marks.push(BELOW[seed / 7 % BELOW.len()]);
    }
    debug_assert!(marks.chars().all(is_combining_mark));
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
    const UPPER: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const DIGITS: &str = "0123456789";

    fn apply(id: &str, text: &str) -> String {
        Style::find(id).unwrap().apply(text)
    }

    /// Every style over the alphabet and the digits, written out. An empty text means that the style
    /// leaves them as they are.
    #[test]
    fn every_style_over_the_whole_alphabet() {
        let expected: &[(&str, &str, &str, &str)] = &[
            (
                "circled",
                "ⓐⓑⓒⓓⓔⓕⓖⓗⓘⓙⓚⓛⓜⓝⓞⓟⓠⓡⓢⓣⓤⓥⓦⓧⓨⓩ",
                "ⒶⒷⒸⒹⒺⒻⒼⒽⒾⒿⓀⓁⓂⓃⓄⓅⓆⓇⓈⓉⓊⓋⓌⓍⓎⓏ",
                "⓪①②③④⑤⑥⑦⑧⑨",
            ),
            (
                "negative-circled",
                "🅐🅑🅒🅓🅔🅕🅖🅗🅘🅙🅚🅛🅜🅝🅞🅟🅠🅡🅢🅣🅤🅥🅦🅧🅨🅩",
                "🅐🅑🅒🅓🅔🅕🅖🅗🅘🅙🅚🅛🅜🅝🅞🅟🅠🅡🅢🅣🅤🅥🅦🅧🅨🅩",
                "⓿❶❷❸❹❺❻❼❽❾",
            ),
            (
                "squared",
                "🄰🄱🄲🄳🄴🄵🄶🄷🄸🄹🄺🄻🄼🄽🄾🄿🅀🅁🅂🅃🅄🅅🅆🅇🅈🅉",
                "🄰🄱🄲🄳🄴🄵🄶🄷🄸🄹🄺🄻🄼🄽🄾🄿🅀🅁🅂🅃🅄🅅🅆🅇🅈🅉",
                "",
            ),
            (
                "negative-squared",
                "🅰🅱🅲🅳🅴🅵🅶🅷🅸🅹🅺🅻🅼🅽🅾🅿🆀🆁🆂🆃🆄🆅🆆🆇🆈🆉",
                "🅰🅱🅲🅳🅴🅵🅶🅷🅸🅹🅺🅻🅼🅽🅾🅿🆀🆁🆂🆃🆄🆅🆆🆇🆈🆉",
                "",
            ),
            (
                "parenthesized",
                "⒜⒝⒞⒟⒠⒡⒢⒣⒤⒥⒦⒧⒨⒩⒪⒫⒬⒭⒮⒯⒰⒱⒲⒳⒴⒵",
                "🄐🄑🄒🄓🄔🄕🄖🄗🄘🄙🄚🄛🄜🄝🄞🄟🄠🄡🄢🄣🄤🄥🄦🄧🄨🄩",
                "0⑴⑵⑶⑷⑸⑹⑺⑻⑼",
            ),
            (
                "fullwidth",
                "ａｂｃｄｅｆｇｈｉｊｋｌｍｎｏｐｑｒｓｔｕｖｗｘｙｚ",
                "ＡＢＣＤＥＦＧＨＩＪＫＬＭＮＯＰＱＲＳＴＵＶＷＸＹＺ",
                "０１２３４５６７８９",
            ),
            (
                "bold",
                "𝐚𝐛𝐜𝐝𝐞𝐟𝐠𝐡𝐢𝐣𝐤𝐥𝐦𝐧𝐨𝐩𝐪𝐫𝐬𝐭𝐮𝐯𝐰𝐱𝐲𝐳",
                "𝐀𝐁𝐂𝐃𝐄𝐅𝐆𝐇𝐈𝐉𝐊𝐋𝐌𝐍𝐎𝐏𝐐𝐑𝐒𝐓𝐔𝐕𝐖𝐗𝐘𝐙",
                "𝟎𝟏𝟐𝟑𝟒𝟓𝟔𝟕𝟖𝟗",
            ),
            (
                "italic",
                "𝑎𝑏𝑐𝑑𝑒𝑓𝑔ℎ𝑖𝑗𝑘𝑙𝑚𝑛𝑜𝑝𝑞𝑟𝑠𝑡𝑢𝑣𝑤𝑥𝑦𝑧",
                "𝐴𝐵𝐶𝐷𝐸𝐹𝐺𝐻𝐼𝐽𝐾𝐿𝑀𝑁𝑂𝑃𝑄𝑅𝑆𝑇𝑈𝑉𝑊𝑋𝑌𝑍",
                "",
            ),
            (
                "bold-italic",
                "𝒂𝒃𝒄𝒅𝒆𝒇𝒈𝒉𝒊𝒋𝒌𝒍𝒎𝒏𝒐𝒑𝒒𝒓𝒔𝒕𝒖𝒗𝒘𝒙𝒚𝒛",
                "𝑨𝑩𝑪𝑫𝑬𝑭𝑮𝑯𝑰𝑱𝑲𝑳𝑴𝑵𝑶𝑷𝑸𝑹𝑺𝑻𝑼𝑽𝑾𝑿𝒀𝒁",
                "",
            ),
            (
                "script",
                "𝒶𝒷𝒸𝒹ℯ𝒻ℊ𝒽𝒾𝒿𝓀ℓ𝓂𝓃ℴ𝓅𝓆𝓇𝓈𝓉𝓊𝓋𝓌𝓍𝓎𝓏",
                "𝒜ℬ𝒞𝒟ℰℱ𝒢ℋℐ𝒥𝒦ℒℳ𝒩𝒪𝒫𝒬ℛ𝒮𝒯𝒰𝒱𝒲𝒳𝒴𝒵",
                "",
            ),
            (
                "bold-script",
                "𝓪𝓫𝓬𝓭𝓮𝓯𝓰𝓱𝓲𝓳𝓴𝓵𝓶𝓷𝓸𝓹𝓺𝓻𝓼𝓽𝓾𝓿𝔀𝔁𝔂𝔃",
                "𝓐𝓑𝓒𝓓𝓔𝓕𝓖𝓗𝓘𝓙𝓚𝓛𝓜𝓝𝓞𝓟𝓠𝓡𝓢𝓣𝓤𝓥𝓦𝓧𝓨𝓩",
                "",
            ),
            (
                "fraktur",
                "𝔞𝔟𝔠𝔡𝔢𝔣𝔤𝔥𝔦𝔧𝔨𝔩𝔪𝔫𝔬𝔭𝔮𝔯𝔰𝔱𝔲𝔳𝔴𝔵𝔶𝔷",
                "𝔄𝔅ℭ𝔇𝔈𝔉𝔊ℌℑ𝔍𝔎𝔏𝔐𝔑𝔒𝔓𝔔ℜ𝔖𝔗𝔘𝔙𝔚𝔛𝔜ℨ",
                "",
            ),
            (
                "bold-fraktur",
                "𝖆𝖇𝖈𝖉𝖊𝖋𝖌𝖍𝖎𝖏𝖐𝖑𝖒𝖓𝖔𝖕𝖖𝖗𝖘𝖙𝖚𝖛𝖜𝖝𝖞𝖟",
                "𝕬𝕭𝕮𝕯𝕰𝕱𝕲𝕳𝕴𝕵𝕶𝕷𝕸𝕹𝕺𝕻𝕼𝕽𝕾𝕿𝖀𝖁𝖂𝖃𝖄𝖅",
                "",
            ),
            (
                "double-struck",
                "𝕒𝕓𝕔𝕕𝕖𝕗𝕘𝕙𝕚𝕛𝕜𝕝𝕞𝕟𝕠𝕡𝕢𝕣𝕤𝕥𝕦𝕧𝕨𝕩𝕪𝕫",
                "𝔸𝔹ℂ𝔻𝔼𝔽𝔾ℍ𝕀𝕁𝕂𝕃𝕄ℕ𝕆ℙℚℝ𝕊𝕋𝕌𝕍𝕎𝕏𝕐ℤ",
                "𝟘𝟙𝟚𝟛𝟜𝟝𝟞𝟟𝟠𝟡",
            ),
            (
                "sans",
                "𝖺𝖻𝖼𝖽𝖾𝖿𝗀𝗁𝗂𝗃𝗄𝗅𝗆𝗇𝗈𝗉𝗊𝗋𝗌𝗍𝗎𝗏𝗐𝗑𝗒𝗓",
                "𝖠𝖡𝖢𝖣𝖤𝖥𝖦𝖧𝖨𝖩𝖪𝖫𝖬𝖭𝖮𝖯𝖰𝖱𝖲𝖳𝖴𝖵𝖶𝖷𝖸𝖹",
                "𝟢𝟣𝟤𝟥𝟦𝟧𝟨𝟩𝟪𝟫",
            ),
            (
                "sans-bold",
                "𝗮𝗯𝗰𝗱𝗲𝗳𝗴𝗵𝗶𝗷𝗸𝗹𝗺𝗻𝗼𝗽𝗾𝗿𝘀𝘁𝘂𝘃𝘄𝘅𝘆𝘇",
                "𝗔𝗕𝗖𝗗𝗘𝗙𝗚𝗛𝗜𝗝𝗞𝗟𝗠𝗡𝗢𝗣𝗤𝗥𝗦𝗧𝗨𝗩𝗪𝗫𝗬𝗭",
                "𝟬𝟭𝟮𝟯𝟰𝟱𝟲𝟳𝟴𝟵",
            ),
            (
                "sans-italic",
                "𝘢𝘣𝘤𝘥𝘦𝘧𝘨𝘩𝘪𝘫𝘬𝘭𝘮𝘯𝘰𝘱𝘲𝘳𝘴𝘵𝘶𝘷𝘸𝘹𝘺𝘻",
                "𝘈𝘉𝘊𝘋𝘌𝘍𝘎𝘏𝘐𝘑𝘒𝘓𝘔𝘕𝘖𝘗𝘘𝘙𝘚𝘛𝘜𝘝𝘞𝘟𝘠𝘡",
                "",
            ),
            (
                "sans-bold-italic",
                "𝙖𝙗𝙘𝙙𝙚𝙛𝙜𝙝𝙞𝙟𝙠𝙡𝙢𝙣𝙤𝙥𝙦𝙧𝙨𝙩𝙪𝙫𝙬𝙭𝙮𝙯",
                "𝘼𝘽𝘾𝘿𝙀𝙁𝙂𝙃𝙄𝙅𝙆𝙇𝙈𝙉𝙊𝙋𝙌𝙍𝙎𝙏𝙐𝙑𝙒𝙓𝙔𝙕",
                "",
            ),
            (
                "monospace",
                "𝚊𝚋𝚌𝚍𝚎𝚏𝚐𝚑𝚒𝚓𝚔𝚕𝚖𝚗𝚘𝚙𝚚𝚛𝚜𝚝𝚞𝚟𝚠𝚡𝚢𝚣",
                "𝙰𝙱𝙲𝙳𝙴𝙵𝙶𝙷𝙸𝙹𝙺𝙻𝙼𝙽𝙾𝙿𝚀𝚁𝚂𝚃𝚄𝚅𝚆𝚇𝚈𝚉",
                "𝟶𝟷𝟸𝟹𝟺𝟻𝟼𝟽𝟾𝟿",
            ),
            ("small-capitals", "ᴀʙᴄᴅᴇꜰɢʜɪᴊᴋʟᴍɴᴏᴘꞯʀꜱᴛᴜᴠᴡxʏᴢ", "", ""),
            (
                "superscript",
                "ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖ𐞥ʳˢᵗᵘᵛʷˣʸᶻ",
                "ᴬᴮꟲᴰᴱꟳᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾꟴᴿSᵀᵁⱽᵂXYZ",
                "⁰¹²³⁴⁵⁶⁷⁸⁹",
            ),
            ("subscript", "ₐbcdₑfgₕᵢⱼₖₗₘₙₒₚqᵣₛₜᵤᵥwₓyz", "", "₀₁₂₃₄₅₆₇₈₉"),
            (
                "upside-down",
                "zʎxʍʌnʇsɹbdouɯꞁʞɾᴉɥƃɟǝpɔqɐ",
                "Z⅄XMΛ∩ꓕSꓤꝹԀONWꓶꓘſIH⅁ℲƎᗡƆꓭ∀",
                "68ㄥ9ဌㄣ↋↊10",
            ),
            (
                "mirrored",
                "ƹʏxwvuƚƨɿpqoᴎmlʞꞁiʜǫʇɘbɔdɒ",
                "ƸYXWVUTƧЯỌꟼOИM⅃ꓘႱIHᎮꟻƎᗡƆᙠA",
                "987654Ɛς10",
            ),
        ];
        for (id, lower, upper, digits) in expected {
            let or =
                |text: &str, plain: &str| if text.is_empty() { plain } else { text }.to_owned();
            assert_eq!(apply(id, LOWER), or(lower, LOWER), "{id}");
            assert_eq!(apply(id, UPPER), or(upper, UPPER), "{id}");
            assert_eq!(apply(id, DIGITS), or(digits, DIGITS), "{id}");
        }
        // The others put something to each character.
        let with = |id: &str, mark: &str| {
            for text in [LOWER, UPPER, DIGITS] {
                let marked: String = text.chars().map(|c| format!("{c}{mark}")).collect();
                assert_eq!(apply(id, text), marked, "{id}");
            }
        };
        with("strikethrough", "\u{336}");
        with("underline", "\u{332}");
        for text in [LOWER, UPPER, DIGITS] {
            let spaced: Vec<String> = text.chars().map(String::from).collect();
            assert_eq!(apply("wide", text), spaced.join(" "));
            let zalgo = apply("zalgo", text);
            let bare: String = zalgo.chars().filter(|c| !is_combining_mark(*c)).collect();
            assert_eq!(bare, text);
            let marks = zalgo.chars().count() - text.len();
            assert!((text.len()..=2 * text.len()).contains(&marks));
            assert_eq!(apply("zalgo", text), zalgo, "it does not change");
        }
        let regional: Vec<String> = ('🇦'..='🇿').map(String::from).collect();
        assert_eq!(apply("regional", LOWER), regional.join("\u{200b}"));
        assert_eq!(apply("regional", UPPER), regional.join("\u{200b}"));
        assert_eq!(apply("regional", DIGITS), DIGITS);
        assert_eq!(apply("keycap", LOWER), LOWER);
        assert_eq!(apply("keycap", UPPER), UPPER);
        assert_eq!(apply("keycap", DIGITS), "0️⃣1️⃣2️⃣3️⃣4️⃣5️⃣6️⃣7️⃣8️⃣9️⃣");
        // Nothing is left out of this test.
        let others = [
            "strikethrough",
            "underline",
            "wide",
            "zalgo",
            "regional",
            "keycap",
        ];
        assert_eq!(expected.len() + others.len(), STYLES.len());
    }

    #[test]
    fn the_examples_of_the_user() {
        assert_eq!(
            apply("regional", "hello world"),
            "🇭\u{200b}🇪\u{200b}🇱\u{200b}🇱\u{200b}🇴 🇼\u{200b}🇴\u{200b}🇷\u{200b}🇱\u{200b}🇩"
        );
        assert_eq!(apply("bold-script", "hello world"), "𝓱𝓮𝓵𝓵𝓸 𝔀𝓸𝓻𝓵𝓭");
        assert_eq!(apply("keycap", "123"), "1️⃣2️⃣3️⃣");
        assert_eq!(apply("wide", "hello world"), "h e l l o   w o r l d");
        assert_eq!(apply("upside-down", "hello world"), "pꞁɹoʍ oꞁꞁǝɥ");
    }

    #[test]
    fn a_style_that_changes_nothing_is_not_listed() {
        let ids = |text: &str| styled(text).map(|it| it.style.id).collect::<Vec<_>>();
        let digits = ids("123");
        assert_eq!(digits[0], "keycap");
        for id in [
            "regional",
            "squared",
            "italic",
            "script",
            "fraktur",
            "small-capitals",
        ] {
            assert!(!digits.contains(&id), "{id}");
        }
        let words = ids("hello world");
        assert!(!words.contains(&"keycap"));
        assert_eq!(words[0], "regional");
        assert_eq!(*words.last().unwrap(), "zalgo");
        assert!(styled("").next().is_none());
        for made in styled("oxo HOH 1").chain(styled("a")) {
            assert_ne!(made.text, "oxo HOH 1");
        }
    }

    #[test]
    fn the_rest_is_kept() {
        assert_eq!(apply("bold", "é, ß 語 😀!"), "𝐞\u{301}, ß 語 😀!");
        assert_eq!(apply("bold", "Σπ"), "𝚺𝛑");
        assert_eq!(apply("strikethrough", "a\nb"), "a\u{336}\nb\u{336}");
        assert_eq!(apply("wide", "a👩‍🚀b"), "a 👩‍🚀 b");
        assert_eq!(apply("upside-down", "ab\ncd"), "qɐ\npɔ");
        assert_eq!(apply("fullwidth", "a-b"), "ａ－ｂ");
        assert_eq!(apply("keycap", "#1"), "#️⃣1️⃣");
    }

    #[test]
    fn upside_down_twice_is_the_same() {
        for text in [LOWER, UPPER, "hello, world? (yes!)"] {
            let twice = apply("upside-down", &apply("upside-down", text));
            assert_eq!(twice, text);
        }
    }

    #[test]
    fn brackets_stay_brackets_of_their_kind() {
        assert_eq!(apply("upside-down", "(yes!) [a] {b}"), "{q} [ɐ] (¡sǝʎ)");
        assert_eq!(apply("mirrored", "(yes!) [a] {b}"), "{d} [ɒ] (!ƨɘʏ)");
        assert_eq!(apply("upside-down", "<4;"), "⸵ㄣ>");
    }

    #[test]
    fn no_style_turns_a_line_from_right_to_left() {
        // The blocks of characters that are written that way, and the mark for it.
        let is_right_to_left = |c: char| {
            matches!(c, '\u{590}'..='\u{8ff}' | '\u{200f}' | '\u{202b}' | '\u{202e}' | '\u{2067}'
                | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}' | '\u{10800}'..='\u{10fff}'
                | '\u{1e800}'..='\u{1efff}')
        };
        let ascii: String = (' '..='~').collect();
        for style in &STYLES {
            let made = style.apply(&ascii);
            let wrong: Vec<char> = made.chars().filter(|c| is_right_to_left(*c)).collect();
            assert!(wrong.is_empty(), "{}: {wrong:?}", style.id);
        }
    }

    #[test]
    fn regional_letters_never_join_into_a_flag() {
        let apart = "🇺\u{200b}🇸";
        for text in ["us", "🇺s", "U🇸"] {
            assert_eq!(apply("regional", text), apart, "{text}");
        }
        // A flag that is in the text stays one.
        assert_eq!(apply("regional", "🇺🇸a"), "🇺🇸\u{200b}🇦");
        assert_eq!(apply("regional", "a🇺🇸"), "🇦\u{200b}🇺🇸");
    }

    #[test]
    fn letters_that_cannot_be_turned_are_not_only_reversed() {
        let ids = |text: &str| styled(text).map(|it| it.style.id).collect::<Vec<_>>();
        for text in ["привет", "(привет!)", "语"] {
            let ids = ids(text);
            assert!(!ids.contains(&"upside-down"), "{text}: {ids:?}");
            assert!(!ids.contains(&"mirrored"), "{text}: {ids:?}");
        }
        for text in ["hello", "HI SOX", "é"] {
            assert!(ids(text).contains(&"upside-down"), "{text}");
        }
        for text in ["hello", "HI SOX", "1234", "xo xo ox"] {
            let made: Vec<_> = styled(text).map(|it| it.text).collect();
            let different: HashSet<_> = made.iter().collect();
            assert_eq!(different.len(), made.len(), "{made:?}");
        }
    }

    #[test]
    fn keycaps_are_found_among_letters() {
        let text = apply("keycap", "ab 12 c3");
        let found: Vec<&str> = (keycap_ranges(&text).into_iter())
            .map(|range| &text[range])
            .collect();
        assert_eq!(found, ["1️⃣2️⃣", "3️⃣"]);
        assert!(keycap_ranges("ab").is_empty());
    }

    #[test]
    fn knows_plain_text() {
        for text in ["hello", "123", "привет", "a😀"] {
            assert!(is_plain_text(text), "{text}");
        }
        for text in ["", " ", ":)", "😀", "1️⃣", "→"] {
            assert!(!is_plain_text(text), "{text}");
        }
    }
}
