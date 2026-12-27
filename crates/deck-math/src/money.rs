//! An amount of money and nothing else: `10,3 USD`, `$5`, `10 canadian dollar`. Reading it, completing the
//! currency, and converting it into several others.

use crate::currency::{self, Currency, Quote, RateProvider};
use crate::date::month_from_name;
use crate::format::{self, NumberFormat};
use crate::{MAX_INPUT_LEN, functions, lexer, parser, units};

/// The currencies that are traded most, roughly in the order of the triennial survey of the Bank for
/// International Settlements, then the crypto currencies that are known best. They come before the others
/// when a text could mean several.
const TRADED: &[&str] = &[
    "USD", "EUR", "JPY", "GBP", "CNY", "CHF", "AUD", "CAD", "HKD", "SGD", "INR", "KRW", "SEK",
    "MXN", "NZD", "NOK", "TWD", "BRL", "ZAR", "PLN", "BTC", "ETH", "USDT",
];

/// What people type for a currency although it is something else, or the start of several codes, and what it
/// can stand for. These also win over units: `us` is a microsecond, and a pound a weight.
const SHORT: &[(&str, &[&str])] = &[
    ("us", &["USD"]),
    ("tr", &["TRY"]),
    ("tl", &["TRY"]),
    ("pound", &["GBP"]),
    ("pounds", &["GBP"]),
    ("kr", &["SEK", "NOK", "DKK", "ISK"]),
    ("rs", &["INR", "PKR", "LKR", "NPR", "MUR", "SCR"]),
];

/// The ones of [`SHORT`] that are also on the way to something longer, or stand for several.
const OPEN: &[&str] = &["us", "tr", "kr", "rs"];

/// Codes that are words or names with a number after them, such as `try 10` and `php 8`. Before an amount they
/// count only in capitals.
const WORDS_BEFORE_NUMBERS: &[&str] = &[
    "ada", "apt", "atom", "bob", "cop", "dash", "dot", "gel", "hype", "link", "mad", "mana",
    "near", "php", "render", "ron", "try", "uni", "vet",
];

/// Words that follow a number without being the start of a currency.
const OTHER_WORDS: &[&str] = &[
    "am", "an", "at", "be", "by", "cent", "cents", "do", "for", "from", "it", "no", "on", "pm",
    "so", "the", "time", "times", "with",
];

/// An amount of money as it was typed, with the currencies it can mean.
///
/// The number follows the rules of the calculator:
///
/// * A comma is a decimal sign, `10,3` and `0,125`, unless it can group thousands: it does when exactly three
///   digits follow it and one to three stand before it, the first of which is not 0. So `1,234` is a thousand.
/// * A single point is a decimal sign, also in `1.000`.
/// * These two follow the number format of the user where it says something else: with `1.234,5`, `1.000` is a
///   thousand and `1,234` a little more than one. So a result that is typed again means the same.
/// * With both, the last one is the decimal sign: `1.000,50` and `1,000.50` are the same.
/// * A space, `'` or `_` groups too: `1 000 000`.
#[derive(Clone, Debug, PartialEq)]
pub struct MoneyInput {
    /// How much; never negative.
    pub amount: f64,
    /// The amount as it was typed, such as "10,3".
    pub number: String,
    /// The currencies that the text can mean, best first, see [`complete_currency`]. Never empty.
    pub currencies: Vec<&'static Currency>,
    /// Whether the first one was typed in full, by its code, sign or name. Otherwise it completes the text.
    pub is_exact: bool,
    /// Whether that was its code or sign, so that nothing else can be meant. A name such as "dollar" is also a
    /// part of others.
    pub is_code: bool,
}

