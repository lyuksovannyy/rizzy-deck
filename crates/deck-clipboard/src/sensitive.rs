//! Finding what should not be read over somebody's shoulder in a text: addresses and credentials.
//!
//! These are pure functions of the text. [`find`] says where something is, and [`Masked`] is the text
//! as it may be shown, with dots in these places. Both are for the screen only: what is searched, kept
//! and pasted is the text itself.
//!
//! What is hidden, and what stays to tell one from another:
//!
//! | What | Shown |
//! |---|---|
//! | E-mail address | `jo•••••@•••••.com` |
//! | Key block (`-----BEGIN … PRIVATE KEY-----`) | its first and last line |
//! | JSON web token | `eyJ••••••••` |
//! | Token of a known shape (`ghp_…`, `sk-…`, `AKIA…`) | its prefix |
//! | Payment card number | `••••••••1111` |
//! | Password in an address (`https://me:…@host`) | nothing of it |
//!
//! The number of dots never depends on what is behind them. Of the name in an e-mail address the
//! first two characters are shown if it has six or more, the first one if it has three to five, and
//! none of a shorter one. A tag (`name+tag@`) does not count and is not shown. Of the domain only the
//! last part is shown, if that has at most four letters. In a link the "@" may be written `%40`.
//!
//! Anything that is not surely one of these is left alone: hashes, UUIDs, long numbers, `icon@2x.png`,
//! `getty@tty1.service`, the `git@host:` of a repository, and where an `ssh` command goes to.

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use std::ops::Range;

/// What stands for each hidden character.
const DOT: char = '\u{2022}';
/// The dots of a part of an e-mail address.
const FEW: usize = 5;
/// The dots of everything else.
const MANY: usize = 8;

/// How far behind the part that is shown to look, for a token that starts in it. Every shape but that
/// of a JSON web token is surely known by then.
const BEYOND: usize = 1024;

/// What was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    /// An e-mail address.
    Email,
    /// What is between the first and the last line of a private key.
    PrivateKey,
    /// A JSON web token, an API key or an access token.
    Token,
    /// The number of a payment card.
    Card,
    /// The password in the address of a server.
    UrlPassword,
}

/// A sensitive part of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// Where it is, in bytes.
    pub range: Range<usize>,
    /// What it is.
    pub what: What,
    /// How many bytes at its start may be shown, because they are the same for all of them.
    prefix: usize,
}

/// Every sensitive part of a text, in order and without overlaps.
pub fn find(text: &str) -> Vec<Span> {
    find_in(text, false)
}

fn find_in(text: &str, is_cut: bool) -> Vec<Span> {
    let mut found: Vec<Span> = Vec::new();
    // The first ones win where two overlap: they are larger, or surer.
    let all = (private_keys(text, is_cut).into_iter())
        .chain(url_passwords(text))
        .chain(tokens(text, is_cut))
        .chain(cards(text))
        .chain(emails(text));
    for span in all {
        let at = found.partition_point(|other| other.range.start < span.range.start);
        let is_free = (at == 0 || found[at - 1].range.end <= span.range.start)
            && (found.get(at)).is_none_or(|next| span.range.end <= next.range.start);
        if is_free {
            found.insert(at, span);
        }
    }
    found
}

/// A text as it may be shown.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Masked {
    /// The text, with dots for what is hidden.
    pub text: String,
    /// Where the dots are, in bytes of [`Self::text`].
    pub hidden: Vec<Range<usize>>,
}

// What is not hidden does not belong into a log either.
impl std::fmt::Debug for Masked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (bytes, hidden) = (self.text.len(), self.hidden.len());
        write!(f, "Masked({bytes} bytes, {hidden} hidden)")
    }
}

impl Masked {
    /// The whole text with everything sensitive hidden.
    pub fn new(text: &str) -> Self {
        Self::start(text, text.len(), false)
    }

    /// The first `most` bytes of a text. `is_cut` says that `text` itself is only the start of a
    /// longer one, whose end may be in the middle of something sensitive.
    pub fn start(text: &str, most: usize, is_cut: bool) -> Self {
        let most = match is_cut {
            true => most.min(text.len().saturating_sub(BEYOND)),
            false => most,
        };
        let window = &text[..text.floor_char_boundary(most.saturating_add(BEYOND))];
        let is_cut = is_cut || window.len() < text.len();
        let end = window.floor_char_boundary(most);
        let mut masked = Self::default();
        let mut at = 0;
        for span in find_in(window, is_cut) {
            if span.range.start >= end {
                break;
            }
            masked.text.push_str(&window[at..span.range.start]);
            masked.hide(&window[span.range.clone()], &span);
            at = span.range.end;
        }
        masked.text.push_str(&window[at.min(end)..end]);
        masked
    }

