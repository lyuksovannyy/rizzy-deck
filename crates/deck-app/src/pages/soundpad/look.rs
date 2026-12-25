//! How sounds and boards are written and drawn.

use crate::theme::{ActiveTokens as _, Tokens, alpha, over, text, to_rgb, u};
use crate::ui::icon;
use deck_core::color::Rgb;
use deck_soundpad::SoundIcon;
use gpui_kit::component::button::Button;
use gpui_kit::*;
use std::time::Duration;

/// The most a pad shows of its color.
const TINT: f32 = 0.20;
/// What text needs against its background, by WCAG AA.
const TEXT_CONTRAST: f64 = 4.5;

/// The colors of a pad.
#[derive(Clone, Copy)]
pub(super) struct PadPaint {
    pub fill: Hsla,
    /// What is laid over the fill as far as the sound has played.
    pub sweep: Hsla,
}

/// The paint for a pad of this color: as much of it as leaves the text on the pad readable, also
/// where the sound has played and the pointer is.
pub(super) fn pad_paint(color: Option<Rgb>, tokens: &Tokens) -> PadPaint {
    // What is behind the window, if it is translucent, is anything between these.
    let windows = [Rgb::BLACK, Rgb::WHITE].map(|behind| over(tokens.window, behind));
    let text = to_rgb(tokens.text_secondary);
    let paint = |share: f32| {
        let tint = alpha(color.unwrap_or(to_rgb(tokens.accent)), share);
        PadPaint {
            fill: color.map_or(tokens.raised, |_| tint),
            sweep: tint,
        }
    };
    let is_readable = |paint: &PadPaint| {
        windows.into_iter().all(|window| {
            let pad = over(paint.fill, window);
            let played = over(paint.sweep, pad);
            [
                pad,
                played,
                over(tokens.hovered, pad),
                over(tokens.hovered, played),
                over(tokens.keycap, pad),
            ]
            .into_iter()
            .all(|background| text.contrast(background) >= TEXT_CONTRAST)
        })
    };
    let most = (TINT * 100.0) as u8;
    (0..=most)
        .rev()
        .map(|percent| paint(f32::from(percent) / 100.0))
        .find(is_readable)
        .unwrap_or_else(|| paint(0.0))
}

/// The sign for "stop". The outlined square of the icon set looks like an empty checkbox.
pub(super) fn stop_mark(size: f32, color: Hsla) -> impl IntoElement {
    div().flex_none().size(u(size)).rounded(px(2.0)).bg(color)
}

/// A length for a pad: "0.4 s", "12 s", "1:05".
pub(super) fn length(time: Duration) -> String {
    let seconds = time.as_secs_f64();
    if seconds < 9.95 {
        format!("{seconds:.1} s")
    } else if seconds < 59.5 {
        format!("{seconds:.0} s")
    } else {
        let whole = seconds.round() as u64;
        format!("{}:{:02}", whole / 60, whole % 60)
    }
}

/// A moment in a file: "0:01.25".
pub(super) fn moment(time: Duration) -> String {
    let hundredths = (time.as_secs_f64() * 100.0).round() as u64;
    let (seconds, rest) = (hundredths / 100, hundredths % 100);
    format!("{}:{:02}.{rest:02}", seconds / 60, seconds % 60)
}

/// Reads what [`moment`] writes, and shorter forms of it, in seconds: "1:05.2", "65,2", "0.5 s".
pub(super) fn parse_moment(text: &str) -> Option<f64> {
    let text = text.trim().trim_end_matches(['s', 'S']).trim_end();
    let mut parts = text.rsplitn(3, ':');
    let number = |part: &str| {
        let is_number = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',');
        let part = Some(part.trim()).filter(|part| part.chars().all(is_number))?;
        part.replace(',', ".").parse::<f64>().ok()
    };
    let mut seconds = number(parts.next()?)?;
    for unit in [60.0, 3600.0] {
        if let Some(part) = parts.next() {
            seconds += number(part)? * unit;
        }
    }
    Some(seconds)
}

/// An error of a back end as a sentence: with a capital and a full stop.
pub(super) fn sentence(text: &str) -> String {
    let mut chars = text.trim().trim_end_matches('.').chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).chain(['.']).collect()
}

/// The first symbol of a text, with everything that belongs to it: skin tones, joined emoji, flags.
pub(super) fn first_symbol(text: &str) -> Option<String> {
    const JOINER: char = '\u{200d}';
    let is_flag_letter = |c: char| ('\u{1f1e6}'..='\u{1f1ff}').contains(&c);
    let extends = |c: char| {
        matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{20e3}'
            | '\u{0300}'..='\u{036f}' | '\u{e0020}'..='\u{e007f}')
    };
    let mut chars = text.trim().chars().peekable();
    let first = chars.next()?;
    let mut symbol = String::from(first);
    if is_flag_letter(first) {
        symbol.extend(chars.next_if(|c| is_flag_letter(*c)));
        return Some(symbol);
    }
    while let Some(c) = chars.next_if(|c| extends(*c) || *c == JOINER) {
        symbol.push(c);
        if c == JOINER {
            symbol.extend(chars.next());
        }
    }
    Some(symbol)
}

