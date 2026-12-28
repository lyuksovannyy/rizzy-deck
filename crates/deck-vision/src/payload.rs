//! What is in a code.
//!
//! Only the usual forms are told apart. Anything else is text, and so is what is too damaged to be of use.

mod card;
mod message;

pub use card::{Contact, Event};
pub use message::{Mail, Message, Phone, Place};

use crate::codes::Format;
use std::fmt;

/// The contents of a code, by what one does with it.
#[derive(Clone, PartialEq)]
pub enum Payload {
    /// A web address.
    Link(Link),
    /// How to join a wireless network.
    Wifi(Wifi),
    /// What an authenticator needs to make one-time passwords.
    OneTimePassword(OneTimePassword),
    /// A mail to write.
    Mail(Mail),
    /// A number to call.
    Phone(Phone),
    /// A short message to write.
    Message(Message),
    /// A place.
    Place(Place),
    /// A person or a company.
    Contact(Contact),
    /// Something in a calendar.
    Event(Event),
    /// The number of a product, from its barcode.
    Product(String),
    /// An address that opens another application. Which one, and what happens there, nobody knows here.
    Address {
        /// What it begins with, such as "steam".
        scheme: String,
    },
    /// No text at all; see [`Code::bytes`](crate::codes::Code::bytes).
    Binary,
    /// Anything else, as it is in [`Code::text`](crate::codes::Code::text).
    Text(String),
}

// The contents stay out of logs.
impl fmt::Debug for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Link(_) => "Link(..)",
            Self::Wifi(_) => "Wifi(..)",
            Self::OneTimePassword(_) => "OneTimePassword(..)",
            Self::Mail(_) => "Mail(..)",
            Self::Phone(_) => "Phone(..)",
            Self::Message(_) => "Message(..)",
            Self::Place(_) => "Place(..)",
            Self::Contact(_) => "Contact(..)",
            Self::Event(_) => "Event(..)",
            Self::Product(_) => "Product(..)",
            Self::Address { .. } => "Address(..)",
            Self::Binary => "Binary",
            Self::Text(_) => "Text(..)",
        })
    }
}

impl Payload {
    /// Finds out what a code of this kind has in it. `bytes` are those of the code itself, if they are
    /// known, and otherwise those of `text`.
    pub fn of(format: Format, text: &str, bytes: &[u8]) -> Self {
        if format.is_product() {
            Self::Product(text.to_owned())
        } else if is_binary(text, bytes) {
            Self::Binary
        } else {
            Self::parse(text)
        }
    }

    /// Finds out what the text of a code is.
    pub fn parse(text: &str) -> Self {
        let trimmed = text.trim();
        (Link::parse(trimmed).map(Self::Link))
            .or_else(|| Wifi::parse(trimmed).map(Self::Wifi))
            .or_else(|| OneTimePassword::parse(trimmed).map(Self::OneTimePassword))
            .or_else(|| Mail::parse(trimmed).map(Self::Mail))
            .or_else(|| Phone::parse(trimmed).map(Self::Phone))
            .or_else(|| Message::parse(trimmed).map(Self::Message))
            .or_else(|| Place::parse(trimmed).map(Self::Place))
            .or_else(|| Contact::parse(trimmed).map(Self::Contact))
            .or_else(|| Event::parse(trimmed).map(Self::Event))
            .or_else(|| {
                let scheme = message::other_scheme(trimmed)?.to_owned();
                Some(Self::Address { scheme })
            })
            .unwrap_or_else(|| Self::Text(text.to_owned()))
    }

    /// Whether there is a password or a key in it. The text of such a code must be neither shown
    /// before it is asked for nor kept in a history.
    pub fn is_secret(&self) -> bool {
        match self {
            Self::Wifi(wifi) => wifi.password.is_some(),
            Self::OneTimePassword(_) => true,
            _ => false,
        }
    }
}

/// Whether the bytes are no text. A text in an old encoding is one if it makes sense.
fn is_binary(text: &str, bytes: &[u8]) -> bool {
    let is_odd = |c: char| c.is_control() && !matches!(c, '\t' | '\n' | '\r') || c == '\u{fffd}';
    // Some texts for machines have control characters between their fields, but never this one.
    text.contains('\0') || std::str::from_utf8(bytes).is_err() && text.contains(is_odd)
}

/// A password or key.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Secret {
    /// The secret itself, to copy it or to show it when asked to.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

