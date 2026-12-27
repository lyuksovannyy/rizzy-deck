//! Numbers to text.

use crate::currency::Currency;
use crate::number::{Number, clean};
use crate::units::{Quantity, Unit};
use crate::value::Value;

/// Separators and precision of [`Evaluation::formatted`](crate::Evaluation::formatted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberFormat {
    /// Between groups of three digits, or `None` for no grouping.
    pub group_separator: Option<char>,
    /// Between the whole and the fractional digits.
    pub decimal_separator: char,
}

impl Default for NumberFormat {
    fn default() -> Self {
        Self {
            group_separator: Some(','),
            decimal_separator: '.',
        }
    }
}

impl NumberFormat {
    /// No grouping and a decimal point, which other programs can read.
    pub const PLAIN: Self = Self {
        group_separator: None,
        decimal_separator: '.',
    };
}

const PLAIN: NumberFormat = NumberFormat::PLAIN;

/// More digits than this carry binary representation noise.
const MAX_DIGITS: i32 = 15;
/// Digits of an unending fraction.
const NUMBER_DIGITS: i32 = 12;
const QUANTITY_DIGITS: i32 = 9;

/// How the last operation wants its result shown.
#[derive(Clone, Debug)]
pub(crate) enum Style {
    Plain,
    Radix(u32),
    /// As a sum of units, largest first: `5 ft 3 in`.
    Split(Vec<Unit>),
    /// A moment to the second, because seconds were asked for.
    Seconds,
}

/// The text to show and the text to copy.
pub(crate) fn format(value: &Value, style: &Style, format: NumberFormat) -> (String, String) {
    match value {
        Value::Number(number) => {
            if let (Style::Radix(radix), Some(int)) = (style, number.as_int()) {
                return (
                    in_radix(int, *radix, format, true),
                    in_radix(int, *radix, format, false),
                );
            }
            (
                self::number(*number, NUMBER_DIGITS, format),
                self::number(*number, MAX_DIGITS, PLAIN),
            )
        }
        Value::Percent(percent) => (
            float(*percent, NUMBER_DIGITS, format) + "%",
            float(*percent, MAX_DIGITS, PLAIN) + "%",
        ),
        Value::Quantity(quantity) => self::quantity(quantity, style, format),
        Value::Date(date) => (format!("{date} ({})", date.weekday()), date.to_string()),
        Value::Moment(moment) => {
            let local = moment.local;
            let (hour, minute, _) = local.time();
            // Seconds matter in what was typed, but are noise in "now + 3 h".
            let shown = if moment.unix_time.is_some() && !matches!(style, Style::Seconds) {
                format!("{} {hour:02}:{minute:02}", local.date)
            } else {
                local.to_string()
            };
            (
                format!("{shown} ({})", local.date.weekday()),
                local.to_string(),
            )
        }
    }
}

fn quantity(quantity: &Quantity, style: &Style, format: NumberFormat) -> (String, String) {
    let (value, unit) = (clean(quantity.value), &quantity.unit);
    let label = unit.label(value);
    let with_label = |number: String| {
        // The degree of an angle hugs its number; `°C` does not.
        if label == "°" {
            format!("{number}°")
        } else {
            format!("{number} {label}")
        }
    };
    if let Some(decimals) = unit.as_currency().and_then(Currency::decimals) {
        if value.abs() < 1e15 {
            // A small amount keeps digits that count.
            let write = |format| match fits(value, decimals) {
                true => fixed(value, decimals, format),
                false => small(value, format),
            };
            return (with_label(write(format)), with_label(write(PLAIN)));
        }
    }
    let shown = match style {
        Style::Split(units) => split(quantity, units, format),
        _ => None,
    };
    (
        shown.unwrap_or_else(|| with_label(float(value, QUANTITY_DIGITS, format))),
        with_label(float(value, MAX_DIGITS, PLAIN)),
    )
}

/// Whether an amount can be rounded to so many decimals without becoming a noticeably different one: 1.234
/// dollars can, 0.0064 cannot, which would be a cent.
fn fits(amount: f64, decimals: usize) -> bool {
    let scaled = clean(amount * 10_f64.powi(decimals as i32)).abs();
    scaled >= 100.0 || (scaled.round() - scaled).abs() <= 0.005 * scaled
}

