//! Telling a link, a color or an image from plain text.

use crate::content::Content;
use deck_core::color::{Oklch, Rgb};
use serde::{Deserialize, Serialize};

/// What an entry is, for its icon, its preview and the filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Text, plain or formatted.
    Text,
    /// A single address of a web page or the like.
    Link,
    /// An image.
    Image,
    /// One or more files.
    Files,
    /// A text that is a color.
    Color,
}

impl Kind {
    /// Every kind, in the order of the filters.
    pub const ALL: [Self; 5] = [
        Self::Text,
        Self::Link,
        Self::Image,
        Self::Files,
        Self::Color,
    ];

    /// What it is called.
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Link => "Link",
            Self::Image => "Image",
            Self::Files => "Files",
            Self::Color => "Color",
        }
    }

    /// What this content is.
    pub fn of(content: &Content) -> Self {
        if content.files().is_some() {
            return Self::Files;
        }
        match content.plain_text() {
            Some(text) if !text.trim().is_empty() => Self::of_text(&text),
            _ if content.image().is_some() => Self::Image,
            _ => Self::Text,
        }
    }

    /// What this text is.
    pub fn of_text(text: &str) -> Self {
        if parse_color(text).is_some() {
            Self::Color
        } else if is_link(text) {
            Self::Link
        } else {
            Self::Text
        }
    }
}

/// The longest text that is looked at as a link.
const MAX_LINK: usize = 4096;

fn is_link(text: &str) -> bool {
    let text = text.trim();
    if text.len() > MAX_LINK || text.contains(char::is_whitespace) {
        return false;
    }
    let has_scheme = ["https://", "http://", "ftp://", "mailto:"]
        .iter()
        .any(|scheme| {
            text.get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
                && text.len() > scheme.len()
        });
    has_scheme
        || text
            .strip_prefix("www.")
            .is_some_and(|rest| rest.contains('.') && !rest.starts_with('.'))
}

/// Reads a color as people copy them from design tools and style sheets: `#12ab9f`, `#fff`,
/// `#12ab9f80`, `rgb(18, 171, 159)`, `hsl(175 80% 37%)`, `oklch(0.7 0.1 180)`, and all of them with an
/// opacity.
pub fn parse_color(text: &str) -> Option<Color> {
    let text = text.trim();
    if text.len() > 64 {
        return None;
    }
    if let Some(hex) = text.strip_prefix('#') {
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let (opaque, alpha) = match hex.len() {
            4 => (&hex[..3], hex[3..].repeat(2)),
            8 => (&hex[..6], hex[6..].to_owned()),
            _ => (hex, "ff".to_owned()),
        };
        let rgb = format!("#{opaque}").parse().ok()?;
        let alpha = f32::from(u8::from_str_radix(&alpha, 16).ok()?) / 255.0;
        return Some(Color { rgb, alpha });
    }
    let (name, arguments) = text.strip_suffix(')')?.split_once('(')?;
    let name = name.trim().to_ascii_lowercase();
    let values: Vec<&str> = arguments
        .split([',', '/', ' '])
        .filter(|value| !value.is_empty())
        .collect();
    let (a, b, c, alpha) = match values[..] {
        [a, b, c] => (a, b, c, None),
        [a, b, c, alpha] => (a, b, c, Some(alpha)),
        _ => return None,
    };
    let number = |value: &str, whole: f64| match value.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok().map(|n| n / 100.0 * whole),
        None => value.parse::<f64>().ok(),
    };
    let angle = |value: &str| {
        value
            .strip_suffix("deg")
            .unwrap_or(value)
            .parse::<f64>()
            .ok()
    };
    let alpha = match alpha {
        Some(alpha) => number(alpha, 1.0).filter(|alpha| (0.0..=1.0).contains(alpha))? as f32,
        None => 1.0,
    };
    let rgb = match name.as_str() {
        "rgb" | "rgba" => {
            let channel = |value| {
                let value = number(value, 255.0)?;
                (0.0..=255.0).contains(&value).then(|| value.round() as u8)
            };
            Rgb::new(channel(a)?, channel(b)?, channel(c)?)
        }
        "hsl" | "hsla" => from_hsl(angle(a)?, percent(b)?, percent(c)?)?,
        "oklch" => {
            let color = Oklch {
                l: number(a, 1.0)?,
                c: number(b, 0.4)?,
                h: angle(c)?,
            };
            let valid = (0.0..=1.0).contains(&color.l) && (0.0..=0.5).contains(&color.c);
            if !valid || !color.h.is_finite() {
                return None;
            }
            Rgb::from_oklch(color)
        }
        _ => return None,
    };
    Some(Color { rgb, alpha })
}

