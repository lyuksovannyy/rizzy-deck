//! Reading and writing colors as CSS does.

use deck_core::color::{Oklch, Rgb};

/// The names of [`formats`], in order.
pub(super) const FORMATS: [&str; 4] = ["Hex", "RGB", "HSL", "OKLCH"];

/// Reads `#rgb`, `#rrggbb` (the "#" may be left out), `rgb()`, `hsl()` and `oklch()`.
pub(super) fn parse(text: &str) -> Option<Rgb> {
    let text = text.trim().to_ascii_lowercase();
    let Some((name, rest)) = text.split_once('(') else {
        let digits = text.strip_prefix('#').unwrap_or(&text);
        let hex = matches!(digits.len(), 3 | 6) && digits.bytes().all(|b| b.is_ascii_hexdigit());
        return if hex {
            format!("#{digits}").parse().ok()
        } else {
            None
        };
    };
    let parts: Vec<_> = rest
        .strip_suffix(')')?
        .split([',', ' '])
        .filter(|part| !part.is_empty())
        .collect();
    let [a, b, c] = parts[..] else { return None };
    match name.trim() {
        "rgb" => {
            let byte = |part: &str| {
                let value = number(part, 255.0)?;
                (0.0..=255.0).contains(&value).then(|| value.round() as u8)
            };
            Some(Rgb {
                r: byte(a)?,
                g: byte(b)?,
                b: byte(c)?,
            })
        }
        "hsl" => {
            let share = |part: &str| {
                let value = part.strip_suffix('%')?.parse::<f64>().ok()? / 100.0;
                (0.0..=1.0).contains(&value).then_some(value)
            };
            Some(from_hsl(angle(a)?, share(b)?, share(c)?))
        }
        "oklch" => {
            let (l, chroma) = (number(a, 1.0)?, number(b, 0.4)?);
            if !(0.0..=1.0).contains(&l) || !(0.0..=1.0).contains(&chroma) {
                return None;
            }
            Some(Rgb::from_oklch(Oklch {
                l,
                c: chroma,
                h: angle(c)?.to_radians(),
            }))
        }
        _ => None,
    }
}

/// A number, or a percentage of `whole`.
fn number(text: &str, whole: f64) -> Option<f64> {
    let value: f64 = match text.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok()? / 100.0 * whole,
        None => text.parse().ok()?,
    };
    value.is_finite().then_some(value)
}

fn angle(text: &str) -> Option<f64> {
    let value: f64 = text.strip_suffix("deg").unwrap_or(text).parse().ok()?;
    value.is_finite().then(|| value.rem_euclid(360.0))
}

fn from_hsl(h: f64, s: f64, l: f64) -> Rgb {
    let a = s * l.min(1.0 - l);
    let channel = |n: f64| {
        let k = (n + h / 30.0) % 12.0;
        let value = l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        (value * 255.0).round() as u8
    };
    Rgb {
        r: channel(0.0),
        g: channel(8.0),
        b: channel(4.0),
    }
}

fn to_hsl(color: Rgb) -> (f64, f64, f64) {
    let [r, g, b] = [color.r, color.g, color.b].map(|c| f64::from(c) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((max + min) / 2.0, max - min);
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, d / (1.0 - (2.0 * l - 1.0).abs()), l)
}

/// The color in each of [`FORMATS`].
pub(super) fn formats(color: Rgb, uppercase: bool) -> [String; 4] {
    let hex = color.to_hex();
    let (h, s, l) = to_hsl(color);
    let oklch = color.to_oklch();
    [
        if uppercase {
            hex.to_ascii_uppercase()
        } else {
            hex
        },
        format!("rgb({}, {}, {})", color.r, color.g, color.b),
        format!("hsl({h:.0}, {:.0}%, {:.0}%)", s * 100.0, l * 100.0),
        format!(
            "oklch({:.3} {:.3} {:.1})",
            oklch.l,
            oklch.c,
            oklch.h.to_degrees().rem_euclid(360.0)
        ),
    ]
}

/// Nine steps from light to dark with the color's hue.
pub(super) fn steps(color: Rgb) -> Vec<Rgb> {
    let base = color.to_oklch();
    (1..=9)
        .map(|i| {
            Rgb::from_oklch(Oklch {
                l: 1.0 - f64::from(i) * 0.09,
                ..base
            })
        })
        .collect()
}

/// The contrast ratio of `text` on `color` and what WCAG 2 allows it for.
pub(super) fn contrast(color: Rgb, text: Rgb) -> String {
    let ratio = color.contrast(text);
    let verdict = match ratio {
        r if r >= 7.0 => "AAA",
        r if r >= 4.5 => "AA",
        r if r >= 3.0 => "large text only",
        _ => "too low",
    };
    // Rounded down, so that 4.49 does not read as a passing 4.5.
    format!("{:.1}:1  {verdict}", (ratio * 10.0).floor() / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREEN: Rgb = Rgb {
        r: 0x22,
        g: 0xc5,
        b: 0x5e,
    };

    #[test]
    fn every_format_reads_back() {
        for text in formats(GREEN, true) {
            let read = parse(&text).unwrap_or_else(|| panic!("{text}"));
            // HSL is written in whole degrees and percents.
            for (a, b) in [(read.r, GREEN.r), (read.g, GREEN.g), (read.b, GREEN.b)] {
                assert!(a.abs_diff(b) <= 3, "{text}: {read}");
            }
        }
        assert_eq!(parse("#fff"), parse("rgb(100% 100% 100%)"));
        assert_eq!(parse(" 22C55E "), Some(GREEN));
        assert_eq!(parse("hsl(0, 100%, 50%)").unwrap().to_hex(), "#ff0000");
        assert_eq!(parse("hsl(-120deg 100% 50%)").unwrap().to_hex(), "#0000ff");
    }

    #[test]
    fn half_typed_text_is_no_color() {
        for text in [
            "",
            "#",
            "#22c5",
            "#gggggg",
            "rgb(",
            "rgb(1,2)",
            "rgb(1,2,300)",
            "rgb(1,2,3",
            "hsl(1,2,3)",
            "oklch(2 0 0)",
            "rgb(nan,1,1)",
            "lab(1 2 3)",
            "hello",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn contrast_does_not_round_up_to_a_pass() {
        let gray = parse("#777777").unwrap();
        let white = parse("#fff").unwrap();
        assert!(gray.contrast(white) < 4.5);
        assert_eq!(contrast(gray, white), "4.4:1  large text only");
        assert_eq!(contrast(white, parse("#000").unwrap()), "21.0:1  AAA");
    }

    #[test]
    fn steps_go_from_light_to_dark() {
        let steps = steps(GREEN);
        assert_eq!(steps.len(), 9);
        assert!(
            steps
                .windows(2)
                .all(|w| w[0].luminance() > w[1].luminance())
        );
    }
}
