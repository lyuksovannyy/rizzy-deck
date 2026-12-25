//! Which font draws an entry, and whether there is one.
//!
//! GPUI looks for a font on its own when the one of the interface has not got a character, but it
//! does not know that an emoji should be a picture: with a text font in front, 1️⃣ becomes a digit
//! with a box. So the picker names the emoji fonts first for emojis, and leaves the choice for
//! everything else to GPUI.
//!
//! No font can be relied on: distributions differ, and new emojis arrive in fonts months or years
//! after the standard. [`Coverage`] shapes every entry once, in the background, and the picker
//! leaves out what would be a box, or several emojis in place of one.

use deck_emoji::{Catalog, Kind};
use gpui_kit::{
    App, BorrowAppContext as _, Font, FontFallbacks, Global, TextRun, WindowTextSystem, black,
    font, px,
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
    missing: Arc<HashSet<usize>>,
    lacks_emojis: bool,
    state: State,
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
    /// The indices of the entries that cannot be drawn.
    pub fn missing(cx: &App) -> Arc<HashSet<usize>> {
        let coverage = cx.try_global::<Self>();
        coverage.map(|it| it.missing.clone()).unwrap_or_default()
    }

    /// Whether no font here has emojis at all. Then none is [missing](Self::missing), because an
    /// empty picker would tell nobody why.
    pub fn lacks_emojis(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|it| it.lacks_emojis)
    }

    /// Whether [`Self::missing`] is the result and not only the beginning.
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
            let missing = entries.filter(|(_, entry)| {
                look(entry.text(), entry.kind, &text_system) == Drawn::Missing
                    // It has a label instead.
                    && entry.label.is_none()
            });
            let missing: HashSet<usize> = missing.map(|(index, _)| index).collect();
            log::info!(
                "{} of {} emojis and characters are in no font here; found in {} ms",
                missing.len(),
                Catalog::get().entries().len(),
                started.elapsed().as_millis()
            );
            (missing, lacks_emojis)
        });
        cx.spawn(async move |cx| {
            let (missing, lacks_emojis) = looking.await;
            cx.update(|cx| {
                cx.update_global(|coverage: &mut Self, _| {
                    *coverage = Self {
                        missing: Arc::new(missing),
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
    (kind == Kind::Emoji && cfg!(target_os = "linux")).then(|| {
        let mut font = font(NO_GLYPHS);
        let families = EMOJI_FONTS.map(str::to_owned).to_vec();
        font.fallbacks = Some(FontFallbacks::from_fonts(families));
        font
    })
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
    let run = TextRun {
        len: text.len(),
        font: font_of(kind).unwrap_or_else(|| font(".SystemUIFont")),
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = text_system.layout_line(text, px(16.0), &[run], None);
    let glyphs = || line.runs.iter().flat_map(|run| run.glyphs.iter());
    Shaped {
        count: glyphs().count(),
        colored: glyphs().filter(|glyph| glyph.is_emoji).count(),
        has_gap: glyphs().any(|glyph| glyph.id.0 == 0),
    }
}