/// A label in the size of the text around the button.
pub(super) trait Named {
    fn named(self, label: impl Into<SharedString>) -> Self;
}

impl Named for Button {
    fn named(self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        // The Kit has one size for the labels of its buttons, which is larger.
        self.accessibility_label(label.clone())
            .child(div().text_size(u(text::BODY)).child(label))
    }
}

/// The picture of a sound or a board, `size` design pixels large.
pub(super) fn picture(picture: &SoundIcon, size: f32, color: Hsla) -> AnyElement {
    match picture {
        SoundIcon::Emoji(emoji) => div()
            .flex_none()
            .size(u(size))
            .flex()
            .items_center()
            .justify_center()
            .text_size(u(size * 0.85))
            .line_height(u(size))
            .child(emoji.clone())
            .into_any_element(),
        SoundIcon::Icon(name) => icon(name, size, color).into_any_element(),
    }
}

/// A line that says something is wrong, with an icon in front of it.
pub(super) fn problem(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let danger = cx.tokens().danger;
    let text = text.into();
    div()
        .flex()
        .gap(u(8.0))
        .line_height(u(20.0))
        .text_color(danger)
        .child(
            div()
                .flex_none()
                .pt(u(2.0))
                .child(icon("circle-alert", 16.0, danger)),
        )
        .child(div().flex_1().min_w_0().child(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_core::accent::Accent;

    #[test]
    fn text_on_a_pad_is_readable_in_every_color() {
        let own = [0x000000, 0xffffff, 0xf5d90a, 0xffff00, 0x00ffff].map(Rgb::from_u32);
        for (dark, accent) in [true, false]
            .into_iter()
            .flat_map(|dark| Accent::presets().iter().map(move |accent| (dark, *accent)))
        {
            for opacity in [1.0, crate::theme::MIN_GLASS_OPACITY] {
                let tokens = Tokens::new(dark, accent.palette(dark), opacity < 1.0, opacity);
                let colors = (Accent::presets().iter())
                    .map(|preset| preset.color(dark))
                    .chain(own)
                    .map(Some)
                    .chain([None]);
                for color in colors {
                    let paint = pad_paint(color, &tokens);
                    for behind in [Rgb::BLACK, Rgb::WHITE] {
                        let pad = over(paint.fill, over(tokens.window, behind));
                        let busiest = over(tokens.hovered, over(paint.sweep, pad));
                        let keycap = over(tokens.keycap, pad);
                        for (what, background) in
                            [("rest", pad), ("busy", busiest), ("keycap", keycap)]
                        {
                            for text in [tokens.text, tokens.text_secondary] {
                                let contrast = to_rgb(text).contrast(background);
                                assert!(
                                    contrast >= TEXT_CONTRAST,
                                    "{color:?} {accent} dark={dark} {what}: {contrast:.2}"
                                );
                            }
                        }
                        // It still is the color that was chosen.
                        assert!(color.is_none() || paint.fill.a >= 0.05, "{color:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn moments_are_read_as_they_are_written() {
        for (text, seconds) in [
            ("0:01.25", 1.25),
            ("1:05,2", 65.2),
            (" 0.5 s ", 0.5),
            ("90", 90.0),
            ("1:00:00", 3600.0),
        ] {
            assert_eq!(parse_moment(text), Some(seconds), "{text}");
        }
        for text in ["", "soon", "-1", "1:x", "inf", "1:2:3:4"] {
            assert_eq!(parse_moment(text), None, "{text}");
        }
    }

    #[test]
    fn times_are_short() {
        let at = Duration::from_secs_f64;
        assert_eq!(length(at(0.42)), "0.4 s");
        assert_eq!(length(at(9.97)), "10 s");
        assert_eq!(length(at(59.7)), "1:00");
        assert_eq!(length(at(65.2)), "1:05");
        assert_eq!(moment(at(61.256)), "1:01.26");
        assert_eq!(moment(at(59.999)), "1:00.00");
    }

    #[test]
    fn a_symbol_keeps_what_belongs_to_it() {
        for symbol in ["🎺", "👍🏽", "👨‍👩‍👧", "🇺🇦", "❤️", "1️⃣", "A"]
        {
            let text = format!(" {symbol}🎺 rest");
            assert_eq!(first_symbol(&text).as_deref(), Some(symbol));
        }
        assert_eq!(first_symbol("  "), None);
    }
}