    /// The first `most` bytes of a text as they are.
    pub fn plain(text: &str, most: usize) -> Self {
        Self {
            text: text[..text.floor_char_boundary(most)].to_owned(),
            hidden: Vec::new(),
        }
    }

    /// A secret: always the same dots.
    pub fn secret() -> Self {
        let mut masked = Self::default();
        masked.dots(MANY);
        masked
    }

    /// Whether something is hidden.
    pub fn is_hiding(&self) -> bool {
        !self.hidden.is_empty()
    }

    fn dots(&mut self, count: usize) {
        let start = self.text.len();
        self.text.extend(std::iter::repeat_n(DOT, count));
        self.hidden.push(start..self.text.len());
    }

    fn hide(&mut self, clear: &str, span: &Span) {
        self.text.push_str(&clear[..span.prefix]);
        match span.what {
            What::Email => {
                let (name, at, domain) = (clear.split_once('@'))
                    .map(|(name, domain)| (name, "@", domain))
                    .or_else(|| {
                        let (name, domain) = clear.split_once(ENCODED_AT)?;
                        Some((name, ENCODED_AT, domain))
                    })
                    .unwrap_or((clear, "@", ""));
                let own = name_without_tag(name);
                let shown = match own.chars().count() {
                    0..3 => 0,
                    3..6 => 1,
                    _ => 2,
                };
                self.text.extend(own.chars().take(shown));
                self.dots(FEW);
                self.text.push_str(at);
                self.dots(FEW);
                let last = domain.rsplit('.').next().unwrap_or_default();
                if last.chars().count() <= 4 {
                    self.text.push('.');
                    self.text.push_str(last);
                }
            }
            What::Card => {
                self.dots(MANY);
                let digits: Vec<char> = clear.chars().filter(char::is_ascii_digit).collect();
                self.text.extend(&digits[digits.len().saturating_sub(4)..]);
            }
            What::PrivateKey | What::Token | What::UrlPassword => self.dots(MANY),
        }
    }
}

/// What is between the first line of a private key and its last one, or the end of the text.
fn private_keys(text: &str, is_cut: bool) -> Vec<Span> {
    const BEGIN: &str = "-----BEGIN ";
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(begin) = text[at..].find(BEGIN).map(|begin| at + begin) {
        let label_start = begin + BEGIN.len();
        at = label_start;
        let Some(length) = text[label_start..].find("-----") else {
            break;
        };
        let label = &text[label_start..label_start + length];
        let is_label = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' ';
        // "PGP PRIVATE KEY BLOCK" ends otherwise.
        let is_key = label.ends_with("PRIVATE KEY") || label.ends_with("PRIVATE KEY BLOCK");
        if !is_key || !label.chars().all(is_label) {
            continue;
        }
        let start = label_start + length + "-----".len();
        let end = match text[start..].find("-----END ") {
            Some(end) => start + end,
            None => {
                // A key without its end, and not a sentence about keys.
                let first = text[start..].split_whitespace().next().unwrap_or_default();
                if !is_cut && first.len() < 20 && !first.ends_with(':') {
                    break;
                }
                text.len()
            }
        };
        at = end;
        let body = &text[start..end];
        // The line breaks around it stay, so that the lines do.
        let from = start + (body.len() - body.trim_start().len());
        let to = start + body.trim_end().len();
        if from < to {
            found.push(Span {
                range: from..to,
                what: What::PrivateKey,
                prefix: 0,
            });
        }
    }
    found
}

/// The characters around an address or a token in a text.
fn is_boundary(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>')
}

/// The start of the word before this place. Of a very long one it is a place in the middle.
fn word_start(text: &str, at: usize) -> usize {
    const LONGEST: usize = 512;
    let word = text[..at].char_indices().rev().take(LONGEST);
    let word = word.take_while(|(_, c)| !is_boundary(*c)).last();
    word.map_or(at, |(index, _)| index)
}