/// A color that may be transparent.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Color {
    /// The color.
    pub rgb: Rgb,
    /// How opaque it is, from 0 to 1.
    pub alpha: f32,
}

/// As the index has it: "#12ab9f", or "#12ab9f 0.5".
impl From<Color> for String {
    fn from(Color { rgb, alpha }: Color) -> Self {
        if alpha >= 1.0 {
            rgb.to_string()
        } else {
            format!("{rgb} {alpha}")
        }
    }
}

impl TryFrom<String> for Color {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        // The text is not in the error, which may end up in a log.
        const WRONG: &str = "not a color";
        let (rgb, alpha) = text.split_once(' ').unwrap_or((&text, "1"));
        let rgb = rgb.parse().map_err(|_| WRONG)?;
        let alpha = alpha.parse().map_err(|_| WRONG)?;
        Ok(Self { rgb, alpha })
    }
}

/// A way to write a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Notation {
    /// `#12ab9f`
    Hex,
    /// `rgb(18, 171, 159)`
    Rgb,
    /// `hsl(175, 81%, 37%)`
    Hsl,
}

impl Notation {
    /// Every one.
    pub const ALL: [Self; 3] = [Self::Hex, Self::Rgb, Self::Hsl];

    /// What it is called.
    pub fn name(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Rgb => "RGB",
            Self::Hsl => "HSL",
        }
    }
}

impl Color {
    /// Writes it in this way, with its opacity if it is transparent.
    pub fn write(self, notation: Notation) -> String {
        let Self { rgb, alpha } = self;
        let is_opaque = alpha >= 1.0;
        // Without "0.5000001".
        let share = format!("{alpha:.3}");
        let share = share.trim_end_matches('0').trim_end_matches('.');
        let function = |name: &str, parts: String| match is_opaque {
            true => format!("{name}({parts})"),
            false => format!("{name}a({parts}, {share})"),
        };
        match notation {
            Notation::Hex if is_opaque => rgb.to_string(),
            Notation::Hex => format!("{rgb}{:02x}", (alpha * 255.0).round() as u8),
            Notation::Rgb => function("rgb", format!("{}, {}, {}", rgb.r, rgb.g, rgb.b)),
            Notation::Hsl => {
                let (hue, saturation, lightness) = to_hsl(rgb);
                function(
                    "hsl",
                    format!("{hue:.0}, {saturation:.0}%, {lightness:.0}%"),
                )
            }
        }
    }
}

