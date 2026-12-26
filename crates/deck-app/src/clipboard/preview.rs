//! What is known about the selected entry: all of its text, its picture, its files or its color.

use super::look::{ago, bytes, file_name, is_code, kind_name, now};
use super::spoiler::{Veil, spoiler};
use super::view::HistoryView;
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::{ICON_GAP, SectionHeader, edge_fades, icon};
use deck_clipboard::{
    Color, Engine, Entry, EntryId, Kind, Masked, Notation, Passwords, occurrences,
};
use deck_core::color::Rgb;
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// How much of a text the preview shows, in bytes. Laying out more takes long, and nobody reads it
/// here.
const SHOWN: usize = 20_000;
/// The files that are listed.
const SHOWN_FILES: usize = 200;
/// How many places of each word of a search are marked.
const MARKS: usize = 200;
/// The space around the content, in design pixels.
pub(super) const PADDING: f32 = 16.0;
/// The size of code, in design pixels: a font whose letters are all as wide looks larger.
pub(super) const CODE: f32 = 12.0;
/// The height of a line of text, in design pixels.
const LINE: f32 = 20.0;
/// The height of a color, in design pixels.
const SWATCH: f32 = 96.0;
/// An image that is taller than this times its width fills the width and scrolls. As a whole it
/// would be a thin strip.
const TALL: f32 = 2.5;
/// The most rows of an image in one texture: graphics cards take no more than 8192.
const SLICE: u32 = 4096;
/// Images are decoded again when the pane has grown by more than this many pixels.
const STEP: f32 = 256.0;

/// The text of an entry, as far as it is shown. Without `Debug`, because it may be a password.
#[derive(Clone, Default)]
pub(super) struct Shown {
    text: SharedString,
    /// Where the dots are that stand for something hidden.
    hidden: Vec<Range<usize>>,
    is_cut: bool,
    /// Characters and lines of all of it. Not known of a secret that is hidden.
    counts: Option<(usize, usize)>,
}

impl Shown {
    /// All of a text. With `hides` without what is sensitive in it.
    pub fn new(all: &str, hides: bool) -> Self {
        let Masked { text, hidden } = match hides {
            true => Masked::start(all, SHOWN, false),
            false => Masked::plain(all, SHOWN),
        };
        Self {
            text: text.into(),
            hidden,
            is_cut: all.len() > SHOWN,
            counts: Some((all.chars().count(), all.lines().count().max(1))),
        }
    }

    /// The text of an entry that has all of it, as far as it may be read.
    pub fn of(entry: &Entry, veil: &Veil) -> Self {
        if entry.is_secret() && !veil.is_revealed(entry.id) {
            let Masked { text, hidden } = veil.text(entry, SHOWN);
            return Self {
                text: text.into(),
                hidden,
                ..Self::default()
            };
        }
        match Self::hides(entry, veil) {
            true => Self::new(&entry.text, true),
            false => Self::new(&veil.text(entry, usize::MAX).text, false),
        }
    }

    /// Whether something in the text of this entry is to be hidden.
    pub fn hides(entry: &Entry, veil: &Veil) -> bool {
        veil.hides && entry.kind != Kind::Files && !veil.is_revealed(entry.id)
    }
}

/// The preview of an entry.
pub(super) struct Preview {
    /// Which one. Another version of it is another `Arc`.
    pub entry: Arc<Entry>,
    /// `None` while the text is being read.
    pub text: Option<Result<Shown, SharedString>>,
    /// Whether something in it is hidden.
    pub hides: bool,
    pub scroll: ScrollHandle,
    /// What the search found in it.
    marks: Vec<Range<usize>>,
    /// Where to scroll to once the text was laid out.
    seek: Rc<Cell<Option<usize>>>,
}

impl Preview {
    pub fn new(entry: Arc<Entry>, text: Option<Result<Shown, SharedString>>, hides: bool) -> Self {
        Self {
            entry,
            text,
            hides,
            scroll: ScrollHandle::new(),
            marks: Vec::new(),
            seek: Rc::default(),
        }
    }