/// An `http` or `https` address.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    /// The whole address as it is in the code.
    pub url: String,
    /// Where it leads: the name of the server as a browser understands it, with a port if there is
    /// one. International names are in their own letters.
    pub host: String,
    /// What to look at before opening it.
    pub warnings: Vec<LinkWarning>,
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Link({} warnings)", self.warnings.len())
    }
}

/// Why a link may not lead to where it seems to.
#[derive(Clone, PartialEq, Eq)]
pub enum LinkWarning {
    /// There is a name before an "@", which may look like the server: `https://bank.example@evil.example`.
    NameBeforeAt,
    /// The name of the server has letters other than the English ones.
    International {
        /// The name in its own letters.
        letters: String,
        /// The name as it is looked up, with `xn--`.
        ascii: String,
        /// Whether a part of it mixes alphabets, such as a Cyrillic "а" among Latin letters.
        is_mixed: bool,
    },
    /// The server is a number and not a name.
    IpAddress,
    /// The connection is not encrypted.
    NotEncrypted,
}

impl fmt::Debug for LinkWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NameBeforeAt => "NameBeforeAt",
            Self::International { .. } => "International(..)",
            Self::IpAddress => "IpAddress",
            Self::NotEncrypted => "NotEncrypted",
        })
    }
}

impl Link {
    fn parse(text: &str) -> Option<Self> {
        let (scheme, rest) = text.split_once(':')?;
        let is_plain = scheme.eq_ignore_ascii_case("http");
        if !is_plain && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        if text.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return None;
        }
        // Browsers take a backslash for a slash, and any number of them.
        let rest = rest.trim_start_matches(['/', '\\']);
        let authority = rest.split(['/', '\\', '?', '#']).next()?;
        let (name, server) = match authority.rsplit_once('@') {
            Some((name, server)) => (Some(name), server),
            None => (None, authority),
        };
        let is_ip6 = server.starts_with('[');
        let (host, port) = match server.rsplit_once(':') {
            Some((host, port)) if !port.contains(']') => (host, port),
            _ => (server, ""),
        };
        let host = clean_host(host);
        if host.trim_matches('.').is_empty() {
            return None;
        }

        let mut warnings = Vec::new();
        if name.is_some() {
            warnings.push(LinkWarning::NameBeforeAt);
        }
        let labels = || host.split('.');
        let letters: Vec<String> = labels().map(to_letters).collect();
        let letters = letters.join(".");
        if !letters.is_ascii() || labels().any(|label| label.starts_with(PUNYCODE)) {
            let ascii: Vec<String> = labels().map(to_ascii).collect();
            warnings.push(LinkWarning::International {
                ascii: ascii.join("."),
                is_mixed: letters.split('.').any(is_mixed),
                letters: letters.clone(),
            });
        }
        if is_ip6 || is_number(&host) {
            warnings.push(LinkWarning::IpAddress);
        }
        if is_plain {
            warnings.push(LinkWarning::NotEncrypted);
        }
        let host = match port {
            "" => letters,
            port => format!("{letters}:{port}"),
        };
        Some(Self {
            url: text.to_owned(),
            host,
            warnings,
        })
    }
}

/// The name of a server as browsers read it: escapes are resolved, wide letters and dots are the
/// usual ones, and characters that cannot be seen do not count.
fn clean_host(host: &str) -> String {
    let host = percent_decode(host);
    let chars = host.chars().filter_map(|c| match c {
        '\u{ad}' | '\u{200b}' | '\u{2060}' | '\u{feff}' => None,
        '\u{3002}' | '\u{ff61}' => Some('.'),
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0),
        c => Some(c),
    });
    chars.flat_map(char::to_lowercase).collect()
}

