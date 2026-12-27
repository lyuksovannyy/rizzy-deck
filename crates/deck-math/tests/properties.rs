//! Properties that hold for all inputs, over deterministic pseudo-random ones.

use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deck_math::*;

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len())]
    }
}

fn session() -> Session {
    let now = DateTime::from_seconds(1_798_000_000).unwrap();
    let mut session = Session::new()
        .with_clock(FixedClock::new(now))
        .with_rates(Arc::new(RateTable::new("USD", [("EUR", 0.9)])));
    for line in ["x = 5", "m = 2.5", "d = 3 km", "7"] {
        evaluate(line, &mut session).unwrap();
    }
    session
}

/// Evaluates in every way there is and checks what must hold for any input.
fn exercise(session: &Session, input: &str) -> bool {
    let started = Instant::now();
    let _ = session.is_math_like(input);
    let result = session.preview(input);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "slow: {input:?}"
    );
    match result {
        Ok(evaluation) => {
            assert!(!evaluation.formatted.is_empty());
            assert!(!evaluation.copy_text.is_empty());
            if let Some(number) = evaluation.value.as_f64() {
                assert!(number.is_finite(), "{input:?}");
            }
            for text in [&evaluation.formatted, &evaluation.copy_text] {
                assert!(!text.contains("NaN") && !text.contains("inf "), "{input:?}");
            }
            true
        }
        Err(error) => {
            assert!(error.span.start <= error.span.end, "{input:?}");
            // Panics unless the span is on character boundaries.
            let _ = &input[error.span.start..error.span.end];
            assert!(!error.message.is_empty());
            false
        }
    }
}

#[test]
fn random_bytes_never_panic() {
    let session = session();
    let mut random = Random(1);
    for _ in 0..30_000 {
        let len = random.below(40);
        let bytes: Vec<u8> = (0..len).map(|_| random.next() as u8).collect();
        exercise(&session, &String::from_utf8_lossy(&bytes));
        let ascii: String = bytes.iter().map(|b| (b % 95 + 32) as char).collect();
        exercise(&session, &ascii);
    }
}

#[test]
fn random_tokens_never_panic() {
    const TOKENS: &[&str] = &[
        "0",
        "1",
        "2",
        "-1",
        "7",
        "255",
        "1.5",
        "1e308",
        "1e-308",
        "1,234",
        "3,14",
        "0xff",
        "0b1",
        "170141183460469231731687303715884105727",
        "99999999999999999999",
        "+",
        "-",
        "*",
        "/",
        "^",
        "%",
        "!",
        "~",
        "(",
        ")",
        "(",
        ")",
        ",",
        ";",
        "=",
        "->",
        "<<",
        ">>",
        "&",
        "|",
        "'",
        "\"",
        "²",
        "⁻³",
        "°",
        "$",
        "€",
        "in",
        "to",
        "as",
        "of",
        "off",
        "per",
        "and",
        "or",
        "xor",
        "not",
        "mod",
        "is",
        "what",
        "until",
        "since",
        "between",
        "from",
        "ago",
        "before",
        "a",
        "percent",
        "hex",
        "bin",
        "base",
        "pi",
        "e",
        "x",
        "m",
        "d",
        "ans",
        "km",
        "ft",
        "in",
        "lb",
        "h",
        "min",
        "s",
        "day",
        "month",
        "year",
        "century",
        "c",
        "f",
        "K",
        "GB",
        "Mbps",
        "km/h",
        "L",
        "W",
        "w",
        "sqft",
        "1/2",
        "feb 29",
        "J",
        "Hz",
        "deg",
        "sq",
        "usd",
        "eur",
        "chf",
        "sqrt",
        "cbrt",
        "abs",
        "round",
        "floor",
        "log",
        "sin",
        "tan",
        "atan2",
        "max",
        "median",
        "gcd",
        "lcm",
        "ncr",
        "npr",
        "exp",
        "2026-12-24",
        "17:30",
        "1.1.0001",
        "9999-12-31",
        "now",
        "today",
        "dec",
        "time",
        "sign",
    ];
    let session = session();
    let mut random = Random(2);
    let mut evaluated = 0;
    for _ in 0..150_000 {
        let mut input = String::new();
        for _ in 0..=random.below(9) {
            input.push_str(random.pick(TOKENS));
            if random.below(3) > 0 {
                input.push(' ');
            }
        }
        evaluated += usize::from(exercise(&session, &input));
    }
    // The generator is only useful if it gets past the parser often enough.
    assert!(evaluated > 5_000, "{evaluated}");
}

#[test]
fn mutated_inputs_never_panic() {
    const SEEDS: &[&str] = &[
        "5 ft 3 in to cm",
        "days between 2026-01-01 and dec 25, 2027",
        "max(1,5; 2,5) * sqrt(16 m^2)",
        "0xFF_FF xor 0b1010 << 3",
        "$1.234,56 + 20% in eur",
        "80 is what % of 200",
        "now + 1 h 30 min 5 s",
        "175 cm to ft and in",
        "1° 30' 10\" in rad",
        "5 ft 3 1/2 in to cm",
        "2w 3d + 1/2 day in w",
        "months since feb 29 at 9:00",
        "10,3 canadian dollars",
        "US$1 000.50",
        "0,5 \u{20bf}",
    ];
    let session = session();
    let mut random = Random(3);
    for _ in 0..40_000 {
        let mut chars: Vec<char> = random.pick(SEEDS).chars().collect();
        for _ in 0..=random.below(3) {
            let at = random.below(chars.len());
            match random.below(4) {
                0 => {
                    chars.remove(at);
                }
                1 => chars.insert(at, (random.below(95) as u8 + 32) as char),
                2 => {
                    let other = random.below(chars.len());
                    chars.swap(at, other);
                }
                _ => chars.truncate(at + 1),
            }
            if chars.is_empty() {
                break;
            }
        }
        let input = chars.into_iter().collect::<String>();
        exercise(&session, &input);
        if let Some(money) = MoneyInput::parse(&input, &[], NumberFormat::default()) {
            assert!(
                money.amount >= 0.0 && !money.currencies.is_empty(),
                "{input}"
            );
        }
    }
}

