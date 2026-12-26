//! What is known about the selected entry: all of its text, its picture, its files or its color.

use super::look::{ago, bytes, file_name, now};
use super::view::HistoryView;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{ICON_GAP, SectionHeader, icon};
use deck_clipboard::{Entry, Kind};
use deck_core::color::Rgb;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::Path;
use std::sync::Arc;

/// How much of a text the preview shows, in bytes. Laying out more takes long, and nobody reads it
/// here.
const SHOWN: usize = 20_000;
/// The files that are listed.
const SHOWN_FILES: usize = 200;

/// The text of an entry, as far as it is shown.
#[derive(Debug, Clone, Default)]
pub(super) struct Shown {
    text: SharedString,
    is_cut: bool,
    /// Characters and lines of all of it.
    counts: Option<(usize, usize)>,
}

impl Shown {
    pub fn new(all: &str) -> Self {
        let end = all.floor_char_boundary(SHOWN);
        Self {
            text: all[..end].to_owned().into(),
            is_cut: end < all.len(),
            counts: Some((all.chars().count(), all.lines().count().max(1))),
        }
    }
}

/// The preview of an entry.
pub(super) struct Preview {
    /// Which one. Another version of it is another `Arc`.
    pub entry: Arc<Entry>,
    /// `None` while the text is being read.
    pub text: Option<Result<Shown, SharedString>>,
    pub scroll: ScrollHandle,
}

impl HistoryView {
    pub(super) fn render_preview(&self, cx: &App) -> Option<AnyElement> {
        let preview = self.preview.as_ref()?;
        let entry = &preview.entry;
        let tokens = cx.tokens();
        let secondary = tokens.text_secondary;
        let centered = || {
            div()
                .size_full()
                .p(u(16.0))
                .flex()
                .items_center()
                .justify_center()
        };
        let body = match (entry.kind, &preview.text) {
            (Kind::Image, _) => match self.picture(entry.id) {
                Some(Some(picture)) => centered()
                    .child(
                        img(ImageSource::Image(picture))
                            .object_fit(ObjectFit::Contain)
                            .max_w_full()
                            .max_h_full()
                            .rounded(px(radius::SMALL))
                            .id("preview-image")
                            .test_support(),
                    )
                    .into_any_element(),
                Some(None) => centered()
                    .text_color(secondary)
                    .child("The image cannot be shown.")
                    .into_any_element(),
                None => div().into_any_element(),
            },
            (_, Some(Err(error))) => centered()
                .text_color(tokens.danger)
                .child(error.clone())
                .into_any_element(),
            (_, None) => div().into_any_element(),
            (Kind::Files, Some(Ok(shown))) => self
                .scrolling(preview)
                .children(files(&shown.text, cx))
                .into_any_element(),
            (Kind::Color, Some(Ok(shown))) if entry.color.is_some() => {
                let color = entry.color.unwrap_or(Rgb::WHITE);
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(u(12.0))
                    .p(u(16.0))
                    .child(
                        div()
                            .id("preview-color")
                            .test_support()
                            .flex_1()
                            .min_h(u(48.0))
                            .rounded(px(radius::CONTROL))
                            .border_1()
                            .border_color(tokens.outline)
                            .bg(crate::theme::color(color)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .line_height(u(20.0))
                            .children(notations(color, &shown.text)),
                    )
                    .into_any_element()
            }
            (_, Some(Ok(shown))) => self
                .scrolling(preview)
                .child(div().w_full().child(shown.text.clone()))
                .when(shown.is_cut, |this| {
                    this.child(
                        div()
                            .pt(u(12.0))
                            .text_color(tokens.text_tertiary)
                            .child("The rest is not shown here."),
                    )
                })
                .into_any_element(),
        };
        let title = match entry.note.is_empty() {
            true => entry.kind.name().into(),
            false => SharedString::from(entry.note.clone()),
        };
        Some(
            div()
                .id("clipboard-preview")
                .role(Role::Group)
                .aria_label("Preview")
                .test_support()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .px(u(4.0))
                        .pt(u(8.0))
                        .child(SectionHeader::new(title)),
                )
                .child(div().flex_1().min_h_0().child(body))
                .child(
                    div()
                        .h(px(1.0))
                        .flex_none()
                        .mx(u(16.0))
                        .bg(tokens.separator),
                )
                .child(self.details(preview, cx))
                .into_any_element(),
        )
    }

    fn scrolling(&self, preview: &Preview) -> Stateful<Div> {
        div()
            .id("preview-text")
            .track_scroll(&preview.scroll)
            .overflow_y_scroll()
            .size_full()
            .px(u(16.0))
            .pb(u(12.0))
            .line_height(u(20.0))
    }