/// Degrees and two percentages.
fn to_hsl(color: Rgb) -> (f64, f64, f64) {
    let [r, g, b] = [color.r, color.g, color.b].map(|part| f64::from(part) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (lightness, range) = ((max + min) / 2.0, max - min);
    if range == 0.0 {
        return (0.0, 0.0, lightness * 100.0);
    }
    let sector = if max == r {
        ((g - b) / range).rem_euclid(6.0)
    } else if max == g {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    let saturation = range / (1.0 - (2.0 * lightness - 1.0).abs());
    (sector * 60.0, saturation * 100.0, lightness * 100.0)
}

/// A percentage from 0 to 1.
fn percent(value: &str) -> Option<f64> {
    let value: f64 = value.strip_suffix('%').unwrap_or(value).parse().ok()?;
    (0.0..=100.0).contains(&value).then_some(value / 100.0)
}

fn from_hsl(hue: f64, saturation: f64, lightness: f64) -> Option<Rgb> {
    if !hue.is_finite() {
        return None;
    }
    let channel = |n: f64| {
        let k = (n + hue.rem_euclid(360.0) / 30.0) % 12.0;
        let amount = saturation * lightness.min(1.0 - lightness);
        let value = lightness - amount * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        (value * 255.0).round() as u8
    };
    Some(Rgb::new(channel(0.0), channel(8.0), channel(4.0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{HTML, PNG, URIS};

    #[test]
    fn colors_are_read_as_they_are_copied() {
        for (text, color) in [
            ("#12ab9f", 0x12ab9f),
            (" #FFF\n", 0xffffff),
            ("#12ab9f80", 0x12ab9f),
            ("#f0f8", 0xff00ff),
            ("rgb(18, 171, 159)", 0x12ab9f),
            ("rgb(18 171 159 / 50%)", 0x12ab9f),
            ("RGBA(100%, 0%, 0%, 0.5)", 0xff0000),
            ("hsl(0, 100%, 50%)", 0xff0000),
            ("hsl(120deg 100% 25%)", 0x008000),
            ("hsl(-120 100% 50%)", 0x0000ff),
            ("oklch(1 0 0)", 0xffffff),
            ("oklch(0% 0 0)", 0x000000),
        ] {
            let rgb = parse_color(text).map(|color| color.rgb);
            assert_eq!(rgb, Some(Rgb::from_u32(color)), "{text}");
        }
    }

    #[test]
    fn transparent_colors_stay_transparent() {
        let color = parse_color("rgba(17, 17, 19, 0.5)").unwrap();
        assert_eq!(color.alpha, 0.5);
        let written = Notation::ALL.map(|notation| color.write(notation));
        assert_eq!(
            written,
            [
                "#11111380",
                "rgba(17, 17, 19, 0.5)",
                "hsla(240, 6%, 7%, 0.5)"
            ]
        );
        for text in [
            "#12ab9f80",
            "#0f08",
            "hsl(0 100% 50% / 25%)",
            "oklch(1 0 0 / 0)",
        ] {
            let color = parse_color(text).unwrap();
            assert!(color.alpha < 0.6, "{text}");
            let saved = serde_json::to_string(&color).unwrap();
            assert_eq!(serde_json::from_str::<Color>(&saved).unwrap(), color);
        }
        // As the index had it before colors could be transparent.
        let old: Color = serde_json::from_str("\"#008080\"").unwrap();
        let written = Notation::ALL.map(|notation| old.write(notation));
        assert_eq!(
            written,
            ["#008080", "rgb(0, 128, 128)", "hsl(180, 100%, 25%)"]
        );
        assert_eq!(to_hsl(Rgb::WHITE), (0.0, 0.0, 100.0));
        assert_eq!(to_hsl(Rgb::new(255, 0, 255)).0, 300.0);
        assert_eq!(parse_color("rgba(1, 2, 3, 7)"), None);
    }

    #[test]
    fn words_and_numbers_are_no_colors() {
        for text in [
            "facade",
            "#12",
            "#12345",
            "#ggg",
            "#12ab9fzz",
            "#äää",
            "rgb(300, 0, 0)",
            "rgb(1, 2)",
            "rgb(a, b, c)",
            "print(1, 2, 3)",
            "hsl(nan 1% 1%)",
            "",
            "#",
        ] {
            assert_eq!(parse_color(text), None, "{text}");
        }
    }

    #[test]
    fn links_are_single_addresses() {
        for text in [
            "https://example.com/a?b=c",
            "HTTP://EXAMPLE.COM",
            "www.example.com\n",
            "mailto:me@example.com",
        ] {
            assert_eq!(Kind::of_text(text), Kind::Link, "{text}");
        }
        for text in [
            "https://",
            "see https://example.com",
            "www.",
            "example.com",
            "ü",
        ] {
            assert_eq!(Kind::of_text(text), Kind::Text, "{text}");
        }
    }

    #[test]
    fn content_is_what_it_is_for() {
        let image = Content::new().with(PNG, *b"x").with(HTML, *b"<img>");
        assert_eq!(Kind::of(&image), Kind::Image);
        assert_eq!(Kind::of(&Content::text("  ").with(PNG, *b"x")), Kind::Image);
        assert_eq!(
            Kind::of(&Content::text("cells").with(PNG, *b"x")),
            Kind::Text
        );
        let files = Content::text("/a").with(URIS, *b"file:///a");
        assert_eq!(Kind::of(&files), Kind::Files);
        let link = Content::text("https://a.b").with(URIS, *b"https://a.b");
        assert_eq!(Kind::of(&link), Kind::Link);
        assert_eq!(Kind::of(&Content::text("#fff")), Kind::Color);
    }
}