/// Whether browsers take this for an IPv4 address. They also know `0x7f.1` and `2130706433`.
fn is_number(host: &str) -> bool {
    let last = host.trim_end_matches('.').rsplit('.').next();
    last.is_some_and(|last| {
        let digits = last.strip_prefix("0x");
        digits.is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            || (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn is_mixed(label: &str) -> bool {
    #[derive(PartialEq, Clone, Copy)]
    enum Script {
        Latin,
        Greek,
        Cyrillic,
        /// Chinese, Japanese and Korean, which Latin letters are usual in.
        EastAsian,
        Other(u32),
    }
    let mut seen: Option<Script> = None;
    for c in label.chars().filter(|c| c.is_alphabetic()) {
        let script = match c as u32 {
            0..=0x24f | 0x1e00..=0x1eff => Script::Latin,
            0x370..=0x3ff | 0x1f00..=0x1fff => Script::Greek,
            0x400..=0x52f | 0x1c80..=0x1c8f | 0xa640..=0xa69f => Script::Cyrillic,
            0x1100..=0x11ff | 0x3040..=0x9fff | 0xac00..=0xd7ff | 0x20000..=0x3ffff => {
                Script::EastAsian
            }
            // The other alphabets are in blocks of about this size.
            other => Script::Other(other >> 7),
        };
        use Script::{EastAsian, Latin};
        seen = Some(match seen {
            None => script,
            Some(before) if before == script => script,
            Some(Latin) if script == EastAsian => EastAsian,
            Some(EastAsian) if script == Latin => EastAsian,
            Some(_) => return true,
        });
    }
    false
}

/// What an international part of a name begins with when it is looked up.
const PUNYCODE: &str = "xn--";

fn to_letters(label: &str) -> String {
    let decoded = label.strip_prefix(PUNYCODE).and_then(punycode_decode);
    decoded.unwrap_or_else(|| label.to_owned())
}

fn to_ascii(label: &str) -> String {
    match label.is_ascii() {
        true => label.to_owned(),
        false => match punycode_encode(label) {
            Some(encoded) => format!("{PUNYCODE}{encoded}"),
            None => label.to_owned(),
        },
    }
}

/// The threshold of digit `k` in a variable-length number, and the next bias: RFC 3492.
fn threshold(k: u32, bias: u32) -> u32 {
    k.saturating_sub(bias).clamp(1, 26)
}

fn adapt(delta: u32, count: u32, is_first: bool) -> u32 {
    let mut delta = if is_first { delta / 700 } else { delta / 2 };
    delta += delta / count;
    let mut k = 0;
    while delta > (36 - 1) * 26 / 2 {
        delta /= 36 - 1;
        k += 36;
    }
    k + 36 * delta / (delta + 38)
}

fn punycode_decode(text: &str) -> Option<String> {
    let (basic, digits) = text.rsplit_once('-').unwrap_or(("", text));
    let mut output: Vec<char> = basic.chars().collect();
    let (mut n, mut i, mut bias) = (128_u32, 0_u32, 72);
    let mut digits = digits.bytes().peekable();
    while digits.peek().is_some() {
        let (before, mut weight) = (i, 1_u32);
        for k in (36..).step_by(36) {
            let digit = match digits.next()? {
                c @ b'a'..=b'z' => c - b'a',
                c @ b'0'..=b'9' => c - b'0' + 26,
                _ => return None,
            };
            i = i.checked_add(u32::from(digit).checked_mul(weight)?)?;
            let threshold = threshold(k, bias);
            if u32::from(digit) < threshold {
                break;
            }
            weight = weight.checked_mul(36 - threshold)?;
        }
        let count = output.len() as u32 + 1;
        bias = adapt(i - before, count, before == 0);
        n = n.checked_add(i / count)?;
        i %= count;
        output.insert(i as usize, char::from_u32(n)?);
        i += 1;
    }
    Some(output.into_iter().collect())
}

fn punycode_encode(text: &str) -> Option<String> {
    let mut output: String = text.chars().filter(char::is_ascii).collect();
    let basic = output.len() as u32;
    let mut done = basic;
    if basic > 0 {
        output.push('-');
    }
    let (mut n, mut delta, mut bias) = (128_u32, 0_u32, 72);
    let total = text.chars().count() as u32;
    while done < total {
        let next = text.chars().map(u32::from).filter(|&c| c >= n).min()?;
        delta = delta.checked_add((next - n).checked_mul(done + 1)?)?;
        n = next;
        for c in text.chars().map(u32::from) {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c != n {
                continue;
            }
            let mut q = delta;
            for k in (36..).step_by(36) {
                let threshold = threshold(k, bias);
                if q < threshold {
                    break;
                }
                output.push(digit(threshold + (q - threshold) % (36 - threshold)));
                q = (q - threshold) / (36 - threshold);
            }
            output.push(digit(q));
            bias = adapt(delta, done + 1, done == basic);
            delta = 0;
            done += 1;
        }
        delta += 1;
        n += 1;
    }
    Some(output)
}

fn digit(value: u32) -> char {
    char::from(match value as u8 {
        letter @ 0..=25 => b'a' + letter,
        number => b'0' + number - 26,
    })
}

/// How to join a wireless network.
#[derive(Clone, PartialEq, Eq)]
pub struct Wifi {
    /// The name of the network. Empty in a damaged code that still has a password.
    pub network: String,
    /// How it is protected.
    pub security: Security,
    /// Its password, if it has one.
    pub password: Option<Secret>,
    /// Whether the network does not announce its name.
    pub is_hidden: bool,
}

impl fmt::Debug for Wifi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Wifi({:?})", self.security)
    }
}

/// How a wireless network is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    /// Not at all.
    Open,
    /// WEP, which is long broken.
    Wep,
    /// WPA, WPA2 or WPA3 with a password.
    Wpa,
    /// WPA3 only.
    Wpa3,
    /// With an account of each person, as in companies.
    Enterprise,
    /// The code does not say, or says something unknown.
    Unknown,
}

impl Security {
    /// The name shown to people.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Open => "None",
            Self::Wep => "WEP",
            Self::Wpa => "WPA/WPA2",
            Self::Wpa3 => "WPA3",
            Self::Enterprise => "WPA2 Enterprise",
            Self::Unknown => "Unknown",
        }
    }
}

