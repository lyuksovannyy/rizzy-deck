//! sRGB colors and the math the theme needs.
//!
//! Lightening, darkening and mixing happen in OKLab/OKLCH, where equal steps look equal, so a hover
//! state is the same distance from yellow as from blue.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// An opaque sRGB color. Text form and serde form are `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

/// Text that is not `#rgb` or `#rrggbb`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a color; use #rgb or #rrggbb")]
pub struct ParseColorError(pub String);

/// A color as perceived lightness, colorfulness and hue (OKLCH).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oklch {
    /// Lightness, 0 (black) to 1 (white).
    pub l: f64,
    /// Chroma, 0 (gray) to about 0.32 for the most vivid sRGB colors.
    pub c: f64,
    /// Hue in radians.
    pub h: f64,
}

impl Rgb {
    /// Black.
    pub const BLACK: Self = Self::new(0, 0, 0);
    /// White.
    pub const WHITE: Self = Self::new(255, 255, 255);

    /// A color from its channels.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// A color from `0xrrggbb`; higher bits are ignored.
    pub const fn from_u32(rgb: u32) -> Self {
        Self::new((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    /// The color as `0xrrggbb`.
    pub const fn to_u32(self) -> u32 {
        (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }

    /// The color as lowercase `#rrggbb`.
    pub fn to_hex(self) -> String {
        self.to_string()
    }

    /// WCAG relative luminance, 0 (black) to 1 (white).
    pub fn luminance(self) -> f64 {
        let [r, g, b] = self.linear();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// WCAG contrast ratio, 1 (same luminance) to 21 (black on white). Order does not matter.
    pub fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// The perceptual mixture: `amount` 0 gives `self`, 1 gives `other`.
    pub fn mix(self, other: Self, amount: f64) -> Self {
        let t = unit(amount);
        // Exact at the ends, which the round trip through floats does not promise.
        if t == 0.0 {
            return self;
        }
        if t == 1.0 {
            return other;
        }
        let (a, b) = (self.oklab(), other.oklab());
        let lab = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        from_linear(oklab_to_linear(lab))
    }

    /// Raises perceived lightness by `amount` (0..=1, absolute), keeping the hue.
    pub fn lighten(self, amount: f64) -> Self {
        self.shift_lightness(unit(amount))
    }

    /// Lowers perceived lightness by `amount` (0..=1, absolute), keeping the hue.
    pub fn darken(self, amount: f64) -> Self {
        self.shift_lightness(-unit(amount))
    }

    fn shift_lightness(self, by: f64) -> Self {
        if by == 0.0 {
            return self;
        }
        let lch = self.to_oklch();
        Self::from_oklch(Oklch {
            l: lch.l + by,
            ..lch
        })
    }

    /// The color in OKLCH.
    pub fn to_oklch(self) -> Oklch {
        let [l, a, b] = self.oklab();
        Oklch {
            l,
            c: a.hypot(b),
            h: b.atan2(a),
        }
    }

    /// The nearest sRGB color, reducing chroma (not lightness or hue) when the color is too vivid
    /// for sRGB.
    pub fn from_oklch(color: Oklch) -> Self {
        let l = unit(color.l);
        // There is only one color at each end, whatever chroma asks for.
        if l == 0.0 {
            return Self::BLACK;
        }
        if l == 1.0 {
            return Self::WHITE;
        }
        let linear = |c: f64| oklab_to_linear([l, c * color.h.cos(), c * color.h.sin()]);
        let fits = |rgb: [f64; 3]| rgb.iter().all(|v| (-1e-4..=1.0001).contains(v));
        let mut chroma = color.c.max(0.0);
        if !fits(linear(chroma)) {
            let (mut low, mut high) = (0.0, chroma);
            for _ in 0..20 {
                let middle = (low + high) / 2.0;
                if fits(linear(middle)) {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            chroma = low;
        }
        from_linear(linear(chroma))
    }

    fn linear(self) -> [f64; 3] {
        [self.r, self.g, self.b].map(|channel| {
            let v = f64::from(channel) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
    }

    fn oklab(self) -> [f64; 3] {
        let [r, g, b] = self.linear();
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        [
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        ]
    }
}

/// `value` limited to 0..=1; NaN becomes 0.
fn unit(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn oklab_to_linear([l, a, b]: [f64; 3]) -> [f64; 3] {
    let x = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let y = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let z = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    [
        4.0767416621 * x - 3.3077115913 * y + 0.2309699292 * z,
        -1.2684380046 * x + 2.6097574011 * y - 0.3413193965 * z,
        -0.0041960863 * x - 0.7034186147 * y + 1.7076147010 * z,
    ]
}

fn from_linear(rgb: [f64; 3]) -> Rgb {
    let [r, g, b] = rgb.map(|v| {
        let v = unit(v);
        let encoded = if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (encoded * 255.0).round() as u8
    });
    Rgb::new(r, g, b)
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:06x}", self.to_u32())
    }
}

impl FromStr for Rgb {
    type Err = ParseColorError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || ParseColorError(text.to_owned());
        let hex = text.trim().strip_prefix('#').ok_or_else(error)?;
        // `from_str_radix` alone would accept a sign.
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(error());
        }
        let value = u32::from_str_radix(hex, 16).map_err(|_| error())?;
        match hex.len() {
            6 => Ok(Self::from_u32(value)),
            3 => {
                let channel = |shift: u32| (value >> shift & 0xf) as u8 * 0x11;
                Ok(Self::new(channel(8), channel(4), channel(0)))
            }
            _ => Err(error()),
        }
    }
}

impl From<Rgb> for String {
    fn from(color: Rgb) -> Self {
        color.to_string()
    }
}

impl TryFrom<String> for Rgb {
    type Error = ParseColorError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> impl Iterator<Item = Rgb> {
        const STEPS: [u8; 7] = [0, 1, 51, 128, 200, 254, 255];
        STEPS.into_iter().flat_map(|r| {
            STEPS
                .into_iter()
                .flat_map(move |g| STEPS.into_iter().map(move |b| Rgb::new(r, g, b)))
        })
    }

    #[test]
    fn hex_parses_both_lengths_and_rejects_the_rest() {
        assert_eq!("#1aF".parse(), Ok(Rgb::new(0x11, 0xaa, 0xff)));
        assert_eq!(" #2fBF71 ".parse(), Ok(Rgb::from_u32(0x2fbf71)));
        for bad in [
            "", "#", "2fbf71", "#12", "#1234", "#12345", "#1234567", "#+12", "#ggg", "#é1",
        ] {
            assert!(bad.parse::<Rgb>().is_err(), "{bad:?}");
        }
        assert_eq!(Rgb::new(1, 2, 3).to_hex(), "#010203");
        assert_eq!(
            serde_json::to_string(&Rgb::WHITE).unwrap(),
            "\"#ffffff\"".to_string()
        );
        assert!(serde_json::from_str::<Rgb>("\"white\"").is_err());
    }

    #[test]
    fn contrast_matches_known_values() {
        assert!((Rgb::BLACK.contrast(Rgb::WHITE) - 21.0).abs() < 1e-9);
        assert_eq!(Rgb::WHITE.contrast(Rgb::WHITE), 1.0);
        // #767676 is the well-known lightest gray that passes AA on white.
        let gray = Rgb::from_u32(0x767676);
        assert!((gray.contrast(Rgb::WHITE) - 4.54).abs() < 0.01);
        assert_eq!(gray.contrast(Rgb::WHITE), Rgb::WHITE.contrast(gray));
    }

    #[test]
    fn oklch_matches_the_reference_values_and_round_trips() {
        let red = Rgb::new(255, 0, 0).to_oklch();
        assert!((red.l - 0.6280).abs() < 1e-3 && (red.c - 0.2577).abs() < 1e-3);
        assert!((red.h.to_degrees() - 29.23).abs() < 0.1);
        for color in grid() {
            assert_eq!(Rgb::from_oklch(color.to_oklch()), color);
        }
    }

    #[test]
    fn lightness_moves_monotonically_and_ends_at_black_and_white() {
        for color in grid() {
            assert_eq!(color.lighten(1.0), Rgb::WHITE);
            assert_eq!(color.darken(1.0), Rgb::BLACK);
            assert_eq!(color.lighten(0.0), color);
            assert_eq!(color.lighten(f64::NAN), color);
            assert!(color.lighten(0.1).luminance() >= color.luminance() - 1e-3);
            assert!(color.darken(0.1).luminance() <= color.luminance() + 1e-3);
        }
    }

    #[test]
    fn too_vivid_colors_keep_their_hue() {
        let wanted = Oklch {
            l: 0.7,
            c: 0.4,
            h: 2.5,
        };
        let got = Rgb::from_oklch(wanted).to_oklch();
        assert!((got.l - wanted.l).abs() < 0.01 && (got.h - wanted.h).abs() < 0.02);
        assert!(got.c < 0.3);
    }

    #[test]
    fn mixing_is_exact_at_the_ends_and_perceptual_between() {
        let (a, b) = (Rgb::new(12, 200, 90), Rgb::new(250, 3, 7));
        assert_eq!(a.mix(b, 0.0), a);
        assert_eq!(a.mix(b, 7.0), b);
        let gray = Rgb::BLACK.mix(Rgb::WHITE, 0.5);
        assert_eq!(gray, Rgb::new(99, 99, 99));
    }
}