/// What is before the "@" at this place in the address of a server, as in `https://me:pass@host`.
fn user_info(text: &str, at: usize) -> Option<Range<usize>> {
    let start = word_start(text, at);
    let scheme = text[start..at].rfind("://")?;
    let from = start + scheme + "://".len();
    let info = &text[from..at];
    let Some(end) = info.find(['/', '?', '#']) else {
        return Some(from..at);
    };
    // The host ends there, unless it is a character of a password that should have been encoded:
    // what is behind the colon is no port then.
    let (name, rest) = info[..end].split_once(':')?;
    let is_host = name.starts_with('[')
        || rest.contains('@')
        || rest.bytes().all(|byte| byte.is_ascii_digit())
        || is_placeholder(rest);
    (!is_host).then_some(from..at)
}

/// Whether this stands for something that is put in later: `${TOKEN}`, `{token}`, `{{token}}` or
/// `$TOKEN`. A password may start in the same way.
fn is_placeholder(text: &str) -> bool {
    let is_name = |name: &str, is_letter: fn(&char) -> bool| {
        name.starts_with(|c: char| is_letter(&c) || c == '_')
            && (name.chars()).all(|c| is_letter(&c) || c.is_ascii_digit() || matches!(c, '_' | '.'))
    };
    let inside = text.strip_prefix('$').unwrap_or(text);
    let inside = inside.strip_prefix('{').and_then(|it| it.strip_suffix('}'));
    if let Some(inside) = inside {
        let twice = inside.strip_prefix('{').and_then(|it| it.strip_suffix('}'));
        return is_name(twice.unwrap_or(inside), char::is_ascii_alphabetic);
    }
    (text.strip_prefix('$')).is_some_and(|name| is_name(name, char::is_ascii_uppercase))
}

fn url_passwords(text: &str) -> Vec<Span> {
    let places = text.match_indices('@');
    let spans = places.filter_map(|(at, _)| {
        let info = user_info(text, at)?;
        let colon = text[info.clone()].find(':')?;
        let range = info.start + colon + 1..at;
        let is_hidden = !range.is_empty() && !is_placeholder(&text[range.clone()]);
        is_hidden.then_some(Span {
            range,
            what: What::UrlPassword,
            prefix: 0,
        })
    });
    let mut found: Vec<Span> = Vec::new();
    for span in spans {
        match found.last_mut() {
            // A password with an "@" in it: the last one ends it.
            Some(last) if last.range.start == span.range.start => *last = span,
            _ => found.push(span),
        }
    }
    found
}

/// The start of a kind of token, and what comes behind it.
struct Shape {
    prefix: &'static str,
    /// Characters next to letters and digits.
    others: &'static [char],
    /// How many characters there are at least behind the prefix.
    least: usize,
    /// How many there are at most.
    most: usize,
    /// Whether words could follow the prefix, too, so that a second look is needed.
    is_loose: bool,
}

const fn shape(prefix: &'static str, others: &'static [char], least: usize) -> Shape {
    Shape {
        prefix,
        others,
        least,
        most: usize::MAX,
        is_loose: false,
    }
}

const SHAPES: [Shape; 23] = [
    // GitHub: personal, OAuth, user, server and refresh tokens.
    shape("ghp_", &[], 30),
    shape("gho_", &[], 30),
    shape("ghu_", &[], 30),
    shape("ghs_", &[], 30),
    shape("ghr_", &[], 30),
    shape("github_pat_", &['_'], 30),
    // Stripe.
    shape("sk_live_", &[], 16),
    shape("sk_test_", &[], 16),
    shape("rk_live_", &[], 16),
    // OpenAI, Anthropic, OpenRouter and others that took over the shape.
    Shape {
        is_loose: true,
        ..shape("sk-", &['-', '_'], 20)
    },
    // Slack.
    Shape {
        is_loose: true,
        ..shape("xoxb-", &['-'], 16)
    },
    Shape {
        is_loose: true,
        ..shape("xoxa-", &['-'], 16)
    },
    Shape {
        is_loose: true,
        ..shape("xoxp-", &['-'], 16)
    },
    Shape {
        is_loose: true,
        ..shape("xoxr-", &['-'], 16)
    },
    Shape {
        is_loose: true,
        ..shape("xoxs-", &['-'], 16)
    },
    // Amazon: lasting and temporary keys, always of the same length.
    Shape {
        most: 16,
        ..shape("AKIA", &[], 16)
    },
    Shape {
        most: 16,
        ..shape("ASIA", &[], 16)
    },
    // GitLab.
    shape("glpat-", &['-', '_', '.'], 20),
    // Google.
    Shape {
        most: 36,
        ..shape("AIza", &['-', '_'], 35)
    },
    // npm, Hugging Face, DigitalOcean.
    shape("npm_", &[], 36),
    shape("hf_", &[], 30),
    shape("dop_v1_", &[], 60),
    shape("doo_v1_", &[], 60),
];