impl MoneyInput {
    /// Reads `input`, or returns `None` if it is not an amount with a currency and nothing else.
    ///
    /// The currency follows the amount, with or without a space. A sign and a code may also come first:
    /// `$5`, `EUR 10`; there a code counts in lower case only if it is one of the most traded or of
    /// `preferred`, and no word such as `try`. A number alone, a sum, a conversion (`10 usd to uah`) and a
    /// unit of measure (`10 min`) are for the calculator.
    ///
    /// `preferred` has the currencies that the user converts into, which come first among equals, and
    /// `format` is how they write numbers. This is fast enough for every keystroke.
    #[must_use]
    pub fn parse(
        input: &str,
        preferred: &[&'static Currency],
        format: NumberFormat,
    ) -> Option<Self> {
        let input = input.trim();
        if input.len() > MAX_INPUT_LEN {
            return None;
        }
        let Some((amount, len)) = lexer::leading_number(input, format) else {
            return Self::after_currency(input, preferred, format);
        };
        let typed = input[len..].trim_start();
        if !means_money(typed) {
            return None;
        }
        let (currencies, is_exact, is_code) = complete(typed, preferred);
        (!currencies.is_empty()).then(|| Self {
            amount,
            number: input[..len].trim_end().to_owned(),
            currencies,
            is_exact,
            is_code,
        })
    }

    /// `$5` and `EUR 10`.
    fn after_currency(
        input: &str,
        preferred: &[&'static Currency],
        format: NumberFormat,
    ) -> Option<Self> {
        let number_at = input.find(|c: char| c.is_ascii_digit())?;
        // `.5`
        let number_at = number_at - usize::from(input[..number_at].ends_with('.'));
        let (typed, number) = (input[..number_at].trim_end(), &input[number_at..]);
        let (amount, len) = lexer::leading_number(number, format)?;
        if len != number.len() {
            return None;
        }
        let lower = typed.to_lowercase();
        let is_word =
            WORDS_BEFORE_NUMBERS.contains(&lower.as_str()) || currency::is_only_a_word(typed);
        let is_code = |c: &&Currency| {
            let is_meant = !is_word && (is_traded(c) || preferred.contains(c));
            c.code() == typed || (is_meant && c.code().eq_ignore_ascii_case(typed))
        };
        let is_sign = |c: &&Currency| has_sign(c, &lower);
        let currency = Currency::all().iter().find(|c| is_sign(c) || is_code(c))?;
        Some(Self {
            amount,
            number: number.to_owned(),
            currencies: vec![currency],
            is_exact: true,
            is_code: true,
        })
    }

    /// The same amount of another currency, as it can be typed: "10,3 CAD".
    #[must_use]
    pub fn typed_in(&self, currency: &Currency) -> String {
        format!("{} {}", self.number, currency.code())
    }

    /// The currency that is meant, as far as anybody can tell.
    #[must_use]
    pub fn currency(&self) -> &'static Currency {
        // `parse` returns none without a currency; the dollar only stands in for one made by hand.
        let first = self.currencies.first().copied();
        first.unwrap_or(&Currency::all()[0])
    }
}

/// Whether the text after a number may be a currency at all.
fn means_money(typed: &str) -> bool {
    let lower = typed.to_lowercase();
    if SHORT.iter().any(|(short, _)| *short == lower) {
        return true;
    }
    if currency::is_only_a_word(typed) {
        return false;
    }
    // Also `CUP` in capitals, although the cup is a unit, and `npr`, although it is a function.
    let mut all = Currency::all().iter();
    if all.any(|c| c.code().eq_ignore_ascii_case(typed)) {
        return true;
    }
    !(OTHER_WORDS.contains(&lower.as_str())
        || parser::is_reserved(&lower)
        || functions::lookup(typed).is_some()
        || month_from_name(typed).is_some()
        || units::is_measure(typed))
}

/// The currencies that a text can mean, best first; none if there is no such currency. Case does not matter.
///
/// 1. The code or a sign: `usd`, `€`.
/// 2. A whole name, also in the plural: `dollars`, `canadian dollar`; and the short forms `us`, `tr`, `tl` and
///    `pound`, which are the dollar, the Turkish lira and the pound sterling, `kr`, which is any krona or
///    krone, and `rs`, which is any rupee.
/// 3. The start of a code: `us`, `uz`.
/// 4. The start of a name or of words in it, in their order: `rup`, `canad`, `hong dol`, `dollar`.
///
/// Among equals the `preferred` ones come first (those the user converts into), then those that are traded
/// most, then the rest in the order of [`Currency::all`], where crypto currencies are last; the same goes for
/// several preferred ones. A single letter completes to nothing.
#[must_use]
pub fn complete_currency(typed: &str, preferred: &[&'static Currency]) -> Vec<&'static Currency> {
    complete(typed, preferred).0
}

/// Whether this is a sign of the currency; give it in lower case.
fn has_sign(currency: &Currency, lower: &str) -> bool {
    let mut signs = currency.signs().iter();
    signs.any(|sign| sign.to_lowercase() == lower)
}

fn is_traded(currency: &Currency) -> bool {
    TRADED.contains(&currency.code())
}

/// [`complete_currency`], whether the first one is there in full, and whether by its code or sign.
fn complete(typed: &str, preferred: &[&'static Currency]) -> (Vec<&'static Currency>, bool, bool) {
    let lower = typed.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let text = words.join(" ");
    let mut found: Vec<_> = Currency::all()
        .iter()
        .enumerate()
        .filter_map(|(place, currency)| {
            let likeness = likeness(currency, &text, &words)?;
            let traded = TRADED.iter().position(|code| *code == currency.code());
            let key = (
                likeness,
                !preferred.contains(&currency),
                traded.unwrap_or(TRADED.len()),
                place,
            );
            Some((key, currency))
        })
        .collect();
    found.sort_unstable_by_key(|(key, _)| *key);
    let best = found.first().map(|((likeness, ..), _)| *likeness);
    let is_exact = best.is_some_and(|likeness| likeness < 2);
    let is_exact = is_exact && !OPEN.contains(&text.as_str());
    (
        found.into_iter().map(|(_, currency)| currency).collect(),
        is_exact,
        best == Some(0),
    )
}

/// How well a text fits a currency, 0 being best; see [`complete_currency`].
fn likeness(currency: &Currency, text: &str, words: &[&str]) -> Option<u8> {
    if text.is_empty() {
        return None;
    }
    let code = currency.code();
    if code.eq_ignore_ascii_case(text) || has_sign(currency, text) {
        return Some(0);
    }
    if text.chars().count() < 2 {
        return None;
    }
    let singular = text.strip_suffix('s').unwrap_or(text);
    let is_short = SHORT
        .iter()
        .any(|(short, means)| *short == text && means.contains(&code));
    if is_short
        || currency
            .names()
            .any(|name| name == text || name == singular)
    {
        return Some(1);
    }
    // Codes are ASCII.
    if code
        .get(..text.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(text))
    {
        return Some(2);
    }
    currency
        .names()
        .any(|name| starts_words(&name, words))
        .then_some(3)
}

/// Whether the typed words start words of `name`, in the same order. The last one may be a plural.
fn starts_words(name: &str, typed: &[&str]) -> bool {
    let mut rest = name.split(' ');
    typed.iter().enumerate().all(|(index, typed_word)| {
        let is_last = index + 1 == typed.len();
        rest.any(|word| {
            word.starts_with(typed_word) || (is_last && typed_word.strip_suffix('s') == Some(word))
        })
    })
}

/// An amount in one of the currencies it was to be converted into.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversion {
    /// The currency it is converted into.
    pub to: &'static Currency,
    /// The amount, or `None` if there is no rate for this pair.
    pub converted: Option<Converted>,
}

/// The result of a [`Conversion`].
#[derive(Clone, Debug, PartialEq)]
pub struct Converted {
    /// How much it is, unrounded.
    pub amount: f64,
    /// The rate, its age and its sources.
    pub quote: Quote,
}

/// Converts an amount into each of `targets`, in their order. `from` itself and repeated currencies are left
/// out. A currency without a rate stays in the list and says so.
#[must_use]
pub fn convert_all(
    amount: f64,
    from: &'static Currency,
    targets: &[&'static Currency],
    rates: &dyn RateProvider,
) -> Vec<Conversion> {
    let is_new = |(index, to): &(usize, &&'static Currency)| {
        **to != from && !targets[..*index].contains(*to)
    };
    let convert = |to: &'static Currency| {
        let quote = rates.quote(from.code(), to.code())?;
        let amount = amount * quote.rate;
        let is_rate = quote.rate.is_finite() && quote.rate > 0.0 && amount.is_finite();
        is_rate.then_some(Converted { amount, quote })
    };
    let targets = targets.iter().enumerate().filter(is_new);
    targets
        .map(|(_, to)| Conversion {
            to,
            converted: convert(to),
        })
        .collect()
}

/// An amount without its code, such as "1,234.50", as [`money_text`] writes it.
#[must_use]
pub fn amount_text(amount: f64, currency: &Currency, format: NumberFormat) -> String {
    format::money(amount, currency, format)
}

/// An amount with its code, such as "1,234.50 USD" or "0.00020032 BTC", rounded to the digits of the currency.
/// Amounts that this would change noticeably keep three digits that count. For the clipboard use
/// [`NumberFormat::PLAIN`].
#[must_use]
pub fn money_text(amount: f64, currency: &Currency, format: NumberFormat) -> String {
    format!(
        "{} {}",
        format::money(amount, currency, format),
        currency.code()
    )
}

/// An amount as somebody typed it, with its code: "10.30 USD", but "0.015 USD" and "0.5 JPY", because this is for
/// checking how it was read.
#[must_use]
pub fn typed_text(amount: f64, currency: &Currency, format: NumberFormat) -> String {
    let amount = format::typed(amount, currency, format);
    format!("{amount} {}", currency.code())
}

/// A rate as a sentence, such as "1 USD = 44.944 UAH". Five digits are more than the sources agree on. A small
/// one is told the other way around, as such prices are: "1 BTC = 2,243,600 UAH".
#[must_use]
pub fn rate_text(from: &Currency, to: &Currency, rate: f64, format: NumberFormat) -> String {
    if rate < 0.001 && (1.0 / rate).is_finite() {
        return rate_text(to, from, 1.0 / rate, format);
    }
    let rate = format::rounded(rate, 5, format);
    format!("1 {} = {rate} {}", from.code(), to.code())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::currency::RateTable;

    fn codes(currencies: &[&'static Currency]) -> Vec<&'static str> {
        currencies.iter().map(|currency| currency.code()).collect()
    }

    fn currencies(codes: &[&str]) -> Vec<&'static Currency> {
        codes
            .iter()
            .map(|code| Currency::find(code).unwrap())
            .collect()
    }

    fn read(input: &str) -> Option<(f64, &'static str, bool)> {
        read_as(input, &["USD", "EUR", "BTC"], NumberFormat::default())
    }

    fn read_as(
        input: &str,
        preferred: &[&str],
        format: NumberFormat,
    ) -> Option<(f64, &'static str, bool)> {
        let input = MoneyInput::parse(input, &currencies(preferred), format)?;
        Some((input.amount, input.currency().code(), input.is_exact))
    }

    const POINT_COMMA: NumberFormat = NumberFormat {
        group_separator: Some('.'),
        decimal_separator: ',',
    };
    const SPACE_COMMA: NumberFormat = NumberFormat {
        group_separator: Some('\u{a0}'),
        decimal_separator: ',',
    };

    #[test]
    fn what_users_type() {
        for (input, amount, code, is_exact) in [
            ("10,3 USD", 10.3, "USD", true),
            ("10US", 10.0, "USD", false),
            ("10 us", 10.0, "USD", false),
            ("10usd", 10.0, "USD", true),
            (" 10  Usd ", 10.0, "USD", true),
            ("10 btc", 10.0, "BTC", true),
            ("0,5 btc", 0.5, "BTC", true),
            ("10 uah", 10.0, "UAH", true),
            ("10 rub", 10.0, "RUB", true),
            ("10 rup", 10.0, "INR", false),
            ("10 RUP", 10.0, "INR", false),
            ("10 tr", 10.0, "TRY", false),
            ("10 TR", 10.0, "TRY", false),
            ("10 tl", 10.0, "TRY", true),
            ("10 TL", 10.0, "TRY", true),
            ("10 kr", 10.0, "SEK", false),
            ("10kr", 10.0, "SEK", false),
            ("10 rs", 10.0, "INR", false),
            ("10 Rs", 10.0, "INR", false),
            ("10 krw", 10.0, "KRW", true),
            ("10 rsd", 10.0, "RSD", true),
            ("10 dollar", 10.0, "USD", true),
            ("10 dollars", 10.0, "USD", true),
            ("10 dol", 10.0, "USD", false),
            ("10 canadian dollar", 10.0, "CAD", true),
            ("10 Canadian  Dollars", 10.0, "CAD", true),
            ("10 canadian dol", 10.0, "CAD", false),
            ("10 canad", 10.0, "CAD", false),
            ("10 turkish lira", 10.0, "TRY", true),
            ("10 united states dollars", 10.0, "USD", true),
            ("10 pounds", 10.0, "GBP", true),
            ("10 usdt", 10.0, "USDT", true),
            ("10 tether", 10.0, "USDT", true),
            ("10 eth", 10.0, "ETH", true),
            ("10 sol", 10.0, "SOL", true),
            ("1.000,50 eur", 1000.5, "EUR", true),
            ("1,000.50 usd", 1000.5, "USD", true),
            ("1,000 usd", 1000.0, "USD", true),
            ("0,125 usd", 0.125, "USD", true),
            ("1 000 000 uah", 1e6, "UAH", true),
            ("10€", 10.0, "EUR", true),
            ("€10,3", 10.3, "EUR", true),
            ("$ 10", 10.0, "USD", true),
            ("$.5", 0.5, "USD", true),
            ("US$10", 10.0, "USD", true),
            ("us$10", 10.0, "USD", true),
            ("R$10", 10.0, "BRL", true),
            ("r$ 10", 10.0, "BRL", true),
            ("5 zł", 5.0, "PLN", true),
            ("EUR 10", 10.0, "EUR", true),
            ("usd 1,5", 1.5, "USD", true),
            ("UAH 10", 10.0, "UAH", true),
            ("10 ALL", 10.0, "ALL", true),
            ("10 CUP", 10.0, "CUP", true),
            ("10 npr", 10.0, "NPR", true),
            ("10 TOP", 10.0, "TOP", true),
        ] {
            assert_eq!(read(input), Some((amount, code, is_exact)), "{input}");
        }
    }

    #[test]
    fn a_code_of_the_user_may_come_first_in_any_case() {
        let list = ["UAH", "RUB", "TRY", "PHP", "LINK", "TOP"];
        for (input, code) in [("uah 10", "UAH"), ("Rub 10", "RUB"), ("TRY 10", "TRY")] {
            let read = read_as(input, &list, NumberFormat::default());
            assert_eq!(read, Some((10.0, code, true)), "{input}");
        }
        assert_eq!(read("uah 10"), None, "not one of the list");
        for word in ["try 10", "Try 10", "php 8", "link 2", "top 10"] {
            assert_eq!(read_as(word, &list, NumberFormat::default()), None);
        }
    }

    #[test]
    fn the_number_format_decides_what_could_be_either() {
        let formats = [
            NumberFormat::default(),
            POINT_COMMA,
            SPACE_COMMA,
            NumberFormat::PLAIN,
        ];
        for (number, expected) in [
            ("1.000", [1.0, 1000.0, 1.0, 1.0]),
            ("1,234", [1234.0, 1.234, 1.234, 1234.0]),
            ("0.125", [0.125; 4]),
            ("0,125", [0.125; 4]),
            ("10,3", [10.3; 4]),
            ("10.3", [10.3; 4]),
            ("1.000,50", [1000.5; 4]),
            ("1,000.50", [1000.5; 4]),
            ("1 000", [1000.0; 4]),
            ("1.000.000", [1e6; 4]),
        ] {
            for (format, amount) in formats.into_iter().zip(expected) {
                for input in [format!("{number} btc"), format!("BTC {number}")] {
                    let read = read_as(&input, &[], format);
                    assert_eq!(read, Some((amount, "BTC", true)), "{input} {format:?}");
                }
            }
        }
        // What is shown is read as the same amount.
        for format in formats {
            for (code, amount) in [
                ("JPY", 1234.0),
                ("KWD", 1.234),
                ("BTC", 1.234),
                ("USD", 1234.5),
                ("USD", 1_234_567.0),
                ("BTC", 0.000_000_446),
            ] {
                let text = money_text(amount, Currency::find(code).unwrap(), format);
                let read = read_as(&text, &[], format);
                assert_eq!(read, Some((amount, code, true)), "{text} {format:?}");
            }
        }
    }

    #[test]
    fn another_currency_takes_the_place_of_the_typed_one() {
        let cad = Currency::find("CAD").unwrap();
        for (input, is_code, expected) in [
            ("10,3 dol", false, "10,3 CAD"),
            ("10dollar", false, "10 CAD"),
            ("1 000 usd", true, "1 000 CAD"),
            ("$ .5", true, ".5 CAD"),
        ] {
            let input = MoneyInput::parse(input, &[], NumberFormat::default()).unwrap();
            assert_eq!(input.is_code, is_code);
            assert_eq!(input.typed_in(cad), expected);
            let again = MoneyInput::parse(expected, &[], NumberFormat::default()).unwrap();
            assert_eq!((again.amount, again.currency()), (input.amount, cad));
        }
    }

    #[test]
    fn what_is_not_money() {
        for input in [
            "",
            "10",
            "10,3",
            " ",
            "usd",
            "dollar",
            "10 us states",
            "10 us states dollar",
            "10 usd to uah",
            "10 usd in",
            "10 usd + 5",
            "10 + 5 usd",
            "-10 usd",
            "10%",
            "10 % usd",
            "10 u",
            "10 e",
            "10 min",
            "10 m",
            "10 km",
            "10 in",
            "10 lb",
            "10 cup",
            "10 cups",
            "10 cent",
            "50 Cent",
            "50 cents",
            "10 all",
            "10 top",
            "10 to",
            "10 pm",
            "10 mar",
            "24 dec",
            "10 sin",
            "10 pi",
            "10 phi",
            "10 days",
            "10 top songs",
            "1.2.3 usd",
            "24.12.2026 usd",
            "10:30 usd",
            "0x10 usd",
            "1,2,3 usd",
            "10 usd 5",
            "$5 usd",
            "$",
            "$5+",
            "try 10",
            "top 10",
            "all 4",
            "mad 10",
            "link 2",
            "windows 10",
            "area 51",
            "7 zip",
            "10 dollar store",
            "10 xyz",
            "10 \u{1f600}",
            "usd eur",
        ] {
            assert_eq!(read(input), None, "{input}");
        }
        assert_eq!(read(&"9".repeat(MAX_INPUT_LEN + 1)), None);
    }

    #[test]
    fn nothing_that_the_calculator_reads_is_money() {
        for input in [
            "10 usd to eur",
            "2+2",
            "10 phi",
            "5 ft 3 in",
            "10 km in mi",
            "5!",
            "$5 + €3",
        ] {
            assert_eq!(read(input), None, "{input}");
        }
        for input in [
            "10 usd",
            "10us",
            "$5",
            "10 canadian dollar",
            "10 rup",
            "10 tl",
            "10 kr",
            "10 rs",
        ] {
            assert!(!crate::is_math_like(input), "{input}");
        }
    }

    #[test]
    fn completion_has_an_order() {
        let first = |typed: &str, preferred: &[&str], count: usize| {
            let mut found = complete_currency(typed, &currencies(preferred));
            found.truncate(count);
            codes(&found)
        };
        // The code, then longer codes; among those the traded ones first.
        assert_eq!(first("us", &[], 4), ["USD", "USDT", "USDC", "USDE"]);
        assert_eq!(first("usd", &[], 2), ["USD", "USDT"]);
        assert_eq!(first("usdt", &[], 9), ["USDT"]);
        assert_eq!(first("bt", &[], 2), ["BTC", "BTN"]);
        assert_eq!(first("tr", &[], 2), ["TRY", "TRX"]);
        // Even those who only convert into Tether mean dollars.
        assert_eq!(first("us", &["USDT", "TRX"], 2), ["USD", "USDT"]);
        assert_eq!(first("tr", &["TRX"], 2), ["TRY", "TRX"]);
        // Short forms of several, of which the user has one.
        assert_eq!(first("kr", &[], 5), ["SEK", "NOK", "DKK", "ISK", "KRW"]);
        assert_eq!(first("kr", &["DKK"], 2), ["DKK", "SEK"]);
        assert_eq!(first("kr", &["KRW"], 1), ["SEK"]);
        assert_eq!(first("rs", &[], 3), ["INR", "PKR", "LKR"]);
        assert_eq!(first("rs", &["NPR"], 2), ["NPR", "INR"]);
        assert_eq!(first("tl", &[], 9), ["TRY"]);
        // Names.
        assert_eq!(
            first("dollar", &[], 6),
            ["USD", "AUD", "CAD", "HKD", "SGD", "NZD"]
        );
        assert_eq!(
            first("dollar", &["CAD", "NZD"], 4),
            ["USD", "CAD", "NZD", "AUD"]
        );
        assert_eq!(first("dol", &["CAD"], 2), ["CAD", "USD"]);
        assert_eq!(first("rup", &[], 4), ["INR", "PKR", "LKR", "NPR"]);
        assert_eq!(first("rup", &["PKR"], 2), ["PKR", "INR"]);
        assert!(first("rup", &[], 99).contains(&"IDR"), "the rupiah");
        assert_eq!(first("canadian dollar", &["USD"], 9), ["CAD"]);
        assert_eq!(first("hong dol", &[], 9), ["HKD"]);
        assert_eq!(first("lira", &[], 1), ["TRY"]);
        assert_eq!(first("peso", &[], 2), ["MXN", "PHP"]);
        assert_eq!(first("\u{20b4}", &[], 9), ["UAH"]);
        assert_eq!(first("bit", &[], 2), ["BTC", "BCH"]);
        // A code comes before a name.
        assert_eq!(first("sol", &[], 2), ["SOL", "PEN"]);
        for nothing in ["", " ", "u", "xyz", "dollar canadian", "us states"] {
            assert_eq!(first(nothing, &["USD"], 9), [""; 0], "{nothing:?}");
        }
    }

    #[test]
    fn every_currency_is_found_by_what_it_is_called() {
        for currency in Currency::all() {
            for typed in currency
                .names()
                .map(String::from)
                .chain([currency.code().into()])
            {
                let found = complete_currency(&typed, &[]);
                assert_eq!(found[0], currency, "{typed}");
                let input = format!("1 {}", typed.to_uppercase());
                assert_eq!(read(&input).unwrap().1, currency.code(), "{input}");
            }
        }
    }

    #[test]
    fn codes_are_nothing_else() {
        for currency in Currency::all() {
            let lower = currency.code().to_lowercase();
            let is_word = currency::is_only_a_word(&lower);
            assert_eq!(means_money(&lower), !is_word, "{lower}");
        }
    }

    #[test]
    fn an_amount_becomes_several() {
        let rates = RateTable::new("USD", [("EUR", 0.8), ("UAH", 40.0), ("BTC", 0.000_02)]);
        let targets = currencies(&["USD", "EUR", "TRY", "BTC", "EUR"]);
        let show = |amount, from: &str| -> Vec<String> {
            let found = convert_all(amount, Currency::find(from).unwrap(), &targets, &rates);
            let text = |result: &Conversion| match &result.converted {
                Some(converted) => money_text(converted.amount, result.to, NumberFormat::default()),
                None => format!("no {}", result.to.code()),
            };
            found.iter().map(text).collect()
        };
        assert_eq!(show(10.3, "USD"), ["8.24 EUR", "no TRY", "0.000206 BTC"]);
        // Through the dollar.
        assert_eq!(
            show(100.0, "UAH"),
            ["2.50 USD", "2.00 EUR", "no TRY", "0.00005 BTC"]
        );
        assert_eq!(
            show(0.5, "BTC"),
            ["25,000.00 USD", "20,000.00 EUR", "no TRY"]
        );
        assert_eq!(show(1.0, "KWD"), ["no USD", "no EUR", "no TRY", "no BTC"]);
        let (usd, uah) = (targets[0], Currency::find("UAH").unwrap());
        let rate = rate_text(usd, uah, 44.944_366, NumberFormat::default());
        assert_eq!(rate, "1 USD = 44.944 UAH");
        // The other way around where nobody could read it.
        let find = |code| Currency::find(code).unwrap();
        for (from, to, rate, expected) in [
            ("UAH", "BTC", 1.0 / 2_243_600.0, "1 BTC = 2,243,600 UAH"),
            ("RUB", "BTC", 2.44e-7, "1 BTC = 4,098,361 RUB"),
            ("USD", "BTC", 0.000_02, "1 BTC = 50,000 USD"),
            ("JPY", "USD", 0.0064, "1 JPY = 0.0064 USD"),
        ] {
            let text = rate_text(find(from), find(to), rate, NumberFormat::default());
            assert_eq!(text, expected);
        }
    }
}