    /// Marks what a search found, and goes there.
    pub fn mark(&mut self, query: &str) {
        self.marks = match &self.text {
            Some(Ok(shown)) if !query.trim().is_empty() => occurrences(query, &shown.text, MARKS),
            _ => Vec::new(),
        };
        self.seek.set(self.marks.first().map(|range| range.start));
    }

    /// The text as it is shown.
    pub fn readable(&self) -> Option<String> {
        match &self.text {
            Some(Ok(shown)) => Some(shown.text.to_string()),
            _ => None,
        }
    }

    /// Whether something in the text is hidden.
    pub fn is_hiding(&self) -> bool {
        matches!(&self.text, Some(Ok(shown)) if !shown.hidden.is_empty())
    }

    /// Whether there is more than fits.
    pub fn scrolls(&self) -> bool {
        self.scroll.max_offset().y > px(1.0)
    }

    /// Goes on by a page, up or down.
    pub fn scroll_by(&self, pages: isize, window: &Window) {
        let line = u(LINE).to_pixels(window.rem_size());
        // The last line stays, to read on from.
        let page = (self.scroll.bounds().size.height - line).max(line);
        let offset = self.scroll.offset();
        let y = offset.y - page * pages as f32;
        let y = y.clamp(-self.scroll.max_offset().y, px(0.0));
        self.scroll.set_offset(point(offset.x, y));
    }
}

/// An image in the size in which it is shown.
pub(super) struct FullImage {
    /// Which one, and how wide the pane was in pixels.
    pub key: (EntryId, u32),
    /// Its parts from the top, each with its share of the height. None while it is being decoded,
    /// and none if that failed: then the small version stays.
    pub slices: Vec<(Arc<RenderImage>, f32)>,
    pub _reading: Option<Task<()>>,
}

/// Decodes the image of an entry so that it is this wide.
pub(super) fn decode(engine: &Engine, entry: &Entry, width: u32) -> Vec<(Arc<RenderImage>, f32)> {
    let Some(picture) = &entry.picture else {
        return Vec::new();
    };
    let width = width.clamp(1, picture.width.max(1));
    let height = u64::from(picture.height) * u64::from(width) / u64::from(picture.width.max(1));
    let height = u32::try_from(height).unwrap_or(u32::MAX).max(1);
    let pixels = match engine.scaled_image(entry, width, height) {
        Ok(Some(pixels)) => pixels,
        Ok(None) => return Vec::new(),
        Err(error) => {
            log::warn!("an image of the clipboard history was not read: {error}");
            return Vec::new();
        }
    };
    let row = pixels.width as usize * 4;
    let slices = pixels.rgba.chunks(row * SLICE as usize).filter_map(|part| {
        let rows = (part.len() / row) as u32;
        let mut part = part.to_vec();
        // GPUI wants blue first.
        for pixel in part.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let part = image::RgbaImage::from_raw(pixels.width, rows, part)?;
        let part = RenderImage::new(vec![image::Frame::new(part)]);
        Some((Arc::new(part), rows as f32 / pixels.height as f32))
    });
    slices.collect()
}

/// How an image is laid out in a pane.
struct Fit {
    size: Size<Pixels>,
    /// It is taller than the pane, and scrolls.
    is_tall: bool,
}

/// The size in which an image is shown, in a pane of this size: as it is, or as large as fits.
fn fit(width: u32, height: u32, pane: Size<Pixels>) -> Fit {
    let (width, height) = (width.max(1) as f32, height.max(1) as f32);
    let is_tall = height > width * TALL && px(height) > pane.height;
    let by_width = pane.width / px(width);
    let scale = match is_tall {
        true => by_width,
        false => by_width.min(pane.height / px(height)),
    };
    let scale = scale.clamp(0.0, 1.0);
    Fit {
        size: size(px(width * scale), px(height * scale)),
        is_tall,
    }
}

/// How wide the image has to be in the pixels of the screen, in steps, so that a window that is
/// being resized does not decode it again and again.
pub(super) fn wanted_width(entry: &Entry, pane: Size<Pixels>, window: &Window) -> Option<u32> {
    let picture = entry.picture.as_ref()?;
    let fit = fit(picture.width, picture.height, pane);
    let wanted = f32::from(fit.size.width) * window.scale_factor();
    let wanted = (wanted / STEP).ceil() * STEP;
    Some((wanted as u32).clamp(1, picture.width.max(1)))
}