/// A random expression over small integers together with its value.
fn expression(random: &mut Random, depth: usize) -> (String, f64) {
    if depth == 0 || random.below(4) == 0 {
        let n = random.below(20);
        return (n.to_string(), n as f64);
    }
    let (a, x) = expression(random, depth - 1);
    let (b, y) = expression(random, depth - 1);
    match random.below(5) {
        0 => (format!("({a} + {b})"), x + y),
        1 => (format!("({a} - {b})"), x - y),
        2 => (format!("({a})*({b})"), x * y),
        3 => (format!("({a})({b})"), x * y),
        _ => (format!("-({a})"), -x),
    }
}

#[test]
fn integer_expressions_match_a_reference() {
    let session = session();
    let mut random = Random(4);
    for _ in 0..5_000 {
        let (text, expected) = expression(&mut random, 4);
        let got = session.preview(&text).unwrap().value.as_f64().unwrap();
        assert_eq!(got, expected, "{text}");
    }
}

#[test]
fn precedence_matches_a_reference() {
    let session = session();
    let mut random = Random(5);
    for _ in 0..5_000 {
        // Terms of factors, evaluated by the textbook: products first, then left to right.
        let mut text = String::new();
        let mut total = 0_i64;
        for index in 0..=random.below(4) {
            let minus = index > 0 && random.below(2) == 0;
            if index > 0 {
                text.push_str(if minus { " - " } else { " + " });
            }
            let mut product = 1_i64;
            for factor in 0..=random.below(3) {
                let (base, power) = (random.below(9) as i64 + 1, random.below(4) as u32);
                let sign = if factor > 0 { " * " } else { "" };
                write!(text, "{sign}{base}^{power}").unwrap();
                product *= base.pow(power);
            }
            total += if minus { -product } else { product };
        }
        let Value::Number(got) = session.preview(&text).unwrap().value else {
            panic!("{text}");
        };
        assert_eq!(got.as_int(), Some(total.into()), "{text}");
    }
}

#[test]
fn conversions_round_trip() {
    const FAMILIES: &[&[&str]] = &[
        &["mm", "m", "km", "in", "ft", "yd", "mi", "nmi", "ly"],
        &["mg", "kg", "t", "oz", "lb", "st"],
        &["ms", "s", "min", "h", "days", "weeks", "months", "years"],
        &["°C", "°F", "K"],
        &["B", "kB", "MiB", "GB", "TiB", "bit", "Mbit"],
        &["bps", "Mbps", "MB/s", "GiB/h"],
        &["m/s", "km/h", "mph", "kn", "ft/min"],
        &["m²", "ha", "acre", "sq ft", "cm2"],
        &["mL", "L", "m³", "gal", "cup", "fl oz", "cubic inches"],
        &["rad", "deg", "turn", "arcmin"],
        &["Pa", "bar", "psi", "atm", "N/m^2"],
        &["J", "kWh", "kcal", "eV", "BTU", "W*h"],
        &["W", "hp", "kW", "J/s"],
        &["Hz", "GHz", "rpm"],
    ];
    let session = session();
    let mut random = Random(6);
    for family in FAMILIES {
        for from in *family {
            for to in *family {
                let value = random.below(100_000) as f64 / 100.0 + 1.0;
                let there = session
                    .preview(&format!("{value} {from} in {to}"))
                    .unwrap_or_else(|e| panic!("{value} {from} in {to}: {e}"));
                let Value::Quantity(quantity) = &there.value else {
                    panic!("{from} in {to}");
                };
                let back = session
                    .preview(&format!("({:e} {to}) in {from}", quantity.value))
                    .unwrap()
                    .value
                    .as_f64()
                    .unwrap();
                let error = (back - value).abs() / value;
                assert!(error < 1e-9, "{value} {from} in {to}: {back}");
            }
        }
    }
}

#[test]
fn formatted_numbers_read_back() {
    let session = session();
    let mut random = Random(7);
    for _ in 0..20_000 {
        let mantissa = random.next() as i64 as f64 / 1e18;
        let value = mantissa * 10_f64.powi(random.below(60) as i32 - 30);
        let shown = session.preview(&format!("{value:e} * 1")).unwrap();
        for (text, tolerance) in [(&shown.formatted, 1e-11), (&shown.copy_text, 1e-14)] {
            // `-0.123` and `-(0.123)` are the same; a leading group like `1,234` is unambiguous here only
            // together with a decimal point, so the separators are removed as another program would.
            let read = session.preview(&text.replace(',', "")).unwrap();
            let back = read.value.as_f64().unwrap();
            assert!(
                (back - value).abs() <= value.abs() * tolerance,
                "{value:e} -> {text} -> {back:e}"
            );
        }
    }
}
