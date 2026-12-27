//! Inputs with known results, as a user would type them.

use std::sync::Arc;

use deck_math::*;

/// 2026-12-24 (a Thursday) 17:05:33, UTC.
fn session() -> Session {
    let date = Date::new(2026, 12, 24).unwrap();
    let now = DateTime::new(date, 17, 5, 33).unwrap();
    let rates = RateTable::new(
        "EUR",
        [
            ("USD", 1.25),
            ("GBP", 0.8),
            ("JPY", 160.0),
            ("BTC", 0.000_025),
            ("USDT", 1.248),
        ],
    );
    Session::new()
        .with_clock(FixedClock::new(now))
        .with_rates(Arc::new(rates))
}

#[track_caller]
fn check_in(session: &Session, cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (input, expected) in cases {
        let got = match session.preview(input) {
            Ok(evaluation) => evaluation.formatted,
            Err(error) => format!("error: {error} {:?}", error.span),
        };
        if got != *expected {
            failures.push(format!("{input:?}: expected {expected:?}, got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    check_in(&session(), cases);
}

#[track_caller]
fn fails(cases: &[(&str, MathErrorKind, &str)]) {
    let session = session();
    let mut failures = Vec::new();
    for (input, kind, underlined) in cases {
        match session.preview(input) {
            Ok(evaluation) => failures.push(format!("{input:?} gave {}", evaluation.formatted)),
            Err(error) => {
                let text = &input[error.span.start..error.span.end];
                if error.kind != *kind || text != *underlined {
                    failures.push(format!("{input:?}: {error:?} at {text:?}"));
                }
                assert!(!error.message.is_empty());
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn arithmetic() {
    check(&[
        ("2+2", "4"),
        ("2 + 3 * 4", "14"),
        ("(2 + 3) * 4", "20"),
        ("10 - 3 - 2", "5"),
        ("2^3^2", "512"),
        ("2**10", "1,024"),
        ("-2^2", "-4"),
        ("(-2)^2", "4"),
        ("2^-2", "0.25"),
        ("2^-2^2", "0.0625"),
        ("--5", "5"),
        ("2 - -3", "5"),
        ("7 / 2", "3.5"),
        ("6 / 3", "2"),
        ("17 % 5", "2"),
        ("17 mod 5", "2"),
        ("-7 mod 3", "2"),
        ("5.5 % 2", "1.5"),
        ("0^0", "1"),
        ("(-8)^3", "-512"),
        ("4^0.5", "2"),
        ("5!", "120"),
        ("3!!", "720"),
        ("-3!", "-6"),
        ("2^3!", "64"),
        ("5²", "25"),
        ("2³ + 1", "9"),
        ("1/3", "0.333333333333"),
        ("2/3*3", "2"),
        ("= 2 + 2", "4"),
        ("2 + 2 =", "4"),
        ("what is 2 + 2", "4"),
        ("3 x 4", "12"),
        ("1920x1080", "2,073,600"),
        ("6 × 7 ÷ 2 − 1", "20"),
        ("2*(3+4", "14"),
        ("10^3 * 2", "2,000"),
    ]);
}

#[test]
fn floating_point_noise_is_hidden() {
    check(&[
        ("0.1 + 0.2", "0.3"),
        ("0.1 + 0.2 - 0.3", "0"),
        ("1 - 0.9", "0.1"),
        ("1 - 0.9 - 0.1", "0"),
        ("1.1 * 1.1", "1.21"),
        ("4.35 * 100", "435"),
        ("0.3 % 0.1", "0"),
        ("19.99 * 3", "59.97"),
        ("1234567890.12 + 0.01", "1,234,567,890.13"),
        ("1000.3 % 0.1", "0"),
        ("100000.3 % 0.1", "0"),
        ("4.35 * 100 in hex", "0x1B3"),
        ("sqrt(2)^2 in hex", "0x2"),
        ("(0.1 * 30)!", "6"),
        ("4.35 * 100 and 255", "179"),
        ("gcd(4.35 * 100, 10)", "5"),
        ("(3 m)^(sqrt(2)^2)", "9 m²"),
    ]);
}

/// The copied text has more digits than the shown one, and so shows more noise.
#[test]
fn copied_conversions_have_no_noise() {
    let session = session();
    let copy = |input: &str| session.preview(input).unwrap().copy_text;
    for (input, expected) in [
        ("1 day 2 h 3 min in s", "93780 s"),
        ("1 day + 2 h + 3 min in s", "93780 s"),
        ("1 yd 2 ft in in", "60 in"),
        ("5 ft 3 in to cm", "160.02 cm"),
        ("100 min in days in s", "6000 s"),
        ("2 lb 3 oz in oz", "35 oz"),
        ("1 week 1 day 1 h 1 min 1 s in s", "694861 s"),
        ("0.1 h + 0.2 h", "0.3 h"),
    ] {
        assert_eq!(copy(input), expected, "{input}");
    }
    for total in (1..700_000).step_by(997) {
        let (days, hours) = (total / 86_400, total / 3_600 % 24);
        let (minutes, seconds) = (total / 60 % 60, total % 60);
        let input = format!("{days} days {hours} h {minutes} min {seconds} s in s");
        assert_eq!(copy(&input), format!("{total} s"), "{input}");
    }
    for inches in 1..500 {
        let input = format!("{} ft {} in to in", inches / 12, inches % 12);
        assert_eq!(copy(&input), format!("{inches} in"), "{input}");
    }
}

#[test]
fn fractions_before_units() {
    check(&[
        ("1/2 inch to mm", "12.7 mm"),
        ("1/2\" in mm", "12.7 mm"),
        ("3/4 cup in ml", "177.441177375 mL"),
        ("1/2 h in min", "30 min"),
        ("1/2 mile in km", "0.804672 km"),
        ("5 1/2 in to cm", "13.97 cm"),
        ("5 ft 3 1/2 in to in", "63.5 in"),
        ("5 ft 1/2 in to in", "60.5 in"),
        ("-1/2 inch to mm", "-12.7 mm"),
        ("3 * 1/2 inch", "1.5 in"),
        ("1/2 km + 1/4 km", "0.75 km"),
        ("1/2 m^2 in cm2", "5,000 cm²"),
        ("1/2 km/h in m/h", "500 m/h"),
        ("100 km / 1/2 h", "200 km/h"),
        ("now + 1/2 h", "2026-12-24 17:35 (Thursday)"),
        ("100/4 s", "25 s"),
        // Divisions
        ("100 / 4 s", "25 Hz"),
        ("100 km/2 h", "50 km/h"),
        ("100 km / 2 h", "50 km/h"),
        ("6/1/2 s", "3 Hz"),
        (
            "1/2 in hex",
            "error: only whole numbers can be written in another base Span { start: 0, end: 10 }",
        ),
        ("6/2(1+2)", "9"),
        ("2^1/2", "1"),
        ("2^1/2 s", "1 Hz"),
    ]);
    fails(&[
        ("1/0 inch", MathErrorKind::DivisionByZero, "0 inch"),
        ("5 1/2", MathErrorKind::Syntax, "1"),
    ]);
    assert!(is_math_like("1/2 inch to mm"));
}

#[test]
fn a_lone_w_is_a_watt_unless_it_has_to_be_a_week() {
    check(&[
        ("100 w in kw", "0.1 kW"),
        ("60 w * 3 h", "180 Wh"),
        ("60 w * 3 h in kwh", "0.18 kWh"),
        ("2w 3d in days", "17 days"),
        ("2w3d in days", "17 days"),
        ("2w and 1 day in days", "15 days"),
        ("1 month 2w in days", "44.436875 days"),
        ("2w in days", "14 days"),
        ("w until 2027-01-07", "2 weeks"),
        ("w in kw", "0.001 kW"),
        ("60 w * 30 min", "30 Wh"),
        ("60 w * 30 s", "1,800 J"),
        ("2w + 3 days", "2 weeks 3 days"),
        ("3 days + 2w", "17 days"),
        ("today + 2w", "2027-01-07 (Thursday)"),
        ("2w ago", "2026-12-10 (Thursday)"),
        ("2w from today", "2027-01-07 (Thursday)"),
        ("2 weeks in days", "14 days"),
    ]);
    fails(&[
        ("2 W in days", MathErrorKind::UnitMismatch, "2 W in days"),
        ("today + 2 W", MathErrorKind::UnitMismatch, "today + 2 W"),
    ]);
}

#[test]
fn implicit_multiplication() {
    check(&[
        ("2pi", "6.28318530718"),
        ("3(4+1)", "15"),
        ("(1+2)(3+4)", "21"),
        ("2 sqrt(9)", "6"),
        ("2sqrt(9)", "6"),
        ("2 pi e", "17.0794684453"),
        ("6/2(1+2)", "9"),
        (
            "2 3!",
            "error: expected an operator here Span { start: 2, end: 3 }",
        ),
    ]);
}

#[test]
fn integers_are_exact_until_they_overflow() {
    check(&[
        ("2^64", "18,446,744,073,709,551,616"),
        ("2^64 - 1", "18,446,744,073,709,551,615"),
        (
            "2^126 + 1",
            "85,070,591,730,234,615,865,843,651,857,942,052,865",
        ),
        ("2^127", "1.7014118346e38"),
        ("123456789 * 987654321", "121,932,631,112,635,269"),
        ("20!", "2,432,902,008,176,640,000"),
        ("33!", "8,683,317,618,811,886,495,518,194,401,280,000,000"),
        ("170!", "7.25741561531e306"),
        ("10^30 / 10^28", "100"),
        ("1e30 + 1", "1,000,000,000,000,000,000,000,000,000,001"),
        ("sqrt(10^30)", "1,000,000,000,000,000"),
        ("1 << 100", "1,267,650,600,228,229,401,496,703,205,376"),
        ("1 << 200", "1.60693804426e60"),
    ]);
}

#[test]
fn number_notations() {
    check(&[
        ("1,234 + 1", "1,235"),
        ("1,234,567.5 + 1", "1,234,568.5"),
        ("1.234.567,5 + 1", "1,234,568.5"),
        ("3,14 * 2", "6.28"),
        ("1 000 000 / 2", "500,000"),
        ("1.5e3 + 1", "1,501"),
        ("2e-3 * 2", "0.004"),
        ("max(1,234)", "234"),
        ("max(1, 234)", "234"),
        ("max((1,234), 5)", "1,234"),
        ("max(1,5; 2,5)", "2.5"),
        ("1e-9 * 2", "2e-9"),
        ("1.5e20 * 1.5", "2.25e20"),
        ("1.5e20 * 1.1 / 7", "2.35714285714e19"),
    ]);
}

#[test]
fn functions() {
    check(&[
        ("sqrt(2)", "1.41421356237"),
        ("sqrt 9 + 1", "4"),
        ("√16", "4"),
        ("cbrt(27)", "3"),
        ("abs(-5)", "5"),
        ("abs -5", "5"),
        ("round(2.5)", "3"),
        ("round(3.14159, 2)", "3.14"),
        ("round(1234, -2)", "1,200"),
        ("floor(-2.5)", "-3"),
        ("ceil(2.1)", "3"),
        ("trunc(-2.9)", "-2"),
        ("sign(-3)", "-1"),
        ("exp(1)", "2.71828182846"),
        ("ln(e)", "1"),
        ("log(1000)", "3"),
        ("log(8, 2)", "3"),
        ("log2(1024)", "10"),
        ("sin(pi)", "0"),
        ("sin(pi/6)", "0.5"),
        ("cos(pi/2)", "0"),
        ("tan(pi/4)", "1"),
        ("sin(30 deg)", "0.5"),
        ("sin 90°", "1"),
        ("cos(1 turn)", "1"),
        ("sin 2pi", "0"),
        ("asin(1)", "1.57079632679"),
        ("asin(1) in deg", "90°"),
        ("atan2(1, 1) to deg", "45°"),
        ("sinh(1)", "1.17520119364"),
        ("asinh(sinh(1))", "1"),
        ("acosh(cosh(2))", "2"),
        ("atanh(tanh(0.5))", "0.5"),
        ("min(3, 1, 2)", "1"),
        ("max(3, 1, 2)", "3"),
        ("sum(1, 2, 3, 4)", "10"),
        ("avg(1, 2, 3, 4)", "2.5"),
        ("median(5, 1, 3)", "3"),
        ("median(1, 2, 3, 10)", "2.5"),
        ("gcd(12, 18, 24)", "6"),
        ("lcm(4, 6, 10)", "60"),
        ("lcm(10^30, 10^30+1)", "1e60"),
        ("floor(123456789012345.7)", "123,456,789,012,345"),
        ("floor(99999999999999.96)", "99,999,999,999,999"),
        ("ceil(100000000000000.1)", "100,000,000,000,001"),
        ("round(1e200, -100)", "1e200"),
        ("cos(1001 pi / 2)", "0"),
        ("ncr(52, 5)", "2,598,960"),
        (
            "ncr(128, 64)",
            "23,951,146,041,928,082,866,135,587,776,380,551,750",
        ),
        ("npr(5, 2)", "20"),
        ("phi^2 - phi", "1"),
        ("tau / pi", "2"),
        ("SQRT(PI^2) - pi", "0"),
    ]);
    let degrees = session().with_angle_mode(AngleMode::Degrees);
    check_in(
        &degrees,
        &[
            ("sin(30)", "0.5"),
            ("cos(60)", "0.5"),
            ("tan(45)", "1"),
            ("asin(0.5)", "30"),
            ("sin(pi rad / 2)", "1"),
            ("asin(1) in rad", "1.57079633 rad"),
        ],
    );
}

#[test]
fn percentages() {
    check(&[
        ("200 + 10%", "220"),
        ("200 - 10%", "180"),
        ("200 * 10%", "20"),
        ("200 / 10%", "2,000"),
        ("100 + 10% + 10%", "121"),
        ("10% + 5%", "15%"),
        ("15% of 80", "12"),
        ("15 percent of 80", "12"),
        ("15% of 80 + 5", "17"),
        ("20% off 50", "40"),
        ("12.5% off $80", "70.00 USD"),
        ("50 as % of 200", "25%"),
        ("50 as a % of 200", "25%"),
        ("50 as percent of 200", "25%"),
        ("80 is what % of 200", "40%"),
        ("what % of 200 is 80", "40%"),
        ("what percent is 80 of 200", "40%"),
        ("80 is 40% of what", "200"),
        ("500 m as % of 2 km", "25%"),
        ("0.25 in %", "25%"),
        ("1/8 to percent", "12.5%"),
        ("19.99 - 25%", "14.9925"),
        ("10 km + 10%", "11 km"),
        ("5% * 10%", "0.005"),
        ("50% / 2", "25%"),
        ("max(5%, 10%)", "10%"),
    ]);
}

#[test]
fn bases_and_bits() {
    check(&[
        ("0xff", "255"),
        ("0b1010 + 0o17", "25"),
        ("255 in hex", "0xFF"),
        ("255 to bin", "0b1111_1111"),
        ("64 to oct", "0o100"),
        ("0xDEADBEEF in hex", "0xDEAD_BEEF"),
        ("0xff in dec", "255"),
        ("-255 in hex", "-0xFF"),
        ("35 in base 36", "Z"),
        ("5 + 5 in bin", "0b1010"),
        ("12 and 10", "8"),
        ("12 or 10", "14"),
        ("12 xor 10", "6"),
        ("12 & 10 | 1", "9"),
        ("not 5", "-6"),
        ("~0", "-1"),
        ("1 << 4 + 1", "32"),
        ("256 >> 4", "16"),
        ("-1 >> 500", "-1"),
        ("1e3 in hex", "0x3E8"),
        ("sqrt(256) in hex", "0x10"),
    ]);
    let hex = session().preview("0xDEADBEEF in hex").unwrap();
    assert_eq!(hex.copy_text, "0xDEADBEEF");
    assert_eq!(hex.kind, Kind::Radix(16));
}

#[test]
fn unit_conversions() {
    check(&[
        ("10 km in mi", "6.21371192 mi"),
        ("5 ft 3 in to cm", "160.02 cm"),
        ("5'3\" to cm", "160.02 cm"),
        ("5ft3in to cm", "160.02 cm"),
        ("175 cm to ft in", "5 ft 8.897638 in"),
        ("175 cm in ft and in", "5 ft 8.897638 in"),
        ("5 in in cm", "12.7 cm"),
        ("10 km in in", "393,700.787 in"),
        ("12 in", "12 in"),
        ("72 f to c", "22.2222222 °C"),
        ("33.8 F in C", "1 °C"),
        ("32 °F to °C", "0 °C"),
        ("-40 c to f", "-40 °F"),
        ("100 celsius in fahrenheit", "212 °F"),
        ("0 K in C", "-273.15 °C"),
        ("1.5 h in min", "90 min"),
        ("90 min in h", "1 h 30 min"),
        ("3661 s in h", "1 h 1 min 1 s"),
        ("119.9999999 s in min", "2 min"),
        ("30 min in h", "0.5 h"),
        ("36 h in days", "1 day 12 h"),
        ("1h30m in min", "90 min"),
        ("5m 30s in s", "330 s"),
        ("1 GiB in MB", "1,073.741824 MB"),
        ("1 GB in MiB", "953.674316 MiB"),
        ("100 Mbps in MB/s", "12.5 MB/s"),
        ("100 Mbit/s to MB/s", "12.5 MB/s"),
        ("100 km/h in m/s", "27.7777778 m/s"),
        ("60 mph to km/h", "96.56064 km/h"),
        ("1 acre in m2", "4,046.8564224 m²"),
        ("1 m^2 in sq ft", "10.7639104 ft²"),
        ("1 cubic meter in liters", "1,000 L"),
        ("1 gal in l", "3.785411784 L"),
        ("180 deg in rad", "3.14159265 rad"),
        ("1° 30' in deg", "1.5°"),
        ("1 atm in psi", "14.6959488 psi"),
        ("1 bar in kPa", "100 kPa"),
        ("1 kWh in MJ", "3.6 MJ"),
        ("500 kcal in kJ", "2,092 kJ"),
        ("1 hp in W", "745.699872 W"),
        ("3 GHz in MHz", "3,000 MHz"),
        ("6000 rpm in Hz", "100 Hz"),
        ("1 nautical mile in m", "1,852 m"),
        ("150 lbs in kg", "68.0388555 kg"),
        ("2 lb 3 oz in g", "992.233309375 g"),
        ("150 lb in st lb", "10 st 10 lb"),
        ("km in mi", "0.621371192 mi"),
        ("1 year in days", "365.2425 days"),
        ("10^3 m to km", "1 km"),
        ("10 km -> mi", "6.21371192 mi"),
        ("5 sqft in m2", "0.4645152 m²"),
        ("100 m^2 in sqm", "100 m²"),
        ("1 sqkm in SqM", "1,000,000 m²"),
        ("1 cuft in l", "28.316846592 L"),
        ("2 cups in ml", "473.176473 mL"),
    ]);
}

#[test]
fn unit_arithmetic() {
    check(&[
        ("1 km + 500 m", "1.5 km"),
        ("500 m + 1 km", "1,500 m"),
        ("2 * 3 km", "6 km"),
        ("(2 + 3) km", "5 km"),
        ("10 km / 4", "2.5 km"),
        ("10 km / 5 m", "2,000"),
        ("100 km / 2 h", "50 km/h"),
        ("60 km/h * 30 min", "30 km"),
        ("60 km / 1.5 h in mph", "24.8548477 mph"),
        ("3 m * 4 m", "12 m²"),
        ("(3 m)^2", "9 m²"),
        ("sqrt(9 m^2)", "3 m"),
        ("1 GB / 100 Mbps", "1 min 20 s"),
        ("100 W * 10 h", "1 kWh"),
        ("10 N * 2 m", "20 J"),
        ("10 L / 2 m^2", "0.005 m"),
        ("100 / 4 s", "25 Hz"),
        ("1 h 30 min + 45 min", "2 h 15 min"),
        ("1 h and 30 min", "1 h 30 min"),
        ("20 c + 5 c", "25 °C"),
        ("-5 ft 3 in", "-5.25 ft"),
        ("max(1 km, 1 mi)", "1.609344 km"),
        ("round(1.26 km, 1)", "1.3 km"),
        ("abs(-3 m)", "3 m"),
        ("7 h mod 3 h", "1 h"),
        ("$20/h * 3 h", "60.00 USD"),
    ]);
}

#[test]
fn money() {
    check(&[
        ("100 usd in eur", "80.00 EUR"),
        ("$100 to gbp", "64.00 GBP"),
        ("€50 in usd", "62.50 USD"),
        ("50€ in $", "62.50 USD"),
        ("20 euros to dollars", "25.00 USD"),
        ("1 eur in jpy", "160 JPY"),
        ("$5 + €4", "10.00 USD"),
        ("$1,234.50 * 2", "2,469.00 USD"),
        ("$100 + 20%", "120.00 USD"),
        (
            "1 jpy in gbp * 1",
            "error: expected an operator here Span { start: 13, end: 14 }",
        ),
        ("0.001 jpy in gbp", "0.000005 GBP"),
        ("1 btc in usd", "50,000.00 USD"),
        ("10 usd in btc", "0.0002 BTC"),
        ("3 usd in bitcoins", "0.00006 BTC"),
        ("5 usdt in dollars", "5.01 USD"),
    ]);
    let evaluation = session().preview("$1,234.5 * 2").unwrap();
    assert_eq!(evaluation.copy_text, "2469.00 USD");
    assert_eq!(evaluation.kind, Kind::Quantity(Category::Currency));
    let offline = Session::new().preview("100 usd in eur").unwrap_err();
    assert_eq!(offline.kind, MathErrorKind::NoRate);
    assert_eq!(
        session().preview("1 usd in chf").unwrap_err().kind,
        MathErrorKind::NoRate
    );
}

#[test]
fn dates() {
    check(&[
        ("days until 2027-01-01", "8 days"),
        ("how many days until 2027-01-01", "8 days"),
        ("days until jan 1", "8 days"),
        ("days until dec 24", "0 days"),
        ("days until tomorrow", "1 day"),
        ("days since 2026-01-01", "357 days"),
        ("days since dec 25", "364 days"),
        ("weeks until 2027-01-07", "2 weeks"),
        ("days between 2026-01-01 and 2027-01-01", "365 days"),
        ("days from 2024-01-01 to 2025-01-01", "366 days"),
        ("time until 17:30", "24 min 27 s"),
        ("hours until 2026-12-25", "6 h 54 min 27 s"),
        ("time until 2026-12-24 18:05:33 in min", "60 min"),
        ("2026-12-24 + 90 days", "2027-03-24 (Wednesday)"),
        ("24.12.2026 + 1 week", "2026-12-31 (Thursday)"),
        ("2024-01-31 + 1 month", "2024-02-29 (Thursday)"),
        ("2024-02-29 + 1 year", "2025-02-28 (Friday)"),
        ("2024-01-31 + 1 month 3 days", "2024-03-03 (Sunday)"),
        ("2027-01-01 - 2026-12-24", "8 days"),
        ("2026-12-24 - 2 weeks", "2026-12-10 (Thursday)"),
        ("today + 36 h", "2026-12-25 12:00 (Friday)"),
        ("now + 3 h", "2026-12-24 20:05 (Thursday)"),
        ("now + 1 day", "2026-12-25 17:05 (Friday)"),
        ("now - now", "0 s"),
        ("3 days ago", "2026-12-21 (Monday)"),
        ("2 h ago", "2026-12-24 15:05 (Thursday)"),
        ("3 weeks from today", "2027-01-14 (Thursday)"),
        ("2 days before 2027-01-01", "2026-12-30 (Wednesday)"),
        ("25 december 2027 + 1 day", "2027-12-26 (Sunday)"),
        ("dec 25, 2027 - 1 day", "2027-12-24 (Friday)"),
        ("17:30 + 45 min", "2026-12-24 18:15 (Thursday)"),
        ("2026-12-24T17:30 + 45 min", "2026-12-24 18:15 (Thursday)"),
        ("tomorrow at 9:00 + 30 min", "2026-12-25 09:30 (Friday)"),
        ("days until feb 29", "432 days"),
        ("days since feb 29", "1,029 days"),
        (
            "feb 29 + 1 day",
            "error: there is no such date Span { start: 0, end: 6 }",
        ),
        ("hours until dec 24 at 18:05:33", "1 h"),
        ("hours until dec 24 at 16:05:33", "8,759 h"),
        ("hours since dec 24 at 18:05:33", "8,759 h"),
        ("months until 2027-12-24", "12 months"),
        ("months until 2026-11-24", "-1 month"),
        ("years since 2000-12-24", "26 years"),
        ("months between 2026-01-01 and 2026-12-01", "11 months"),
        ("months between 2026-01-31 and 2026-02-28", "1 month"),
        ("months between 2026-01-01 and 2026-02-15", "1.5 months"),
        (
            "months between 9999-12-01 and 9999-12-31",
            "0.967741935 months",
        ),
        ("time from 2026-01-01 to 2026-12-01 in months", "11 months"),
        (
            "months between 2026-01-01 and 2026-12-01 in days",
            "334 days",
        ),
        ("now + 30 s", "2026-12-24 17:06:03 (Thursday)"),
        ("now + 1 h 30 s", "2026-12-24 18:06:03 (Thursday)"),
        ("now + 120 s", "2026-12-24 17:07 (Thursday)"),
        ("now", "2026-12-24 17:05 (Thursday)"),
        ("30 s ago", "2026-12-24 17:05:03 (Thursday)"),
    ]);
    let evaluation = session().preview("now + 3 h").unwrap();
    assert_eq!(evaluation.copy_text, "2026-12-24 20:05:33");
    assert_eq!(evaluation.kind, Kind::DateTime);
}

#[test]
fn hours_from_now_cross_a_clock_change() {
    /// One hour behind UTC, two hours from Unix time 7200 on.
    struct SpringForward;
    impl Clock for SpringForward {
        fn unix_time(&self) -> i64 {
            3600
        }
        fn local(&self, unix_time: i64) -> Option<DateTime> {
            DateTime::from_seconds(unix_time + if unix_time < 7200 { 0 } else { 3600 })
        }
    }
    let session = Session::new().with_clock(SpringForward);
    check_in(
        &session,
        &[
            ("now + 2 h", "1970-01-01 04:00 (Thursday)"),
            ("now + 1 day", "1970-01-02 01:00 (Friday)"),
            ("(now + 1 day) - now", "23 h"),
            ("(now + 2 h) - now in min", "120 min"),
            ("hours until 1970-01-01 04:00", "2 h"),
            ("time until 1970-01-01 04:00", "2 h"),
            ("hours until 1970-01-02", "22 h"),
            ("hours between now and 1970-01-02 01:00", "23 h"),
            ("hours between 1970-01-02 01:00 and now", "-23 h"),
            // Days are those of the calendar.
            ("days until 1970-01-02", "1 day"),
            ("days between now and 1970-01-02 01:00", "1 day"),
            // The clock never shows 02:30 that day.
            ("hours until 1970-01-01 02:30", "1 h 30 min"),
        ],
    );
}

#[test]
fn memory() {
    let mut session = session();
    let mut run = |input: &str| evaluate(input, &mut session).map(|e| e.formatted);
    assert_eq!(run("ans").unwrap_err().kind, MathErrorKind::NoAnswer);
    assert_eq!(run("x = 5").unwrap(), "5");
    assert_eq!(run("2x + 1").unwrap(), "11");
    assert_eq!(run("ans * 2").unwrap(), "22");
    assert_eq!(run("ans + 1").unwrap(), "23");
    assert_eq!(
        run("1 / 0").unwrap_err().kind,
        MathErrorKind::DivisionByZero
    );
    assert_eq!(run("ans").unwrap(), "23");
    assert_eq!(run("x = x^2").unwrap(), "25");
    assert_eq!(run("x").unwrap(), "25");
    assert_eq!(run("trip = 120 km").unwrap(), "120 km");
    assert_eq!(run("trip / 2 h").unwrap(), "60 km/h");
    assert_eq!(run("tax = 20%").unwrap(), "20%");
    assert_eq!(run("50 + tax").unwrap(), "60");
    // `m` hides the metre only where that makes sense.
    assert_eq!(run("m = 3").unwrap(), "3");
    assert_eq!(run("2m").unwrap(), "6");
    assert_eq!(run("10 m in cm").unwrap(), "1,000 cm");
    assert_eq!(run("pi = 3").unwrap_err().kind, MathErrorKind::Syntax);
    assert_eq!(run("sin = 3").unwrap_err().kind, MathErrorKind::Syntax);
    assert_eq!(session.variables().count(), 4);
    session.remove_variable("x");
    assert!(session.preview("x + 1").is_err());
}

#[test]
fn previews_leave_the_session_alone() {
    let mut session = session();
    evaluate("41", &mut session).unwrap();
    for _ in 0..3 {
        assert_eq!(session.preview("ans + 1").unwrap().formatted, "42");
    }
    let assignment = session.preview("y = 2").unwrap();
    assert_eq!(assignment.assigned.as_deref(), Some("y"));
    assert!(session.variable("y").is_none());
    session.commit(&assignment);
    assert_eq!(session.variable("y").unwrap().as_f64(), Some(2.0));
}

#[test]
fn errors_point_at_the_problem() {
    use MathErrorKind::*;
    fails(&[
        ("", Empty, ""),
        ("   ", Empty, ""),
        ("5 / 0", DivisionByZero, "0"),
        ("5 / (3 - 3)", DivisionByZero, "(3 - 3)"),
        ("5 % 0", DivisionByZero, "0"),
        ("5 km / 0", DivisionByZero, "0"),
        ("5 km / 0 h", DivisionByZero, "0 h"),
        ("1 + 0^-1", DivisionByZero, "0^-1"),
        ("1 + sqrt(-1)", Domain, "sqrt(-1)"),
        ("(-8)^0.5", Domain, "(-8)^0.5"),
        ("ln(0)", Domain, "ln(0)"),
        ("asin(2)", Domain, "asin(2)"),
        ("(-1)!", Domain, "(-1)!"),
        ("2.5!", Domain, "2.5!"),
        ("2.5 and 1", Domain, "2.5 and 1"),
        ("2.5 in hex", Domain, "2.5 in hex"),
        ("171!", Overflow, "171!"),
        ("999999999999!", Overflow, "999999999999!"),
        ("1e300!", Overflow, "1e300!"),
        ("2^127 in hex", Overflow, "2^127 in hex"),
        ("tan(1001 pi / 2)", Domain, "tan(1001 pi / 2)"),
        (
            "123456789012345.7 in hex",
            Domain,
            "123456789012345.7 in hex",
        ),
        ("10^400", Overflow, "10^400"),
        ("2 +", Syntax, ""),
        ("2 + * 3", Syntax, "*"),
        ("2 3", Syntax, "3"),
        (")", Syntax, ")"),
        ("(1))", Syntax, ")"),
        ("()", Syntax, ")"),
        ("5 § 3", Syntax, "§"),
        ("foo + 1", UnknownName, "foo"),
        ("1 + foo(2)", UnknownName, "foo"),
        ("rand()", UnknownName, "rand"),
        ("5 km in parrots", UnknownName, "parrots"),
        ("sqrt()", Arguments, "sqrt()"),
        ("sqrt(1, 2)", Arguments, "sqrt(1, 2)"),
        ("10 km in kg", UnitMismatch, "10 km in kg"),
        ("10 in kg", UnitMismatch, "10 in kg"),
        ("5 km + 3", UnitMismatch, "5 km + 3"),
        ("5 km + 3 kg", UnitMismatch, "5 km + 3 kg"),
        ("2026-12-24 + 3", UnitMismatch, "2026-12-24 + 3"),
        ("2026-02-30", InvalidDate, "2026-02-30"),
        ("9999-12-31 + 1 day", InvalidDate, "9999-12-31 + 1 day"),
        (
            "days until 2027-01-01 in kg",
            UnitMismatch,
            "days until 2027-01-01 in kg",
        ),
    ]);
}

#[test]
fn limits() {
    let session = session();
    let nested = |depth: usize| format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    assert!(session.preview(&nested(MAX_DEPTH)).is_ok());
    for deep in [
        nested(MAX_DEPTH + 1),
        nested(2000),
        "(".repeat(MAX_INPUT_LEN),
        "-".repeat(MAX_INPUT_LEN - 1) + "1",
        "2^".repeat(2000) + "1",
        "sqrt ".repeat(800) + "1",
        "not ".repeat(1000) + "1",
        "abs(".repeat(1000),
    ] {
        let error = session.preview(&deep).unwrap_err();
        assert_eq!(error.kind, MathErrorKind::TooDeep);
    }
    // Long but flat input is fine.
    let flat = "1+".repeat(MAX_INPUT_LEN / 2 - 1) + "1";
    assert_eq!(session.preview(&flat).unwrap().formatted, "2,048");
    let long = "é".repeat(MAX_INPUT_LEN);
    let error = session.preview(&long).unwrap_err();
    assert_eq!(error.kind, MathErrorKind::TooLong);
    assert!(long.is_char_boundary(error.span.start));
}

#[test]
fn detection() {
    for math in [
        "2+2",
        "15% of 80",
        "10 km in mi",
        "0xff",
        "5/0",
        "sqrt(2)",
        "sqrt 2",
        "2pi",
        "5!",
        "x = 5",
        "days until 2027-01-01",
        "now + 3 h",
        "km in mi",
        "pi * e",
        "sin(pi)",
        "1,234 * 2",
        "100 usd in eur",
        "10 km in kg",
        "ans + 1",
        "3 days ago",
        "20% off 50",
        "what is 2 + 2",
    ] {
        assert!(is_math_like(math), "{math}");
    }
    for other in [
        "",
        " ",
        "hello",
        "open settings",
        "42",
        "-42",
        "3.14",
        "(5)",
        "10 km",
        "5 ft 3 in",
        "10%",
        "2026-12-24",
        "pi",
        "e",
        "m",
        "s m",
        "in",
        "to do",
        "sign in",
        "log in",
        "log out",
        "max",
        "windows 11",
        "7 zip",
        "mp3",
        "c++ 20",
        "area 51",
        "1password",
        "office 365",
        "24 h fitness",
        "2+",
        "(",
        "1.2.3",
        "e-mail",
        "what is love",
        "https://example.com",
        "C:\\Windows",
        "ans",
        "a = hello",
        "day to day",
        "hour to hour",
        "minute to minutes",
        "day to day to day",
    ] {
        assert!(!is_math_like(other), "{other}");
    }
    let mut session = session();
    assert!(!session.is_math_like("width * 2"));
    evaluate("width = 100", &mut session).unwrap();
    assert!(session.is_math_like("width * 2"));
}

#[test]
fn copied_results_can_be_evaluated_again() {
    let session = session();
    for input in [
        "1/3",
        "2^100",
        "1e200 * 3",
        "-1/7000000000",
        "10 km in mi",
        "255 in hex",
        "100 km / 3 h",
        "3 m * 4 m",
        "72 f to c",
        "1/3 in %",
        "90 min in h",
        "2026-12-24 + 90 days",
        "17:30 + 45 min",
        "$5 * 3",
    ] {
        let first = session.preview(input).unwrap();
        let second = session.preview(&first.copy_text).unwrap();
        assert_eq!(
            second.copy_text.replace("0xFF", "255"),
            first.copy_text.replace("0xFF", "255"),
            "{input}"
        );
    }
}

#[test]
fn separators_are_configurable() {
    let german = session().with_number_format(NumberFormat {
        group_separator: Some('.'),
        decimal_separator: ',',
    });
    check_in(
        &german,
        &[
            ("1234,5 * 2", "2.469"),
            ("1234,5 / 10", "123,45"),
            ("$1.234,5 * 1", "1.234,50 USD"),
            // Read as it is written, but only where it is about money.
            ("1.000 eur to usd", "1.250,00 USD"),
            ("1,234 eur to eur", "1,23 EUR"),
            ("1.500 * 2", "3"),
        ],
    );
}
