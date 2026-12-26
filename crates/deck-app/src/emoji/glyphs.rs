//! Which font draws an entry, and whether there is one.
//!
//! GPUI looks for a font on its own when the one of the interface has not got a character, but it
//! does not know that an emoji should be a picture: with a text font in front, 1️⃣ becomes a digit
//! with a box. So the picker names the emoji fonts first for emojis. For characters it is the other
//! way around: the ones that are also emojis, such as ⏱, are to be drawn as text, so the fonts with
//! symbols come before GPUI's own choice, which is the emoji font.
//!
//! No font can be relied on: distributions differ, and new emojis arrive in fonts months or years
//! after the standard. [`Coverage`] shapes every entry once, in the background, and the picker
//! leaves out what would be a box, or several emojis in place of one, and the characters that would
//! be the same picture as their emoji.

use deck_emoji::{Catalog, Kind};
use gpui_kit::{
    App, BorrowAppContext as _, Font, FontFallbacks, Global, LineLayout, Pixels, SharedString,
    TextRun, WindowTextSystem, black, font, px,
};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

/// The family in `glyphs.ttf`, which has no characters; `glyphs.py` says what it is for.
const NO_GLYPHS: &str = "Deck Glyphs";

/// Fonts with color emojis, the ones that come with a system first.
const EMOJI_FONTS: [&str; 8] = [
    "Apple Color Emoji",
    "Segoe UI Emoji",
    "Noto Color Emoji",
    "Twemoji",
    "Twitter Color Emoji",
    "JoyPixels",
    "OpenMoji Color",
    "Noto Emoji",
];

/// Fonts with the characters of the picker in one color.
const SYMBOL_FONTS: [&str; 7] = [
    "Noto Sans Symbols 2",
    "Noto Sans Symbols",
    "Noto Sans Math",
    "Symbola",
    "DejaVu Sans",
    "FreeSerif",
    "Unifont",
];

/// The font of the interface.
const INTERFACE: &str = ".SystemUIFont";

/// How an entry looks here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drawn {
    /// In color, as one picture.
    Color,
    /// As text.
    Text,
    /// Not at all, or as something else.
    Missing,
}

/// The entries that no font here can draw. A global, empty until [`Coverage::find`] is through.
#[derive(Debug, Default)]
pub struct Coverage {
    gaps: Arc<Gaps>,
    lacks_emojis: bool,
    state: State,
}

/// The entries that are not drawn as they should be, by their indices.
#[derive(Debug, Default)]
pub struct Gaps {
    /// No font has them.
    pub missing: HashSet<usize>,
    /// Characters that only the emoji font has, so that they look the same as their emoji. There is
    /// nothing to tell the two apart by.
    pub doubled: HashSet<usize>,
}

impl Gaps {
    /// Whether the entry is left out of the categories.
    pub fn has(&self, index: usize) -> bool {
        self.missing.contains(&index) || self.doubled.contains(&index)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Unknown,
    Looking,
    Known,
}

impl Global for Coverage {}

impl Coverage {
    /// The entries that cannot be drawn.
    pub fn gaps(cx: &App) -> Arc<Gaps> {
        let coverage = cx.try_global::<Self>();
        coverage.map(|it| it.gaps.clone()).unwrap_or_default()
    }

    /// Whether no font here has emojis at all. Then none is [missing](Gaps::missing), because an
    /// empty picker would tell nobody why.
    pub fn lacks_emojis(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|it| it.lacks_emojis)
    }

    /// Whether [`Self::gaps`] is the result and not only the beginning.
    pub fn is_known(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|it| it.state == State::Known)
    }

    /// Looks for the entries that cannot be drawn, once per run. Observe the global for the result.
    pub fn find(cx: &mut App) {
        let coverage = cx.default_global::<Self>();
        if coverage.state != State::Unknown {
            return;
        }
        coverage.state = State::Looking;
        let text_system = cx.text_system().clone();
        let looking = cx.background_executor().spawn(async move {
            let started = Instant::now();
            let text_system = WindowTextSystem::new(text_system);
            let lacks_emojis = look("\u{1f600}", Kind::Emoji, &text_system) == Drawn::Missing;
            let entries = Catalog::get().entries().iter().enumerate();
            let entries = entries.filter(|(_, it)| !(lacks_emojis && it.kind == Kind::Emoji));
            let mut gaps = Gaps::default();
            // What cannot be seen has a label instead.
            for (index, entry) in entries.filter(|(_, entry)| entry.label.is_none()) {
                match look(&drawn_text(index), entry.kind, &text_system) {
                    Drawn::Missing => _ = gaps.missing.insert(index),
                    Drawn::Color if Catalog::get().picture_of(index).is_some() => {
                        gaps.doubled.insert(index);
                    }
                    Drawn::Color | Drawn::Text => {}
                }
            }
            log::info!(
                "of {} emojis and characters, {} are in no font here and {} only as emojis; found \
                 in {} ms",
                Catalog::get().entries().len(),
                gaps.missing.len(),
                gaps.doubled.len(),
                started.elapsed().as_millis()
            );
            (gaps, lacks_emojis)
        });
        cx.spawn(async move |cx| {
            let (gaps, lacks_emojis) = looking.await;
            cx.update(|cx| {
                cx.update_global(|coverage: &mut Self, _| {
                    *coverage = Self {
                        gaps: Arc::new(gaps),
                        lacks_emojis,
                        state: State::Known,
                    };
                });
            });
        })
        .detach();
    }
}