impl HistoryView {
    /// The preview, in a pane of this size.
    pub(super) fn render_preview(&self, pane: Size<Pixels>, cx: &App) -> Option<AnyElement> {
        let preview = self.preview.as_ref()?;
        let entry = &preview.entry;
        let tokens = cx.tokens();
        let secondary = tokens.text_secondary;
        let centered = || {
            div()
                .size_full()
                .p(u(PADDING))
                .flex()
                .items_center()
                .justify_center()
        };
        let body = match (entry.kind, &preview.text) {
            (Kind::Image, _) => self.render_image(preview, pane, cx),
            (_, Some(Err(error))) => centered()
                .text_color(tokens.danger)
                .child(error.clone())
                .into_any_element(),
            (_, None) => div().into_any_element(),
            (Kind::Files, Some(Ok(shown))) => {
                scrolling(preview, files(&shown.text, &preview.marks, cx), cx)
            }
            (Kind::Color, Some(Ok(shown))) if entry.color.is_some() => {
                let color = entry.color.unwrap_or(Color {
                    rgb: Rgb::WHITE,
                    alpha: 1.0,
                });
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(u(12.0))
                    .px(u(PADDING))
                    .pt(u(4.0))
                    .child(swatch(color, cx))
                    .child(lines(notations(color, &shown.text), cx))
                    .into_any_element()
            }
            (_, Some(Ok(shown))) => {
                let mark = HighlightStyle {
                    background_color: Some(tokens.selected_pressed),
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                };
                let marks = preview.marks.iter().map(|range| (range.clone(), mark));
                let text = StyledText::new(shown.text.clone()).with_highlights(marks);
                let layout = text.layout().clone();
                let (seek, scroll) = (preview.seek.clone(), preview.scroll.clone());
                let is_code = is_code(&shown.text, entry.app.as_deref());
                let text = div()
                    .w_full()
                    .when(is_code, |this| {
                        this.font_family(cx.theme().mono_font_family.clone())
                            .text_size(u(CODE))
                    })
                    .child(spoiler(text, shown.hidden.clone(), cx))
                    .on_prepaint(move |bounds, window, _| {
                        let Some(place) = seek.take() else { return };
                        let Some(place) = layout.position_for_index(place) else {
                            return;
                        };
                        // Some lines above it stay in view.
                        let above = u(3.0 * LINE).to_pixels(window.rem_size());
                        let y = (place.y - bounds.top() - above).max(px(0.0));
                        let most = scroll.max_offset().y;
                        scroll.set_offset(point(px(0.0), -y.min(most.max(px(0.0)))));
                        window.on_next_frame(|window, _| window.refresh());
                    });
                let rest = shown.is_cut.then(|| {
                    div()
                        .pt(u(12.0))
                        .text_color(tokens.text_tertiary)
                        .child("The rest is not shown here.")
                        .into_any_element()
                });
                let content = std::iter::once(text.into_any_element()).chain(rest);
                scrolling(preview, content.collect(), cx)
            }
        };
        let title = match entry.note.is_empty() {
            true => kind_name(entry).into(),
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
                        .mx(u(PADDING))
                        .bg(tokens.separator),
                )
                .child(
                    div()
                        .flex_none()
                        .px(u(PADDING))
                        .py(u(12.0))
                        .child(lines(details(preview, self.passwords()), cx)),
                )
                .text_color(tokens.text)
                .when(matches!(preview.text, Some(Err(_))), |this| {
                    this.text_color(secondary)
                })
                .into_any_element(),
        )
    }

    fn render_image(&self, preview: &Preview, pane: Size<Pixels>, cx: &App) -> AnyElement {
        let entry = &preview.entry;
        let small = self.picture(entry.id);
        let full = self.full.as_ref().filter(|full| full.key.0 == entry.id);
        let full = full.map(|full| &full.slices).filter(|it| !it.is_empty());
        let centered = || {
            div()
                .size_full()
                .p(u(PADDING))
                .flex()
                .items_center()
                .justify_center()
        };
        let Some(picture) = &entry.picture else {
            return centered()
                .text_color(cx.tokens().text_secondary)
                .child("The image cannot be shown.")
                .into_any_element();
        };
        let fit = fit(picture.width, picture.height, pane);
        let frame = div()
            .id("preview-image")
            .w(fit.size.width)
            .h(fit.size.height)
            .flex_none();
        let part = |source: ImageSource, share: f32| {
            img(source)
                .w(fit.size.width)
                .h(fit.size.height * share)
                .object_fit(ObjectFit::Fill)
                .when(!fit.is_tall, |this| this.rounded(px(radius::SMALL)))
        };
        let frame = match (full, small) {
            (Some(slices), _) => {
                let slices = slices.iter();
                let slices =
                    slices.map(|(slice, share)| part(ImageSource::Render(slice.clone()), *share));
                frame.test_support().children(slices).into_any_element()
            }
            (None, Some(Some(small))) => frame
                .test_support()
                .child(part(ImageSource::Image(small), 1.0))
                .into_any_element(),
            // It is being read.
            (None, _) => frame.into_any_element(),
        };
        if fit.is_tall {
            return scrolling(preview, vec![frame], cx);
        }
        centered().child(frame).into_any_element()
    }
}