/// A small amount with three digits that count, and without an exponent down to a trillionth.
fn small(amount: f64, format: NumberFormat) -> String {
    let (digits, exponent) = significant(amount, 3);
    if !(-12..-6).contains(&exponent) {
        return rounded(amount, 3, format);
    }
    let sign = if amount < 0.0 { "-" } else { "" };
    let zeros = "0".repeat((-exponent - 1) as usize);
    format!("{sign}0{}{zeros}{digits}", format.decimal_separator)
}

/// An amount that somebody typed, without the code: with the digits of the currency, and more if there were
/// more.
pub(crate) fn typed(amount: f64, currency: &Currency, format: NumberFormat) -> String {
    let scaled = amount * 10_f64.powi(currency.digits() as i32);
    match amount < 1e15 && clean(scaled).fract() == 0.0 {
        true => money(amount, currency, format),
        false => float(amount, MAX_DIGITS, format),
    }
}

/// An amount of a currency without its code. It is rounded to the digits of the currency, and one that this
/// would change noticeably keeps three digits that count: `0.0064` and `0.0000321` dollars.
pub(crate) fn money(amount: f64, currency: &Currency, format: NumberFormat) -> String {
    let digits = currency.digits();
    let amount = clean(amount);
    if !fits(amount, digits) {
        return small(amount, format);
    }
    if amount.abs() >= 1e15 {
        return float(amount, QUANTITY_DIGITS, format);
    }
    let text = fixed(amount, digits, format);
    if currency.is_padded() || digits == 0 {
        return text;
    }
    let text = text.trim_end_matches('0');
    text.trim_end_matches(format.decimal_separator).to_owned()
}

/// `value` with so many digits that count at most, but all of its whole ones.
pub(crate) fn rounded(value: f64, digits: i32, format: NumberFormat) -> String {
    let (_, exponent) = significant(value, digits);
    let digits = digits.max(exponent + 1).min(MAX_DIGITS);
    // Reading the text back gives the nearest number to it, which is written with these digits again.
    let text = format!("{value:.*e}", digits.max(1) as usize - 1);
    float(text.parse().unwrap_or(value), MAX_DIGITS, format)
}

/// Spreads a quantity over units, largest first, all but the last in whole numbers.
fn split(quantity: &Quantity, units: &[Unit], format: NumberFormat) -> Option<String> {
    let counts = split_counts(quantity, units)?;
    let mut parts: Vec<String> = counts
        .iter()
        .zip(units)
        .filter(|(count, _)| **count != 0.0)
        .map(|(count, unit)| {
            format!(
                "{} {}",
                float(*count, QUANTITY_DIGITS, format),
                unit.label(*count)
            )
        })
        .collect();
    if parts.is_empty() {
        let last = units.last()?;
        parts.push(format!("0 {}", last.label(0.0)));
    }
    let sign = if quantity.value < 0.0 { "-" } else { "" };
    Some(format!("{sign}{}", parts.join(" ")))
}

/// How many of each unit the magnitude of a quantity makes.
pub(crate) fn split_counts(quantity: &Quantity, units: &[Unit]) -> Option<Vec<f64>> {
    let last = units.last()?;
    let smallest = quantity.value.abs() * quantity.factor_to(last, None).ok()?;
    // Integers beyond this are not exact, and nobody reads 10^12 hours in minutes and seconds.
    if smallest >= 1e15 {
        return None;
    }
    // Rounded first, so that 59.9999999 s carries over.
    let mut rest = round_to(smallest, 6);
    let mut counts = Vec::with_capacity(units.len());
    for unit in &units[..units.len() - 1] {
        let size = Quantity::new(1.0, unit.clone())
            .factor_to(last, None)
            .ok()?;
        let count = (rest / size + 1e-9).floor();
        rest = (rest - count * size).max(0.0);
        counts.push(count);
    }
    counts.push(round_to(rest, 6));
    Some(counts)
}

fn round_to(value: f64, decimals: i32) -> f64 {
    let scale = 10_f64.powi(decimals);
    let rounded = (value * scale).round() / scale;
    if rounded.is_finite() { rounded } else { value }
}

pub(crate) fn number(number: Number, digits: i32, format: NumberFormat) -> String {
    match number {
        Number::Int(int) => {
            let sign = if int < 0 { "-" } else { "" };
            let digits = int.unsigned_abs().to_string();
            format!("{sign}{}", grouped(&digits, format))
        }
        Number::Float(value) => float(value, digits, format),
    }
}