/// Whether this may be a part of a token. Only ASCII is: in Chinese, Japanese or Thai there is no
/// space between a word and the token behind it.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

/// Whether something can start here: not in the middle of a longer word.
fn starts_word(text: &str, at: usize) -> bool {
    !text[..at].chars().next_back().is_some_and(is_word)
}

/// How many bytes at the start of this are letters, digits or one of these.
fn run(text: &str, others: &[char]) -> usize {
    let end = text.find(|c: char| !c.is_ascii_alphanumeric() && !others.contains(&c));
    end.unwrap_or(text.len())
}

/// Whether this is random and not made of words, as "sk-cube-grid-animation-wrapper-2" is.
fn is_random(text: &str) -> bool {
    let has = |is_it: fn(&u8) -> bool| text.bytes().any(|byte| is_it(&byte));
    let has_digit = has(u8::is_ascii_digit);
    let longest = text.split(['-', '_']).filter(|part| {
        let has = |is_it: fn(&u8) -> bool| part.bytes().any(|byte| is_it(&byte));
        part.len() >= 16 && has(u8::is_ascii_digit) && has(u8::is_ascii_alphabetic)
    });
    longest.count() > 0
        || (has_digit
            && text.len() >= 40
            && has(u8::is_ascii_uppercase)
            && has(u8::is_ascii_lowercase))
}

fn tokens(text: &str, is_cut: bool) -> Vec<Span> {
    let mut found = Vec::new();
    for shape in &SHAPES {
        for (at, _) in text.match_indices(shape.prefix) {
            if !starts_word(text, at) {
                continue;
            }
            let rest = &text[at + shape.prefix.len()..];
            let length = run(rest, shape.others);
            // The end of a sentence is not a part of it.
            let length = rest[..length].trim_end_matches('.').len();
            let is_token = (shape.least..=shape.most).contains(&length)
                && (!shape.is_loose || is_random(&rest[..length]));
            if is_token {
                found.push(Span {
                    range: at..at + shape.prefix.len() + length,
                    what: What::Token,
                    prefix: shape.prefix.len(),
                });
            }
        }
    }
    for (at, start) in text.match_indices("eyJ") {
        if starts_word(text, at)
            && let Some(length) = web_token(&text[at..], is_cut)
        {
            found.push(Span {
                range: at..at + length,
                what: What::Token,
                prefix: start.len(),
            });
        }
    }
    found
}

/// How long the JSON web token at the start of this is: three parts, or five if it is encrypted, the
/// first of which names the algorithm.
fn web_token(text: &str, is_cut: bool) -> Option<usize> {
    let length = run(text, &['-', '_', '.']);
    let token = text[..length].trim_end_matches('.');
    let header = token.split('.').next()?;
    let header = BASE64_URL_SAFE_NO_PAD.decode(header).ok()?;
    let header: serde_json::Value = serde_json::from_slice(&header).ok()?;
    header.get("alg")?;
    // The rest of a long one may be behind the end of a text that was cut.
    if is_cut && length == text.len() {
        return Some(length);
    }
    (token.matches('.').count() >= 2).then_some(token.len())
}

/// Numbers of payment cards: a known issuer, the right length, the usual groups, and a check digit
/// that is right.
fn cards(text: &str) -> Vec<Span> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !bytes[at].is_ascii_digit() {
            at += 1;
            continue;
        }
        let start = at;
        // Digits with single spaces or hyphens between them.
        while at < bytes.len()
            && (bytes[at].is_ascii_digit()
                || (matches!(bytes[at], b' ' | b'-')
                    && bytes[at - 1].is_ascii_digit()
                    && bytes.get(at + 1).is_some_and(u8::is_ascii_digit)))
        {
            at += 1;
        }
        // The number of a line or a date may stand next to it: try from every group.
        let mut from = start;
        while from < at {
            match card(&text[from..at]).filter(|_| is_apart(text, from)) {
                Some(length) if ends_apart(text, from + length) => {
                    found.push(Span {
                        range: from..from + length,
                        what: What::Card,
                        prefix: 0,
                    });
                    from += length;
                }
                _ => from += group(&text[from..at]).max(1),
            }
            // Behind the separator.
            from += bytes[from..at]
                .iter()
                .take_while(|byte| !byte.is_ascii_digit())
                .count();
        }
    }
    found
}