/// Content that scrolls, with its bar, and fades out where it goes on.
fn scrolling(preview: &Preview, content: Vec<AnyElement>, cx: &App) -> AnyElement {
    div()
        .relative()
        .size_full()
        .child(
            div()
                .id("preview-text")
                .test_support()
                .track_scroll(&preview.scroll)
                .overflow_y_scroll()
                .size_full()
                .px(u(PADDING))
                .pb(u(12.0))
                .line_height(u(LINE))
                .children(content),
        )
        .child(edge_fades(
            &preview.scroll,
            Axis::Vertical,
            cx.tokens().window,
        ))
        .vertical_scrollbar(&preview.scroll)
        .into_any_element()
}

/// Where it is from, and how large it is.
fn details(preview: &Preview, passwords: Passwords) -> Vec<(&'static str, String)> {
    let entry = &preview.entry;
    let mut lines = Vec::new();
    if let Some(app) = &entry.app {
        lines.push(("From", app.clone()));
    }
    let mut copied = ago(entry.copied, now());
    if entry.copies > 1 {
        copied.push_str(&format!(", {} times", entry.copies));
    }
    lines.push(("Copied", copied));
    if entry.is_secret() {
        let kept = match passwords {
            Passwords::Always => "On this computer, not encrypted",
            Passwords::Never | Passwords::UntilQuit => "Until Rizzy Deck quits",
        };
        lines.push(("Kept", kept.to_owned()));
        // Not even how long it is.
        return lines;
    }
    let size = bytes(entry.size().max(entry.text_size));
    lines.push(match (&entry.picture, &preview.text) {
        // Their size would be that of the list, and not that of the files.
        _ if entry.kind == Kind::Files => ("Files", entry.text.lines().count().to_string()),
        (Some(picture), _) => (
            "Size",
            format!("{} \u{d7} {}, {size}", picture.width, picture.height),
        ),
        (None, Some(Ok(shown))) => match shown.counts {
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
    lines
}

/// Labels with their values.
fn lines(lines: Vec<(&'static str, String)>, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    div()
        .flex_none()
        .flex()
        .flex_col()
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

/// The outline of a color, which is stronger where the color can hardly be told from what is around
/// it.
pub(super) fn outline_of(color: Color, cx: &App) -> Hsla {
    /// By WCAG a little more than the same.
    const CLOSE: f64 = 1.25;
    let tokens = cx.tokens();
    let window = theme::to_rgb(tokens.window);
    match color.alpha < 0.5 || color.rgb.contrast(window) < CLOSE {
        true => tokens.text_tertiary,
        false => tokens.outline,
    }
}

/// The color, over a checkerboard if something shines through.
fn swatch(color: Color, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let outline = outline_of(color, cx);
    let (light, dark) = (tokens.raised, tokens.text_tertiary.opacity(0.5));
    let board = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            window.paint_quad(fill(bounds, light).corner_radii(px(radius::CONTROL)));
            let side = u(8.0).to_pixels(window.rem_size());
            let columns = (bounds.size.width / side).ceil() as usize;
            let rows = (bounds.size.height / side).ceil() as usize;
            for row in 0..rows {
                for column in (row % 2..columns).step_by(2) {
                    let is_corner =
                        [0, columns - 1].contains(&column) && [0, rows - 1].contains(&row);
                    if is_corner {
                        // It would stand out of the round corner.
                        continue;
                    }
                    let at = point(side * column as f32, side * row as f32);
                    let square = Bounds::new(bounds.origin + at, size(side, side));
                    window.paint_quad(fill(square.intersect(&bounds), dark));
                }
            }
        },
    )
    .absolute()
    .inset_0();
    div()
        .id("preview-color")
        .test_support()
        .relative()
        .h(u(SWATCH))
        .w_full()
        .flex_none()
        .when(color.alpha < 1.0, |this| this.child(board))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius::CONTROL))
                .border_1()
                .border_color(outline)
                .bg(theme::alpha(color.rgb, color.alpha)),
        )
}