    /// Where it is from, and how large it is.
    fn details(&self, preview: &Preview, cx: &App) -> impl IntoElement + use<> {
        let entry = &preview.entry;
        let tokens = cx.tokens();
        let mut lines: Vec<(&str, String)> = Vec::new();
        if let Some(app) = &entry.app {
            lines.push(("From", app.clone()));
        }
        let mut copied = ago(entry.copied, now());
        if entry.copies > 1 {
            copied.push_str(&format!(", {} times", entry.copies));
        }
        lines.push(("Copied", copied));
        let size = bytes(entry.size().max(entry.text_size));
        lines.push(match (&entry.picture, &preview.text) {
            (Some(picture), _) => (
                "Size",
                format!("{} \u{d7} {}, {size}", picture.width, picture.height),
            ),
            (None, Some(Ok(shown))) if entry.kind != Kind::Files => match shown.counts {
                Some((1, _)) => ("Length", "1 character".to_owned()),
                Some((chars, 1)) => ("Length", format!("{chars} characters")),
                Some((chars, lines)) => ("Length", format!("{chars} characters, {lines} lines")),
                None => ("Size", size),
            },
            _ => ("Size", size),
        });
        if entry.is_formatted() {
            lines.push((
                "Format",
                "Formatted text, kept with its plain text".to_owned(),
            ));
        }
        div()
            .flex_none()
            .flex()
            .flex_col()
            .px(u(16.0))
            .py(u(12.0))
            .gap(u(4.0))
            .line_height(u(18.0))
            .children(lines.into_iter().map(|(label, value)| {
                div()
                    .flex()
                    .gap(u(12.0))
                    .child(
                        div()
                            .w(u(56.0))
                            .flex_none()
                            .text_color(tokens.text_tertiary)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(tokens.text_secondary)
                            .child(value),
                    )
            }))
    }
}

/// The color in the ways that people write it, and as it was copied if that is another one.
fn notations(color: Rgb, copied: &str) -> Vec<String> {
    let (hue, saturation, lightness) = hsl(color);
    let mut all = vec![
        color.to_string(),
        format!("rgb({}, {}, {})", color.r, color.g, color.b),
        format!("hsl({hue:.0}, {saturation:.0}%, {lightness:.0}%)"),
    ];
    let copied = copied.trim();
    if !all.iter().any(|one| one.eq_ignore_ascii_case(copied)) {
        all.insert(0, copied.to_owned());
    }
    all
}

/// Degrees and two percentages.
fn hsl(color: Rgb) -> (f64, f64, f64) {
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

fn files(list: &str, cx: &App) -> Vec<AnyElement> {
    let tokens = cx.tokens();
    let mut rows: Vec<_> = (list.lines().take(SHOWN_FILES))
        .map(|path| {
            let folder = Path::new(path).parent();
            let folder = folder.map_or(String::new(), |folder| folder.display().to_string());
            div()
                .flex()
                .items_center()
                .gap(u(ICON_GAP))
                .py(u(4.0))
                .child(icon("file", 16.0, tokens.text_secondary).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(file_name(path).to_owned()))
                        .child(
                            div()
                                .truncate()
                                .text_size(u(text::SMALL))
                                .text_color(tokens.text_tertiary)
                                .child(folder),
                        ),
                )
                .into_any_element()
        })
        .collect();
    let more = list.lines().count().saturating_sub(SHOWN_FILES);
    if more > 0 {
        let line = div()
            .text_color(tokens.text_tertiary)
            .child(format!("And {more} more."));
        rows.push(line.into_any_element());
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_color_is_written_in_every_way_once() {
        let teal = Rgb::new(0, 128, 128);
        assert_eq!(
            notations(teal, "#008080"),
            ["#008080", "rgb(0, 128, 128)", "hsl(180, 100%, 25%)"]
        );
        assert_eq!(
            notations(teal, " oklch(0.5 0.1 195) ")[0],
            "oklch(0.5 0.1 195)"
        );
        assert_eq!(hsl(Rgb::WHITE), (0.0, 0.0, 100.0));
        assert_eq!(hsl(Rgb::new(255, 0, 255)).0, 300.0);
    }

    #[test]
    fn a_long_text_is_cut_between_characters() {
        let shown = Shown::new(&"ä".repeat(SHOWN));
        assert!(shown.is_cut);
        assert_eq!(shown.counts, Some((SHOWN, 1)));
        assert_eq!(shown.text.len(), SHOWN);
    }
}