/// `digits` limits only fractions that do not end: `0.1 + 0.2` is `0.3`, `1/3` has `digits` digits, and
/// `1234567890.12` stays whole.
fn float(value: f64, digits: i32, format: NumberFormat) -> String {
    let (mut mantissa, mut exponent) = significant(value, MAX_DIGITS);
    if digits < MAX_DIGITS && mantissa.len() as i32 > NUMBER_DIGITS {
        // At least two digits after the point, however large the number, unless it gets an exponent.
        let whole = if exponent < MAX_DIGITS {
            exponent + 1
        } else {
            0
        };
        (mantissa, exponent) = significant(value, digits.max(whole + 2).min(MAX_DIGITS));
    }
    let sign = if value < 0.0 { "-" } else { "" };
    if mantissa == "0" {
        return mantissa;
    }
    let point = format.decimal_separator;
    if !(-6..MAX_DIGITS).contains(&exponent) {
        let (first, rest) = mantissa.split_at(1);
        return if rest.is_empty() {
            format!("{sign}{first}e{exponent}")
        } else {
            format!("{sign}{first}{point}{rest}e{exponent}")
        };
    }
    if exponent < 0 {
        let zeros = "0".repeat((-exponent - 1) as usize);
        return format!("{sign}0{point}{zeros}{mantissa}");
    }
    let whole_len = exponent as usize + 1;
    if mantissa.len() <= whole_len {
        let whole = format!("{mantissa:0<whole_len$}");
        return format!("{sign}{}", grouped(&whole, format));
    }
    let (whole, fraction) = mantissa.split_at(whole_len);
    format!("{sign}{}{point}{fraction}", grouped(whole, format))
}

/// The digits without trailing zeros, and the power of ten of the first one.
fn significant(value: f64, digits: i32) -> (String, i32) {
    let text = format!("{:.*e}", digits.max(1) as usize - 1, value.abs());
    // `{:e}` always writes an exponent.
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let mantissa: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let trimmed = mantissa.trim_end_matches('0');
    if trimmed.is_empty() {
        return ("0".into(), 0);
    }
    (trimmed.into(), exponent.parse().unwrap_or(0))
}

fn fixed(value: f64, decimals: usize, format: NumberFormat) -> String {
    let scaled = clean(value * 10_f64.powi(decimals as i32)).round();
    let text = format!("{:.decimals$}", scaled.abs() / 10_f64.powi(decimals as i32));
    let sign = if scaled < 0.0 { "-" } else { "" };
    match text.split_once('.') {
        Some((whole, fraction)) => format!(
            "{sign}{}{}{fraction}",
            grouped(whole, format),
            format.decimal_separator
        ),
        None => format!("{sign}{}", grouped(&text, format)),
    }
}

fn grouped(digits: &str, format: NumberFormat) -> String {
    match format.group_separator {
        Some(separator) => group(digits, 3, separator),
        None => digits.to_owned(),
    }
}

fn group(digits: &str, size: usize, separator: char) -> String {
    let mut out = String::with_capacity(digits.len() * 2);
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(size) {
            out.push(separator);
        }
        out.push(c);
    }
    out
}