/// How many digits come first.
fn group(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}

fn is_apart(text: &str, at: usize) -> bool {
    let mut before = text[..at].chars().rev();
    match before.next() {
        Some('.' | ',') => !before.next().is_some_and(|c| c.is_ascii_digit()),
        // A group of something longer, such as a UUID.
        Some(c) => !is_word(c),
        None => true,
    }
}

fn ends_apart(text: &str, at: usize) -> bool {
    let mut after = text[at..].chars();
    match after.next() {
        Some('.' | ',') => !after.next().is_some_and(|c| c.is_ascii_digit()),
        Some(c) => !is_word(c),
        None => true,
    }
}

/// How long the card number at the start of this is.
fn card(text: &str) -> Option<usize> {
    /// How the digits are printed and typed.
    const GROUPS: [&[usize]; 6] = [
        &[4, 4, 4, 4, 3],
        &[4, 4, 4, 4],
        &[4, 6, 5],
        &[4, 6, 4],
        &[6, 13],
        &[4, 4, 4, 2],
    ];
    let first = group(text);
    let mut candidates = Vec::new();
    if first >= 14 {
        candidates.push(first);
    } else {
        let separator = *text.as_bytes().get(first)?;
        for groups in GROUPS {
            let mut at = 0;
            let is_so = groups.iter().enumerate().all(|(index, length)| {
                if index > 0 {
                    if text.as_bytes().get(at) != Some(&separator) {
                        return false;
                    }
                    at += 1;
                }
                let is_so = group(&text[at..]) == *length;
                at += length;
                is_so
            });
            if is_so {
                candidates.push(at);
            }
        }
    }
    candidates.into_iter().find(|length| {
        let digits: Vec<u32> = text[..*length]
            .chars()
            .filter_map(|c| c.to_digit(10))
            .collect();
        is_issued(&digits) && has_check_digit(&digits)
    })
}

/// Whether a card can start with these digits and have this many.
fn is_issued(digits: &[u32]) -> bool {
    let start = digits[..4]
        .iter()
        .fold(0, |number, digit| number * 10 + digit);
    match digits.len() {
        // American Express.
        15 => matches!(start, 3400..=3499 | 3700..=3799),
        // Diners Club.
        14 => matches!(start, 3000..=3059 | 3600..=3699 | 3800..=3999),
        // Visa, Mastercard, Discover, JCB and UnionPay.
        16 => matches!(
            start,
            4000..=4999 | 5100..=5599 | 2221..=2720 | 6011 | 6440..=6599 | 3528..=3589 | 6200..=6299
        ),
        19 => matches!(start, 4000..=4999 | 6200..=6299),
        _ => false,
    }
}

/// Luhn's formula.
fn has_check_digit(digits: &[u32]) -> bool {
    let sum: u32 = (digits.iter().rev().enumerate())
        .map(|(place, digit)| match place % 2 {
            0 => *digit,
            _ => digit * 2 / 10 + digit * 2 % 10,
        })
        .sum();
    // Zeros alone are no card, and one digit over and over is a placeholder.
    sum.is_multiple_of(10) && digits.iter().any(|digit| *digit != digits[0])
}

/// The "@" in a link.
const ENCODED_AT: &str = "%40";

/// Whether an escaped "+" is here, as in "me%2Btag%40example.com".
fn is_encoded_plus(text: &str) -> bool {
    text.starts_with("%2B") || text.starts_with("%2b")
}

/// The part of the name in an address in front of the tag.
fn name_without_tag(name: &str) -> &str {
    let mut places = name.char_indices().map(|(at, _)| at);
    let tag = places.find(|at| name[*at..].starts_with('+') || is_encoded_plus(&name[*at..]));
    &name[..tag.unwrap_or(name.len())]
}

