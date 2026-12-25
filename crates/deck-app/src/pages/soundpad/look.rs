//! How sounds and boards are written and drawn.

use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::icon;
use deck_soundpad::SoundIcon;
use gpui_kit::component::button::Button;
use gpui_kit::*;
use std::time::Duration;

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