/// `0xFF_FFFF`, `0b1111_0000`, `0o17`; other bases have no prefix.
fn in_radix(value: i128, radix: u32, format: NumberFormat, grouping: bool) -> String {
    if radix == 10 {
        return number(
            Number::Int(value),
            MAX_DIGITS,
            if grouping { format } else { PLAIN },
        );
    }
    let mut rest = value.unsigned_abs();
    let mut digits = Vec::new();
    loop {
        // The remainder is below the radix, which is at most 36.
        let digit = char::from_digit((rest % u128::from(radix)) as u32, radix).unwrap_or('0');
        digits.push(digit.to_ascii_uppercase());
        rest /= u128::from(radix);
        if rest == 0 {
            break;
        }
    }
    let mut digits: String = digits.into_iter().rev().collect();
    let (prefix, size) = match radix {
        2 => ("0b", 4),
        8 => ("0o", 3),
        16 => ("0x", 4),
        _ => ("", 0),
    };
    if grouping && size > 0 {
        digits = group(&digits, size, '_');
    }
    let sign = if value < 0 { "-" } else { "" };
    format!("{sign}{prefix}{digits}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(value: f64) -> String {
        float(value, NUMBER_DIGITS, NumberFormat::default())
    }

    #[test]
    fn floats() {
        for (value, expected) in [
            (0.1 + 0.2, "0.3"),
            (0.0, "0"),
            (-0.0, "0"),
            (1.0 / 3.0, "0.333333333333"),
            (1e13 / 3.0, "3,333,333,333,333.33"),
            (12_345_678_901.23, "12,345,678,901.23"),
            (-1234.5, "-1,234.5"),
            (1e14, "100,000,000,000,000"),
            (1e15, "1e15"),
            (1.5e300, "1.5e300"),
            (0.000_001_5, "0.0000015"),
            (0.000_000_15, "1.5e-7"),
            (999_999.999_999_999_9, "1,000,000"),
            (f64::MIN_POSITIVE, "2.22507385851e-308"),
        ] {
            assert_eq!(show(value), expected);
        }
    }

    #[test]
    fn copies_parse_back() {
        for value in [1.0 / 3.0, 12345.678, 1e-9, 2.5e20, -0.001] {
            let text = float(value, MAX_DIGITS, PLAIN);
            let back: f64 = text.parse().unwrap();
            assert!((back - value).abs() <= value.abs() * 1e-14, "{text}");
        }
    }

    #[test]
    fn radices() {
        let format = NumberFormat::default();
        assert_eq!(in_radix(65535, 2, format, true), "0b1111_1111_1111_1111");
        assert_eq!(in_radix(-255, 16, format, true), "-0xFF");
        assert_eq!(in_radix(0, 8, format, true), "0o0");
        assert_eq!(in_radix(35, 36, format, true), "Z");
        assert_eq!(
            in_radix(i128::MIN, 16, format, false),
            format!("-0x8{}", "0".repeat(31))
        );
    }

    #[test]
    fn amounts_of_money() {
        for (code, amount, expected) in [
            ("USD", 1234.5, "1,234.50"),
            ("USD", 0.005, "0.005"),
            ("USD", 0.0064, "0.0064"),
            ("USD", 0.0122, "0.0122"),
            ("USD", 0.0149, "0.0149"),
            ("USD", 0.25, "0.25"),
            ("USD", 0.1267, "0.127"),
            ("USD", 0.1 + 0.2, "0.30"),
            ("USD", 0.999, "1.00"),
            ("USD", 1.234, "1.23"),
            ("JPY", 1.5, "1.5"),
            ("JPY", 64.2, "64"),
            ("USD", 0.000_032_054_7, "0.0000321"),
            ("USD", 0.0, "0.00"),
            ("JPY", 1619.72, "1,620"),
            ("KWD", 3.1, "3.100"),
            ("BTC", 0.000_200_323, "0.00020032"),
            ("BTC", 0.5, "0.5"),
            ("BTC", 20.0, "20"),
            ("BTC", 0.000_000_445_73, "0.000000446"),
            ("BTC", 0.000_000_001_234, "0.00000000123"),
            ("BTC", 1.234e-14, "1.23e-14"),
            ("USDT", 10.0, "10.00"),
            ("SHIB", 3_119_669.4, "3,119,669"),
            ("SHIB", 100.0, "100"),
        ] {
            let currency = Currency::find(code).unwrap();
            let text = money(amount, currency, NumberFormat::default());
            assert_eq!(text, expected, "{amount} {code}");
        }
        for (code, amount, expected) in [
            ("JPY", 0.5, "0.5"),
            ("JPY", 1234.5, "1,234.5"),
            ("JPY", 1234.0, "1,234"),
            ("USD", 0.015, "0.015"),
            ("USD", 10.3, "10.30"),
            ("USD", 1234.5678, "1,234.5678"),
            ("USD", 0.29, "0.29"),
            ("BTC", 0.5, "0.5"),
        ] {
            let currency = Currency::find(code).unwrap();
            let text = typed(amount, currency, NumberFormat::default());
            assert_eq!(text, expected, "{amount} {code}");
        }
        let rate = |value| rounded(value, 5, NumberFormat::default());
        assert_eq!(rate(44.944_366), "44.944");
        assert_eq!(rate(0.000_020_032_321), "0.000020032");
        assert_eq!(rate(1_234_567.8), "1,234,568");
        assert_eq!(rate(1.0), "1");
    }

    #[test]
    fn separators() {
        let german = NumberFormat {
            group_separator: Some('.'),
            decimal_separator: ',',
        };
        assert_eq!(float(1234.5, NUMBER_DIGITS, german), "1.234,5");
        assert_eq!(fixed(1234.5, 2, german), "1.234,50");
        assert_eq!(fixed(-0.001, 2, german), "0,00");
    }
}