impl Wifi {
    /// `WIFI:T:WPA;S:name;P:password;H:true;;`, with the fields in any order. One without a name counts
    /// as well if it has a password, which would be treated as an ordinary text otherwise.
    fn parse(text: &str) -> Option<Self> {
        let fields = strip_prefix_any_case(text, "WIFI:")?;
        let (mut network, mut password, mut kind, mut is_hidden) = (None, None, None, false);
        for field in split_escaped(fields) {
            let Some((name, value)) = field.split_once(':') else {
                continue;
            };
            match name.trim().to_ascii_uppercase().as_str() {
                "S" => network = Some(unescape(value)),
                "P" => password = Some(unescape(value)),
                "T" => kind = Some(value.to_ascii_uppercase()),
                "H" => is_hidden = value.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
        let password = password.filter(|password| !password.is_empty());
        let network = network.unwrap_or_default();
        if network.is_empty() && password.is_none() {
            return None;
        }
        let security = match kind.as_deref() {
            Some("WEP") => Security::Wep,
            Some("WPA" | "WPA2" | "WPA/WPA2") => Security::Wpa,
            Some("SAE" | "WPA3") => Security::Wpa3,
            Some("WPA2-EAP" | "WPA3-EAP" | "EAP") => Security::Enterprise,
            None | Some("NOPASS" | "") if password.is_none() => Security::Open,
            _ => Security::Unknown,
        };
        Some(Self {
            network,
            security,
            password: password.map(Secret),
            is_hidden,
        })
    }
}

/// The parts between semicolons that have no backslash before them.
fn split_escaped(text: &str) -> impl Iterator<Item = &str> {
    let mut is_escaped = false;
    text.split(move |c| {
        let ends = c == ';' && !is_escaped;
        is_escaped = c == '\\' && !is_escaped;
        ends
    })
}

fn unescape(value: &str) -> String {
    // Quotes without a backslash say that a name of hexadecimal digits is meant as it is.
    let quoted = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
    if let Some(hex) = quoted
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return hex.to_owned();
    }
    let mut result = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => result.extend(chars.next()),
            c => result.push(c),
        }
    }
    result
}

/// What an authenticator needs.
#[derive(Clone, PartialEq, Eq)]
pub struct OneTimePassword {
    /// What the code is for.
    pub kind: OtpKind,
    /// Who gave it out, such as the name of a site.
    pub issuer: Option<String>,
    /// Whose it is.
    pub account: Option<String>,
    /// The key. `None` if the code has none that is well formed, and for an export.
    pub key: Option<Secret>,
    /// How many digits a password has.
    pub digits: u32,
    /// The hash function, such as "SHA1".
    pub algorithm: String,
    /// The whole contents of the code, which authenticators take, too. The key is in it.
    pub link: Secret,
}

impl fmt::Debug for OneTimePassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OneTimePassword({:?})", self.kind)
    }
}

/// The kinds of one-time password codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtpKind {
    /// Passwords that change with the time (TOTP).
    Timed {
        /// For how many seconds each is valid.
        period: u32,
    },
    /// Passwords that change with each use (HOTP).
    Counted {
        /// Where to start.
        counter: u64,
    },
    /// Accounts that an authenticator exports to another one. Only such an application can read them.
    Export,
    /// Something else that begins like a one-time password.
    Unknown,
}