fn emails(text: &str) -> Vec<Span> {
    let plain = text.match_indices('@');
    let spans = plain.chain(text.match_indices(ENCODED_AT));
    let spans = spans.filter_map(|(at, sign)| {
        let is_encoded = sign == ENCODED_AT;
        let is_local = |index: usize, c: char| match c {
            '%' => !is_encoded || is_encoded_plus(&text[index..]),
            c => c.is_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'),
        };
        let name = text[..at].char_indices().rev();
        let name = name.take_while(|(index, c)| is_local(*index, *c)).last();
        let mut start = name.map_or(at, |(index, _)| index);
        let digits = &text[start..at];
        if is_encoded
            && text[..start].ends_with('%')
            && digits.len() >= 2
            && digits.bytes().take(2).all(|byte| byte.is_ascii_hexdigit())
        {
            // The rest of another escaped character, as in "%3Cme%40example.com%3E".
            start += 2;
        }
        let start = at - text[start..at].trim_start_matches(['.', '-']).len();
        let name = &text[start..at];
        if name.is_empty() || name.ends_with('.') {
            return None;
        }
        // "@me@social.example" is a public name.
        if text[..start].ends_with(sign) {
            return None;
        }
        // "https://me@host" has no address, and "https://me:pass@host" has a password. In
        // "https://host,me@example.com" the first one is over.
        let info = (!is_encoded).then(|| user_info(text, at)).flatten();
        if info.is_some_and(|info| info.start == start || text[info].contains(':')) {
            return None;
        }
        let length = domain(&text[at + sign.len()..])?;
        let end = at + sign.len() + length;
        if is_repository(name, &text[end..]) || is_remote_command(text, start) {
            return None;
        }
        Some(Span {
            range: start..end,
            what: What::Email,
            prefix: 0,
        })
    });
    spans.collect()
}

/// Whether this is the place of a repository, as in "git@host:team/app". Behind the address of a
/// person there may be a password, so a slash alone does not say so.
fn is_repository(name: &str, behind: &str) -> bool {
    let Some(path) = behind.strip_prefix(':') else {
        return false;
    };
    let path = path.split(is_boundary).next().unwrap_or_default();
    let path = path.trim_end_matches(['.', ',', ';', ')', '/']);
    !path.contains("://") && (name == "git" || path.ends_with(".git"))
}

/// How long the domain at the start of this is. `None` also for what follows an "@" in the names of
/// other things: "icon@2x.png", "getty@tty1.service".
fn domain(text: &str) -> Option<usize> {
    /// The kinds of units that systemd has.
    const UNITS: [&str; 11] = [
        "service",
        "socket",
        "timer",
        "target",
        "mount",
        "automount",
        "path",
        "slice",
        "scope",
        "swap",
        "device",
    ];
    let end = text.find(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-'));
    let mut domain = &text[..end.unwrap_or(text.len())];
    if starts_with_scale(domain) {
        return None;
    }
    loop {
        // What comes behind the last dot may be no part of it: "me@x.com-old", "me@x.com.".
        let (before, last) = domain.rsplit_once('.')?;
        let letters = last
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(last.len());
        let is_puny = last.starts_with("xn--");
        let is_top = is_puny
            || (last[..letters].chars().count() >= 2
                && (letters == last.len() || last[letters..].starts_with('-')));
        let is_label =
            |label: &str| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-');
        if is_top && before.split('.').all(is_label) {
            let last = if is_puny { last } else { &last[..letters] };
            return (!UNITS.contains(&last)).then_some(before.len() + 1 + last.len());
        }
        domain = before;
    }
}

/// Whether this is the scale of an image and the rest of its name: "2x.png", "1.5x.png", "2x-1.png".
fn starts_with_scale(text: &str) -> bool {
    let after_digits = |text: &str| {
        let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
        (rest.len() < text.len()).then(|| text.len() - rest.len())
    };
    let Some(whole) = after_digits(text) else {
        return false;
    };
    let rest = &text[whole..];
    let part = rest.strip_prefix('.').and_then(after_digits);
    let rest = &rest[part.map_or(0, |part| part + 1)..];
    (rest.strip_prefix('x')).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-']))
}

/// Whether the line is a command that connects to the place that comes here.
fn is_remote_command(text: &str, at: usize) -> bool {
    const COMMANDS: [&str; 7] = [
        "ssh",
        "scp",
        "sftp",
        "rsync",
        "mosh",
        "sshfs",
        "ssh-copy-id",
    ];
    let line = text[..at].rfind('\n').map_or(0, |start| start + 1);
    let mut words = text[line..at].split_whitespace();
    // The prompt of a terminal, and whoever runs it.
    let command = words.find(|word| !matches!(*word, "$" | "#" | "%" | "sudo"));
    command.is_some_and(|word| COMMANDS.contains(&word))
}

#[cfg(test)]
#[path = "sensitive_tests.rs"]
mod tests;