/// Makes the font without characters known to GPUI.
pub(super) fn install(cx: &mut App) {
    if !cfg!(target_os = "linux") {
        // The other systems take the picture for an emoji by themselves.
        return;
    }
    let file = include_bytes!("glyphs.ttf").as_slice();
    if let Err(error) = cx.text_system().add_fonts(vec![file.into()]) {
        log::warn!("some emojis are drawn as text: {error:#}");
    }
}

/// The font to draw an entry of this kind with, if it is not the one of the interface.
pub(super) fn font_of(kind: Kind) -> Option<Font> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let fonts: Vec<&str> = match kind {
        // The digits among keycaps are pictures, but the letters are not.
        Kind::Emoji => EMOJI_FONTS.into_iter().chain([INTERFACE]).collect(),
        Kind::Symbol => [INTERFACE].into_iter().chain(SYMBOL_FONTS).collect(),
        Kind::Kaomoji => return None,
    };
    let mut font = font(NO_GLYPHS);
    let fonts = fonts.into_iter().map(str::to_owned).collect();
    font.fallbacks = Some(FontFallbacks::from_fonts(fonts));
    Some(font)
}

/// The text to draw the entry at `index` with. Where a character is also an emoji, it asks for the
/// one that is text, which the other systems need to choose the font. On Linux [`font_of`] does it.
pub(super) fn drawn_text(index: usize) -> SharedString {
    let text = Catalog::get().entries()[index].text();
    if cfg!(target_os = "linux") || Catalog::get().picture_of(index).is_none() {
        text.to_owned().into()
    } else {
        format!("{text}\u{fe0e}").into()
    }
}

/// The size in which `text` is at most `most` wide: `wanted`, or a smaller one. Some characters fill
/// a square of their own, such as ①, and are nearly twice as large as the letters beside them.
pub(super) fn fitting(
    text: &str,
    kind: Kind,
    wanted: Pixels,
    most: Pixels,
    text_system: &WindowTextSystem,
) -> Pixels {
    let width = line(text, kind, wanted, text_system).width;
    if width > most {
        wanted * (most / width)
    } else {
        wanted
    }
}

/// How wide `text` is in this size.
pub(super) fn width_of(
    text: &str,
    kind: Option<Kind>,
    size: Pixels,
    text_system: &WindowTextSystem,
) -> Pixels {
    // Kaomoji are drawn like any text.
    line(text, kind.unwrap_or(Kind::Kaomoji), size, text_system).width
}

/// How `text`, an entry of this kind, is drawn here.
pub fn look(text: &str, kind: Kind, text_system: &WindowTextSystem) -> Drawn {
    let shaped = shape(text, kind, text_system);
    if shaped.has_gap || shaped.count == 0 {
        return Drawn::Missing;
    }
    // A sequence that the font does not know falls apart into its emojis. Where even a hand in a
    // skin tone takes several glyphs, as in fonts that put pictures together from layers, their
    // number tells nothing.
    if kind == Kind::Emoji
        && shaped.count > 1
        && shape("\u{1f44d}\u{1f3fd}", kind, text_system).count == 1
    {
        return Drawn::Missing;
    }
    if shaped.colored == shaped.count {
        Drawn::Color
    } else {
        Drawn::Text
    }
}

struct Shaped {
    count: usize,
    colored: usize,
    /// Whether a character is in no font.
    has_gap: bool,
}

fn shape(text: &str, kind: Kind, text_system: &WindowTextSystem) -> Shaped {
    let line = line(text, kind, px(16.0), text_system);
    let glyphs = || line.runs.iter().flat_map(|run| run.glyphs.iter());
    Shaped {
        count: glyphs().count(),
        colored: glyphs().filter(|glyph| glyph.is_emoji).count(),
        has_gap: glyphs().any(|glyph| glyph.id.0 == 0),
    }
}

/// `text` as it is laid out, which GPUI keeps for the frame, and so for the drawing.
fn line(text: &str, kind: Kind, size: Pixels, text_system: &WindowTextSystem) -> Arc<LineLayout> {
    let run = TextRun {
        len: text.len(),
        font: font_of(kind).unwrap_or_else(|| font(INTERFACE)),
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    text_system.layout_line(text, size, &[run], None)
}
