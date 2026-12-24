//! The one accent color of the interface.

use crate::color::{ParseColorError, Rgb};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// The accent the user picked. Text and serde form: a lowercase name ("green") or `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
#[allow(missing_docs)] // The names say it all.
pub enum Accent {
    #[default]
    Green,
    Teal,
    Blue,
    Indigo,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Graphite,
    /// Any other color, used as it is in both dark and light mode.
    Custom(Rgb),
}

/// A color laid translucently over whatever is behind it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tint {
    /// The color.
    pub color: Rgb,
    /// Opacity, 0..=1.
    pub alpha: f32,
}

/// The colors a theme derives from an [`Accent`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccentPalette {
    /// Filled buttons, selected controls, progress.
    pub base: Rgb,
    /// `base` under the pointer.
    pub hover: Rgb,
    /// `base` while pressed.
    pub active: Rgb,
    /// The background of a selected row or a badge.
    pub subtle: Tint,
    /// Text and icons on `base`, `hover` and `active`: at least 4.5:1 against all three.
    pub on_accent: Rgb,
}

/// The WCAG AA contrast ratio for body text.
const MIN_CONTRAST: f64 = 4.5;
/// Softer than pure black, used whenever it is readable.
const INK: Rgb = Rgb::from_u32(0x0b0d0c);

impl Accent {
    /// The built-in accents in the order a picker shows them.
    pub const fn presets() -> &'static [Accent] {
        &[
            Self::Green,
            Self::Teal,
            Self::Blue,
            Self::Indigo,
            Self::Purple,
            Self::Pink,
            Self::Red,
            Self::Orange,
            Self::Yellow,
            Self::Graphite,
        ]
    }

    /// The name for a picker, such as "Green"; "Custom" for a custom color.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Green => "Green",
            Self::Teal => "Teal",
            Self::Blue => "Blue",
            Self::Indigo => "Indigo",
            Self::Purple => "Purple",
            Self::Pink => "Pink",
            Self::Red => "Red",
            Self::Orange => "Orange",
            Self::Yellow => "Yellow",
            Self::Graphite => "Graphite",
            Self::Custom(_) => "Custom",
        }
    }

    /// The accent itself, for a dark or a light interface.
    pub const fn color(self, dark: bool) -> Rgb {
        let (on_dark, on_light) = match self {
            Self::Green => (0x2fbf71, 0x15803d),
            Self::Teal => (0x2ab7a9, 0x0f766e),
            Self::Blue => (0x4c8dff, 0x2563eb),
            Self::Indigo => (0x7b7ff5, 0x4f46e5),
            Self::Purple => (0xa970ff, 0x7e3af2),
            Self::Pink => (0xf062a8, 0xc52a76),
            Self::Red => (0xf4606c, 0xd12f3a),
            Self::Orange => (0xf58b3c, 0xc2410c),
            Self::Yellow => (0xf2c94c, 0xb97f04),
            Self::Graphite => (0x9a9ba1, 0x5c5d66),
            Self::Custom(color) => return color,
        };
        Rgb::from_u32(if dark { on_dark } else { on_light })
    }

    /// The colors to draw with, for a dark or a light interface.
    pub fn palette(self, dark: bool) -> AccentPalette {
        let base = self.color(dark);
        let on_accent = [Rgb::WHITE, INK]
            .into_iter()
            .find(|text| text.contrast(base) >= MIN_CONTRAST)
            // Whenever white falls short of 4.5:1, pure black reaches it.
            .unwrap_or(Rgb::BLACK);
        // Moving away from the text color keeps the text readable in every state. Near the end of
        // the scale there is no room left, so turn around: contrast is far above the minimum there.
        let lightness = base.to_oklch().l;
        let up = if on_accent == Rgb::WHITE {
            lightness < 0.25
        } else {
            lightness < 0.93
        };
        // Steps between near-blacks are invisible, so start from a dark gray instead.
        let lift = (0.18 - lightness).max(0.0);
        let step = |amount| {
            if up {
                base.lighten(lift + amount)
            } else {
                base.darken(amount)
            }
        };
        AccentPalette {
            base,
            hover: step(0.04),
            active: step(0.08),
            subtle: Tint {
                color: base,
                alpha: if dark { 0.16 } else { 0.12 },
            },
            on_accent,
        }
    }
}

impl fmt::Display for Accent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Custom(color) => color.fmt(f),
            preset => f.write_str(&preset.title().to_ascii_lowercase()),
        }
    }
}

impl FromStr for Accent {
    type Err = ParseColorError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let name = text.trim();
        Self::presets()
            .iter()
            .find(|accent| accent.title().eq_ignore_ascii_case(name))
            .map_or_else(|| name.parse().map(Self::Custom), |accent| Ok(*accent))
    }
}

impl From<Accent> for String {
    fn from(accent: Accent) -> Self {
        accent.to_string()
    }
}

impl TryFrom<String> for Accent {
    type Error = ParseColorError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_readable(accent: Accent) {
        for dark in [true, false] {
            let p = accent.palette(dark);
            for (state, color) in [("base", p.base), ("hover", p.hover), ("active", p.active)] {
                let contrast = p.on_accent.contrast(color);
                assert!(contrast >= 4.5, "{accent} dark={dark} {state}: {contrast}");
            }
            assert_ne!(p.base, p.hover, "{accent}");
            assert_ne!(p.hover, p.active, "{accent}");
        }
    }

    #[test]
    fn text_is_readable_on_every_preset() {
        assert_eq!(Accent::presets().len(), 10);
        for accent in Accent::presets() {
            assert_readable(*accent);
        }
    }

    #[test]
    fn text_is_readable_on_any_custom_color() {
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(15) {
                for b in (0..=255).step_by(15) {
                    assert_readable(Accent::Custom(Rgb::new(r, g, b)));
                }
            }
        }
        // Every gray, which includes the narrow band where only pure black or white works.
        for v in 0..=255 {
            assert_readable(Accent::Custom(Rgb::new(v, v, v)));
        }
    }

    #[test]
    fn presets_stand_out_from_the_window() {
        for accent in Accent::presets() {
            let on_dark = accent.color(true).contrast(Rgb::from_u32(0x1a1a1c));
            let on_light = accent.color(false).contrast(Rgb::WHITE);
            assert!(on_dark >= 4.5, "{accent} on dark: {on_dark}");
            assert!(on_light >= 3.0, "{accent} on light: {on_light}");
        }
    }

    #[test]
    fn text_form_is_a_name_or_hex() {
        for accent in Accent::presets() {
            assert_eq!(accent.to_string().parse(), Ok(*accent));
        }
        assert_eq!(" GREEN ".parse(), Ok(Accent::Green));
        let custom = Accent::Custom(Rgb::new(255, 0, 170));
        assert_eq!("#f0a".parse(), Ok(custom));
        assert_eq!(serde_json::to_string(&custom).unwrap(), "\"#ff00aa\"");
        assert_eq!(serde_json::to_string(&Accent::Teal).unwrap(), "\"teal\"");
        assert!("custom".parse::<Accent>().is_err());
        assert!(serde_json::from_str::<Accent>("\"mauve\"").is_err());
        assert_eq!(Accent::default(), Accent::Green);
    }
}