/// The color in the ways that people write it, and as it was copied if that is another one.
fn notations(color: Color, copied: &str) -> Vec<(&'static str, String)> {
    let mut all: Vec<_> = Notation::ALL
        .map(|notation| (notation.name(), color.write(notation)))
        .into();
    let copied = copied.trim();
    if !(all.iter()).any(|(_, one)| one.eq_ignore_ascii_case(copied)) {
        all.push(("Text", copied.to_owned()));
    }
    all
}

/// The files of a list, with what a search found in it.
fn files(list: &str, marks: &[Range<usize>], cx: &App) -> Vec<AnyElement> {
    let tokens = cx.tokens();
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    let mut rows = Vec::new();
    let mut start = 0;
    for path in list.lines().take(SHOWN_FILES) {
        let name = file_name(path);
        // The name is the end of the path.
        let name_start = start + path.len() - name.len();
        let in_name = marks.iter().filter_map(|mark| {
            let from = mark.start.checked_sub(name_start)?;
            let to = mark.end.checked_sub(name_start)?;
            (to <= name.len()).then_some((from..to, bold))
        });
        let name = StyledText::new(name.to_owned()).with_highlights(in_name.collect::<Vec<_>>());
        start += path.len() + 1;
        let folder = Path::new(path).parent();
        let folder = folder.map_or(String::new(), |folder| folder.display().to_string());
        rows.push(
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
                        .child(div().truncate().child(name))
                        .child(
                            div()
                                .truncate()
                                .text_size(u(text::SMALL))
                                .text_color(tokens.text_tertiary)
                                .child(folder),
                        ),
                )
                .into_any_element(),
        );
    }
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
    use deck_clipboard::parse_color;

    #[test]
    fn a_color_is_written_in_every_way_once() {
        let written = |text: &str| {
            let lines = notations(parse_color(text).unwrap(), text);
            lines
                .into_iter()
                .map(|(_, value)| value)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            written("#008080"),
            ["#008080", "rgb(0, 128, 128)", "hsl(180, 100%, 25%)"]
        );
        let own = " oklch(0.5 0.1 195) ";
        assert_eq!(written(own)[3], "oklch(0.5 0.1 195)");
    }

    #[test]
    fn a_long_text_is_cut_between_characters() {
        let shown = Shown::new(&"ä".repeat(SHOWN), true);
        assert!(shown.is_cut);
        assert_eq!(shown.counts, Some((SHOWN, 1)));
        assert_eq!(shown.text.len(), SHOWN);
    }

    #[test]
    fn a_tall_image_fills_the_width_and_others_fit() {
        let pane = size(px(400.0), px(300.0));
        let wide = fit(1600, 900, pane);
        assert_eq!(
            (wide.size, wide.is_tall),
            (size(px(400.0), px(225.0)), false)
        );
        let tall = fit(600, 6000, pane);
        assert_eq!(
            (tall.size, tall.is_tall),
            (size(px(400.0), px(4000.0)), true)
        );
        let small = fit(16, 64, pane);
        assert_eq!(
            (small.size, small.is_tall),
            (size(px(16.0), px(64.0)), false)
        );
    }
}