impl OneTimePassword {
    /// `otpauth://totp/Issuer:account?secret=…`. Anything that begins with `otpauth` counts, because
    /// also a damaged one has a key in it.
    fn parse(text: &str) -> Option<Self> {
        let (scheme, rest) = text.split_once(':')?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "otpauth" && scheme != "otpauth-migration" {
            return None;
        }
        let rest = rest.trim_start_matches('/');
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (kind, label) = path.split_once('/').unwrap_or((path, ""));
        let label = percent_decode(label);
        let filled = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let (issuer, account) = match label.split_once(':') {
            Some((issuer, account)) => (filled(issuer), filled(account)),
            None => (None, filled(&label)),
        };
        let value = |name: &str| {
            let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
            let (_, value) = pairs.find(|(key, _)| key.eq_ignore_ascii_case(name))?;
            filled(&percent_decode(&value.replace('+', " ")))
        };
        let number = |name| value(name).and_then(|value| value.parse().ok());
        let kind = match kind.to_ascii_lowercase().as_str() {
            _ if scheme == "otpauth-migration" => OtpKind::Export,
            "totp" => OtpKind::Timed {
                period: number("period").filter(|&period| period > 0).unwrap_or(30),
            },
            "hotp" => OtpKind::Counted {
                counter: value("counter")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0),
            },
            _ => OtpKind::Unknown,
        };
        Some(Self {
            kind,
            issuer: value("issuer").or(issuer),
            account,
            key: value("secret").and_then(|key| base32_key(&key)),
            digits: number("digits").unwrap_or(6),
            algorithm: value("algorithm").map_or_else(|| "SHA1".into(), |a| a.to_uppercase()),
            link: Secret(text.to_owned()),
        })
    }
}

/// A key as authenticators take it: without the spaces, dashes and padding that some codes have.
fn base32_key(text: &str) -> Option<Secret> {
    let key: String = (text.trim_end_matches('=').chars())
        .filter(|c| !matches!(c, ' ' | '-'))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let is_fine = !key.is_empty() && key.bytes().all(|b| matches!(b, b'A'..=b'Z' | b'2'..=b'7'));
    is_fine.then_some(Secret(key))
}

fn strip_prefix_any_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let start = text.get(..prefix.len())?;
    start
        .eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        let hex = |b: u8| char::from(b).to_digit(16);
        if let (b'%', [a, b, tail @ ..]) = (first, tail)
            && let (Some(a), Some(b)) = (hex(*a), hex(*b))
        {
            bytes.push((a * 16 + b) as u8);
            rest = tail;
        } else {
            bytes.push(*first);
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A text from a code or picture as it may be shown: what cannot be seen, or turns the direction of
/// the text around it, has a symbol or its number instead. Line breaks and tabs stay.
pub fn visible(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let mut shown = String::with_capacity(text.len());
    let mut rest = text.as_str();
    let mut is_after_selector = true;
    while let Some(c) = rest.chars().next() {
        let flag = flag_of_region(rest);
        if !flag.is_empty() {
            shown.push_str(flag);
            rest = &rest[flag.len()..];
            is_after_selector = false;
            continue;
        }
        rest = &rest[c.len_utf8()..];
        // One of these belongs to the character before it, such as the one that makes a heart red.
        // More of them can only be there to hide something.
        let is_selector = matches!(c, '\u{fe00}'..='\u{fe0f}');
        let is_extra = is_selector && is_after_selector;
        is_after_selector = is_selector;
        match c {
            '\n' | '\t' => shown.push(c),
            _ if is_extra => push_number(&mut shown, c),
            // The pictures of the control characters are in the same order.
            '\0'..='\x1f' => shown.extend(char::from_u32(0x2400 + c as u32)),
            '\x7f' => shown.push('\u{2421}'),
            '\u{80}'..='\u{9f}'
            | '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{1d173}'..='\u{1d17a}'
            // Tags, which can spell a whole message, and the rest of the selectors.
            | '\u{e0000}'..='\u{e0fff}' => push_number(&mut shown, c),
            _ => shown.push(c),
        }
    }
    shown
}

fn push_number(shown: &mut String, c: char) {
    shown.push_str(&format!("<U+{:04X}>", c as u32));
}

/// The flag of a region such as Scotland that `text` begins with, or nothing: a black flag, the few letters
/// of the region as tags, and the tag that ends them.
fn flag_of_region(text: &str) -> &str {
    let Some(tags) = text.strip_prefix('\u{1f3f4}') else {
        return "";
    };
    let is_letter = |c: &char| matches!(c, '\u{e0030}'..='\u{e0039}' | '\u{e0061}'..='\u{e007a}');
    let letters: usize = (tags.chars().take_while(is_letter))
        .map(char::len_utf8)
        .sum();
    let most = 6 * '\u{e0061}'.len_utf8();
    match tags[letters..].strip_prefix('\u{e007f}') {
        Some(rest) if (1..=most).contains(&letters) => &text[..text.len() - rest.len()],
        _ => "",
    }
}

/// Whether pasting this text could do more than write it: in a terminal, a line break runs what is
/// before it.
pub fn is_risky_to_paste(text: &str) -> bool {
    text.contains(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(text: &str) -> Link {
        match Payload::parse(text) {
            Payload::Link(link) => link,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn wifi(text: &str) -> Wifi {
        match Payload::parse(text) {
            Payload::Wifi(wifi) => wifi,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn otp(text: &str) -> OneTimePassword {
        match Payload::parse(text) {
            Payload::OneTimePassword(otp) => otp,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn a_link_shows_where_it_leads() {
        use LinkWarning::{IpAddress, NameBeforeAt, NotEncrypted};
        for (text, host, warnings) in [
            ("https://Example.org/a?b=c@d#e", "example.org", vec![]),
            (" HTTPS://EXAMPLE.ORG:8443\n", "example.org:8443", vec![]),
            ("http://example.org", "example.org", vec![NotEncrypted]),
            (
                "https://bank.example@evil.example/x",
                "evil.example",
                vec![NameBeforeAt],
            ),
            (
                "https://bank.example:pass@evil.example",
                "evil.example",
                vec![NameBeforeAt],
            ),
            // Browsers end the server at a backslash, and do not need the slashes.
            (
                r"https://evil.example\@bank.example",
                "evil.example",
                vec![],
            ),
            ("https:evil.example", "evil.example", vec![]),
            ("https://%65vil.example", "evil.example", vec![]),
            ("https://ev\u{ad}il\u{3002}example", "evil.example", vec![]),
            ("https://192.0.2.1/x", "192.0.2.1", vec![IpAddress]),
            ("https://3221225985", "3221225985", vec![IpAddress]),
            ("https://0xC0.0x2.1", "0xc0.0x2.1", vec![IpAddress]),
            (
                "https://[2001:db8::1]:80/",
                "[2001:db8::1]:80",
                vec![IpAddress],
            ),
            ("https://[2001:db8::1]", "[2001:db8::1]", vec![IpAddress]),
            ("https://4.example", "4.example", vec![]),
        ] {
            let link = link(text);
            assert_eq!(link.host, host, "{text}");
            assert!(link.warnings == warnings, "{text}: {:?}", link.warnings);
            assert_eq!(link.url, text.trim());
        }
    }

    #[test]
    fn international_names_are_shown_both_ways() {
        for (text, letters, ascii, is_mixed) in [
            (
                "https://b\u{fc}cher.example",
                "b\u{fc}cher.example",
                "xn--bcher-kva.example",
                false,
            ),
            (
                "https://xn--bcher-kva.example",
                "b\u{fc}cher.example",
                "xn--bcher-kva.example",
                false,
            ),
            (
                "https://\u{43f}\u{440}\u{438}\u{43a}\u{43b}\u{430}\u{434}.\u{443}\u{43a}\u{440}",
                "\u{43f}\u{440}\u{438}\u{43a}\u{43b}\u{430}\u{434}.\u{443}\u{43a}\u{440}",
                "xn--80aikifvh.xn--j1amh",
                false,
            ),
            // A Cyrillic "а" in a Latin name.
            (
                "https://p\u{430}ypal.example",
                "p\u{430}ypal.example",
                "xn--pypal-4ve.example",
                true,
            ),
            (
                "https://\u{65e5}\u{672c}go.example",
                "\u{65e5}\u{672c}go.example",
                "xn--go-5t7du0c.example",
                false,
            ),
        ] {
            let link = link(text);
            assert_eq!(link.host, letters);
            let [
                LinkWarning::International {
                    letters: l,
                    ascii: a,
                    is_mixed: m,
                },
            ] = &link.warnings[..]
            else {
                panic!("{text}: {:?}", link.warnings);
            };
            assert_eq!((l.as_str(), *m), (letters, is_mixed), "{text}");
            assert_eq!(a, ascii);
            assert_eq!(
                a.split('.').map(to_letters).collect::<Vec<_>>().join("."),
                letters
            );
        }
        // Not valid, so it stays as it is, with the warning.
        assert_eq!(
            link("https://xn--99999999999.example").host,
            "xn--99999999999.example"
        );
        assert_eq!(link("https://xn--.example").warnings.len(), 1);
    }

    #[test]
    fn what_only_looks_like_a_link_is_text() {
        for text in [
            "https://",
            "https:///?x",
            "https://a b",
            "https://a\u{1}b",
            "example.org",
            "",
            " ",
        ] {
            assert!(Payload::parse(text) == Payload::Text(text.into()), "{text}");
        }
    }

    #[test]
    fn wifi_codes_are_taken_apart() {
        let wifi_of = |text: &str| {
            let wifi = wifi(text);
            let password = wifi.password.map(|p| p.reveal().to_owned());
            (wifi.network, wifi.security, password, wifi.is_hidden)
        };
        let some = |text: &str| Some(text.to_owned());
        for (text, network, security, password, hidden) in [
            (
                "WIFI:T:WPA;S:Home;P:pa ss;;",
                "Home",
                Security::Wpa,
                some("pa ss"),
                false,
            ),
            (
                "wifi:H:true;P:x;S:Home;T:sae;;",
                "Home",
                Security::Wpa3,
                some("x"),
                true,
            ),
            (
                r#"WIFI:S:a\;b\\;P:\"q\:\,;T:WEP;;"#,
                r"a;b\",
                Security::Wep,
                some("\"q:,"),
                false,
            ),
            ("WIFI:S:Open;;", "Open", Security::Open, None, false),
            (
                "WIFI:T:nopass;S:Open;P:;;",
                "Open",
                Security::Open,
                None,
                false,
            ),
            (
                r#"WIFI:T:WPA;S:"cafe";P:"12345678";;"#,
                "cafe",
                Security::Wpa,
                some("12345678"),
                false,
            ),
            (
                r#"WIFI:S:"my cafe";;"#,
                "\"my cafe\"",
                Security::Open,
                None,
                false,
            ),
            // Cut off, or without its kind.
            (
                "WIFI:S:Home;P:secret",
                "Home",
                Security::Unknown,
                some("secret"),
                false,
            ),
            (
                r"WIFI:S:Home;P:x\",
                "Home",
                Security::Unknown,
                some("x"),
                false,
            ),
        ] {
            assert_eq!(
                wifi_of(text),
                (network.into(), security, password, hidden),
                "{text}"
            );
        }
        for text in ["WIFI:", "WIFI:;;", "WIFI:S:;P:;;", "WIFI:T:WPA", "WIF"] {
            assert!(matches!(Payload::parse(text), Payload::Text(_)), "{text}");
        }
        // Damaged, but there is a password in it.
        for text in [
            "WIFI:S:;P:x;;",
            "WIFI:T:WPA;P:x;;",
            "WIFI:P:x",
            "WIFI: T:WPA; P:x;;",
        ] {
            let wifi = wifi(text);
            assert_eq!(wifi.network, "", "{text}");
            assert_eq!(wifi.password.unwrap().reveal(), "x", "{text}");
            assert!(Payload::parse(text).is_secret(), "{text}");
        }
        assert!(Payload::parse("WIFI:S:a;P:b;;").is_secret());
        assert!(!Payload::parse("WIFI:S:a;;").is_secret());
    }

    #[test]
    fn one_time_passwords_are_taken_apart() {
        let text = "otpauth://totp/Example%20Site:me%40example.org?secret=jbsw-y3dp%20ehpk3pxp%3D&issuer=Example+Site&period=60&digits=8&algorithm=sha256";
        let code = otp(text);
        assert_eq!(code.kind, OtpKind::Timed { period: 60 });
        assert_eq!(code.issuer.as_deref(), Some("Example Site"));
        assert_eq!(code.account.as_deref(), Some("me@example.org"));
        assert_eq!(code.key.unwrap().reveal(), "JBSWY3DPEHPK3PXP");
        assert_eq!((code.digits, code.algorithm.as_str()), (8, "SHA256"));
        assert_eq!(code.link.reveal(), text);

        let code = otp("OTPAUTH://HOTP/me?counter=7&secret=MFRGG");
        assert_eq!(code.kind, OtpKind::Counted { counter: 7 });
        assert_eq!((code.issuer, code.account.as_deref()), (None, Some("me")));
        assert_eq!((code.digits, code.algorithm.as_str()), (6, "SHA1"));
    }

    #[test]
    fn a_damaged_one_time_password_is_still_a_secret() {
        for text in [
            "otpauth://",
            "otpauth:x",
            "otpauth://totp/a?secret=1890",
            "otpauth://totp/%ff%2?secret",
            "otpauth-migration://offline?data=CjEKCkhlbGxvId6tvu8%3D",
        ] {
            let payload = Payload::parse(text);
            assert!(payload.is_secret(), "{text}");
            assert!(otp(text).key.is_none(), "{text}");
        }
        assert_eq!(
            otp("otpauth-migration://offline?data=x").kind,
            OtpKind::Export
        );
    }

    #[test]
    fn the_kind_of_code_and_its_bytes_count_too() {
        let product = Payload::of(Format::Ean13, "4006381333931", b"4006381333931");
        assert!(product == Payload::Product("4006381333931".into()));
        let of = |text: &str, bytes: &[u8]| Payload::of(Format::QrCode, text, bytes);
        for (text, bytes) in [
            ("a\0b", &b"a\0b"[..]),
            ("\u{8}\u{96}\u{1}", b"\x08\x96\x01"),
            ("\u{fffd}x", b"\xffx"),
        ] {
            assert!(of(text, bytes) == Payload::Binary, "{bytes:?}");
        }
        for (text, bytes) in [
            // From before Unicode.
            ("caf\u{e9}\n", &b"caf\xe9\n"[..]),
            ("[)>\u{1e}06\u{1d}1P", b"[)>\x1e06\x1d1P"),
        ] {
            assert!(of(text, bytes) == Payload::Text(text.into()), "{bytes:?}");
        }
    }

    #[test]
    fn nothing_is_shown_in_a_log() {
        for text in [
            "https://hunter2.example/hunter2",
            "http://xn--hunter2.example",
            "WIFI:S:hunter2;P:hunter2;;",
            "otpauth://totp/hunter2:hunter2?secret=HUNTER2&algorithm=hunter2",
            "hunter2",
            "mailto:hunter2@example.org",
            "sms:123:hunter2",
            "geo:0,0?q=hunter2",
            "MECARD:N:hunter2;;",
            "BEGIN:VEVENT\nSUMMARY:hunter2",
            "hunter2://hunter2",
        ] {
            let payload = Payload::parse(text);
            let mut shown = format!("{payload:?}");
            match payload {
                Payload::Link(link) => shown += &format!("{link:?} {:?}", link.warnings),
                Payload::Wifi(wifi) => shown += &format!("{wifi:?} {:?}", wifi.password),
                Payload::OneTimePassword(code) => {
                    shown += &format!("{code:?} {:?} {:?}", code.key, code.link)
                }
                Payload::Mail(mail) => shown += &format!("{mail:?}"),
                Payload::Contact(contact) => shown += &format!("{contact:?}"),
                _ => {}
            }
            assert!(!shown.to_lowercase().contains("hunter2"), "{shown}");
        }
    }

    #[test]
    fn what_cannot_be_seen_is_shown() {
        assert_eq!(
            visible("a\r\nb\tc\rd\x1b[0m\x7f"),
            "a\nb\tc\u{240d}d\u{241b}[0m\u{2421}"
        );
        assert_eq!(visible("moc.\u{202e}exe\u{85}"), "moc.<U+202E>exe<U+0085>");
        // Joined emojis stay whole.
        assert_eq!(
            visible("\u{1f468}\u{200d}\u{1f469}"),
            "\u{1f468}\u{200d}\u{1f469}"
        );
        assert!(
            is_risky_to_paste("ls\n") && is_risky_to_paste("\x1b") && !is_risky_to_paste("ls -l")
        );
        for (text, shown) in [
            // Tags that say "hi", after a letter and after a flag.
            ("a\u{e0068}\u{e0069}", "a<U+E0068><U+E0069>"),
            ("\u{1f3f4}\u{e0068}\u{e0069}", "\u{1f3f4}<U+E0068><U+E0069>"),
            ("a\u{180e}\u{3164}\u{115f}b", "a<U+180E><U+3164><U+115F>b"),
            // A red heart, and one with something behind it.
            ("\u{2764}\u{fe0f}", "\u{2764}\u{fe0f}"),
            ("\u{2764}\u{fe0f}\u{fe01}", "\u{2764}\u{fe0f}<U+FE01>"),
            ("\u{fe01}a\u{e0101}", "<U+FE01>a<U+E0101>"),
        ] {
            assert_eq!(visible(text), shown);
        }
        let scotland = "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}";
        assert_eq!(visible(scotland), scotland);
        let more = format!("{scotland}\u{e0068}");
        assert_eq!(visible(&more), format!("{scotland}<U+E0068>"));
        let long = format!("\u{1f3f4}{}\u{e007f}", "\u{e0061}".repeat(7));
        assert!(visible(&long).contains("<U+E0061>"));
    }
}
