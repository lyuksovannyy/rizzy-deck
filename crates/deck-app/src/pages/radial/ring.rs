//! The picture of a ring, for the overlay and for the editor.
//!
//! Everything follows from the [`Appearance`] of the menu it is given, which is in pixels: the
//! texts and icons are as large, compared with the items, as in a menu of the default size.
//!
//! A sector belongs to each slot, as it does for the pointer, so the picture shows what a flick
//! will pick. The disc is nearly opaque and has an outline and a shadow, because nobody knows what
//! is behind it. For the same reason it is dark whatever the theme of the application is: see
//! [`tokens`].

use crate::services::Services;
use crate::theme::{Tokens, text};
use deck_core::accent::Accent;
use deck_core::color::Rgb;
use deck_core::settings::Appearance as Looks;
use deck_radial::cursor::{Aim, Feel, Frame, Shape, Stage, Stroke, Tint};
use deck_radial::{
    Appearance, Cursor, Icon, MAX_SLOTS, Point, RadialItem, RadialMenu, RadialPage, Ring,
    SlotLayout,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::RefCell;
use std::f64::consts::TAU;
use std::sync::Arc;

/// How much of what is behind the disc is kept from the eye.
const DISC_OPACITY: f32 = 0.96;
/// Between two sectors.
const GAP: f64 = 4.0;
/// Between the sectors and the edge of the disc.
const RIM: f64 = 6.0;
/// The corners of a sector.
const CORNER: f64 = 9.0;
/// The radius of the cursor.
const DOT: f64 = 8.0;
/// What lies on a tile takes the color for the highlight while the edge of that passes this much
/// of its middle.
const CONTENT: f64 = 24.0;
/// From the disc to the edge of the picture, for the shadow.
const SHADOW: f64 = 30.0;
/// The part of its size from which a ring grows when it appears.
const SMALL: f64 = 0.9;
/// How far a page turns when it appears, in radians.
const TURN: f64 = 0.45;

/// How far the animations are. The default is their end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// From 0 to 1 while the ring appears.
    pub appear: f32,
    /// From 0 to 1 while a page comes in.
    pub turn: f32,
    /// Where it comes from: 1 for the next page, -1 for the previous one.
    pub direction: i8,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            appear: 1.0,
            turn: 1.0,
            direction: 0,
        }
    }
}

/// What to draw.
#[derive(Clone)]
pub struct Look {
    /// With the size to draw it in.
    pub menu: Arc<RadialMenu>,
    /// Which page.
    pub page: usize,
    /// The slot whose name is in the middle. The highlight itself is the shape of the
    /// [`Cursor`](deck_radial::Cursor), which may still be on its way.
    pub highlighted: Option<usize>,
    /// The slot with an outline, which may be empty: the selected one of the editor.
    pub selected: Option<usize>,
    /// The slot under the pointer in the editor.
    pub hovered: Option<usize>,
    /// Whether the middle has an outline, because it is selected in the editor.
    pub is_center_selected: bool,
    /// Whether empty slots invite to be filled.
    pub is_editor: bool,
}

/// A color to fill with, and the one for what is on it.
#[derive(Clone, Copy)]
struct Fill {
    color: Hsla,
    on: Hsla,
}

/// A color the user picked, made readable in this theme as the accent is.
fn fill_of(own: Option<Rgb>, tokens: &Tokens) -> Fill {
    match own {
        None => Fill {
            color: tokens.accent,
            on: tokens.on_accent,
        },
        Some(own) => {
            let own = Accent::Custom(own).palette(tokens.dark);
            let own = Tokens::new(tokens.dark, own, false, 1.0);
            Fill {
                color: own.accent,
                on: own.on_accent,
            }
        }
    }
}

/// The colors of the ring: those of the dark theme with the accent of the application. It lies over
/// other applications, mostly games, where a white disc would be a flash in the face.
pub fn tokens(cx: &App) -> Arc<Tokens> {
    thread_local! {
        static LAST: RefCell<Option<(Accent, Arc<Tokens>)>> = const { RefCell::new(None) };
    }
    let accent = Services::global(cx).settings.get::<Looks>().accent;
    // Drawn for every frame of an animation, and the colors take some computing.
    LAST.with_borrow_mut(|last| match last {
        Some((of, tokens)) if *of == accent => tokens.clone(),
        _ => {
            let tokens = Arc::new(Tokens::new(true, accent.palette(true), false, 1.0));
            *last = Some((accent, tokens.clone()));
            tokens
        }
    })
}

/// What is at a place of the ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The sector of this slot, with the gaps next to it.
    Slot(usize),
    /// The middle.
    Center,
}

/// What is `offset` away from the middle, or `None` beside the disc.
pub fn part_at(appearance: &Appearance, slots: usize, offset: Point) -> Option<Part> {
    let length = offset.length();
    if length < inner(appearance) {
        return Some(Part::Center);
    }
    if length > disc(appearance) {
        return None;
    }
    ring_of(appearance, slots).slot_at(offset).map(Part::Slot)
}

/// The largest a ring of this appearance gets, from its middle to the edge of the picture.
pub fn reach(appearance: &Appearance) -> f64 {
    disc(appearance) + SHADOW * scale(appearance)
}

/// The radius of the disc.
pub fn disc(appearance: &Appearance) -> f64 {
    outer(appearance) + RIM * scale(appearance)
}

/// How large texts and icons are, compared with the default size.
fn scale(appearance: &Appearance) -> f64 {
    appearance.item_size / Appearance::default().item_size
}

/// The outer radius of the sectors.
fn outer(appearance: &Appearance) -> f64 {
    appearance.radius + appearance.item_size / 2.0 + 4.0 * scale(appearance)
}

/// The inner radius of the sectors, around the texts in the middle.
fn inner(appearance: &Appearance) -> f64 {
    let scale = scale(appearance);
    (appearance.radius - appearance.item_size / 2.0 - 14.0 * scale).max(20.0 * scale)
}

/// The room for the icon and the label of a slot. Above and below the middle a label can be as
/// wide as the sector, beside it only as wide as the ring is thick.
pub fn slot_size(appearance: &Appearance, place: &SlotLayout) -> Size<Pixels> {
    let step = (place.end - place.start).min(TAU / 2.0);
    let k = scale(appearance);
    let chord = 2.0 * appearance.radius * (step / 2.0).sin() - 2.0 * GAP * k;
    let thickness = outer(appearance) - inner(appearance) - 8.0 * k;
    let across = thickness / place.angle.sin().abs().max(0.1);
    let width = chord.min(across).min(1.7 * appearance.item_size);
    size(px(width as f32), px(appearance.item_size as f32))
}

/// Where a slot is, relative to the middle.
pub fn layout(appearance: &Appearance, slots: usize) -> Vec<SlotLayout> {
    ring_of(appearance, slots).layout()
}

fn ring_of(appearance: &Appearance, slots: usize) -> Ring {
    appearance.ring(slots)
}

fn tint(color: Hsla) -> Tint {
    let color = color.to_rgb();
    [color.r, color.g, color.b, color.a].map(f64::from)
}

fn color_of(tint: Tint) -> Hsla {
    let [r, g, b, a] = tint.map(|part| part as f32);
    Rgba { r, g, b, a }.into()
}

/// One color on its way to another.
fn blend(from: Hsla, to: Hsla, by: f64) -> Hsla {
    if by <= 0.0 {
        return from;
    }
    let (from, to) = (tint(from), tint(to));
    color_of(std::array::from_fn(|part| {
        from[part] + (to[part] - from[part]) * by.min(1.0)
    }))
}

/// Where the cursor of this page moves, and its colors.
pub fn stage(appearance: &Appearance, page: &RadialPage, cx: &App) -> Stage {
    let tokens = &*tokens(cx);
    let accent = tint(fill_of(appearance.color, tokens).color);
    let mut tints = [accent; MAX_SLOTS];
    for (color, item) in tints.iter_mut().zip(page.slots.iter()) {
        if let Some(own) = item.and_then(|item| item.color) {
            *color = tint(fill_of(Some(own), tokens).color);
        }
    }
    stage_of(appearance, page.slots.len(), accent, tints)
}

fn stage_of(
    appearance: &Appearance,
    slots: usize,
    dot_tint: Tint,
    tints: [Tint; MAX_SLOTS],
) -> Stage {
    let k = scale(appearance);
    Stage {
        slots,
        inner: inner(appearance),
        outer: outer(appearance),
        gap: GAP * k / 2.0,
        corner: CORNER * k,
        dot: DOT * k,
        dot_tint,
        tints,
    }
}

/// Lets a cursor follow what is pointed at, and draws the next frames as long as it moves.
pub fn follow(
    cursor: &mut Option<Cursor>,
    stage: Stage,
    aim: Aim,
    feel: Feel,
    window: &Window,
    cx: &App,
) -> Frame {
    // The clock of the other animations.
    let now = cx.background_executor().now();
    let cursor = cursor.get_or_insert_with(|| Cursor::new(stage, aim, feel));
    cursor.follow(stage, aim, feel, now);
    if cursor.is_moving(now) {
        window.request_animation_frame();
    }
    cursor.frame(now)
}

/// Draws a ring in a square whose sides are twice [`reach`], with the cursor or the highlight as
/// in `frame`.
pub fn ring(look: &Look, motion: Motion, frame: Frame, cx: &App) -> Div {
    let tokens = &*tokens(cx);
    let grown = SMALL + (1.0 - SMALL) * f64::from(motion.appear);
    let full = reach(&look.menu.appearance);
    let appearance = look.menu.appearance.scaled(grown);
    let k = scale(&appearance);
    let turned = -f64::from(motion.direction) * TURN * f64::from(1.0 - motion.turn);
    let Some(page) = look.menu.pages.get(look.page) else {
        return div();
    };

    let accent = fill_of(appearance.color, tokens);
    let layout = layout(&appearance, page.slots.len());
    let slots = page.slots.len();
    let stage = stage_of(&appearance, slots, [0.0; 4], [[0.0; 4]; MAX_SLOTS]);
    // In the middle of the sector, which is not quite where the items are aimed at.
    let middle = (inner(&appearance) + outer(&appearance)) / 2.0;
    let mut sectors = Vec::with_capacity(slots);
    let mut contents = Vec::with_capacity(slots);
    for (place, item) in layout.iter().zip(page.slots.iter()) {
        let is_highlighted = look.highlighted == Some(place.slot);
        // Where the highlight is about to be, another color would only flicker.
        let is_hovered = look.hovered == Some(place.slot) && !is_highlighted;
        let fill = match item {
            Some(_) if is_hovered => tokens.pressed,
            Some(item) if item.enabled => tokens.raised,
            Some(_) => tokens.raised.opacity(0.5),
            None if is_hovered => tokens.hovered,
            None => tokens.raised.opacity(0.3),
        };
        let angle = place.angle + turned;
        let tile = Shape::sector(angle, place.end - place.start, &stage, tint(fill));
        let line = (look.selected == Some(place.slot)).then_some(tokens.accent);
        sectors.push((tile, line));
        let at = Point::at_angle(angle, middle);
        let content = match item {
            Some(item) => {
                let own = item.color;
                let filled = own.map_or(accent, |_| fill_of(own, tokens));
                let (icon, label) = if item.enabled {
                    (own.map_or(tokens.text, |_| filled.color), tokens.text)
                } else {
                    let faint = tokens.text_secondary.opacity(crate::ui::DISABLED);
                    (faint, faint)
                };
                let cover = |below: f64| {
                    let at = at + Point::new(0.0, below * k);
                    // The frame is of a ring that has its full size.
                    let cover = frame.cover(at * (1.0 / grown), CONTENT * k / grown);
                    // Quickly, as nothing between the two colors is easy to read on either ground.
                    (4.0 * (cover - 0.5) + 0.5).clamp(0.0, 1.0)
                };
                // The label is below the icon, and the highlight may be on one of them only.
                let is_pair = appearance.labels && item.icon.is_some();
                let (on_icon, on_label) = if is_pair {
                    (cover(-8.0), cover(13.0))
                } else {
                    (cover(0.0), cover(0.0))
                };
                show_item(
                    item,
                    &appearance,
                    (
                        blend(icon, filled.on, on_icon),
                        blend(label, filled.on, on_label),
                    ),
                    on_label > 0.5,
                    slot_size(&appearance, place).width,
                    cx,
                )
            }
            None => empty_slot(look.is_editor, is_hovered || line.is_some(), k, tokens),
        };
        let room = slot_size(&appearance, place);
        contents.push(
            centered(at, full, room)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px((4.0 * k) as f32))
                .child(content),
        );
    }

    let hub = inner(&appearance);
    let center_line = look.is_center_selected.then(|| {
        // Between the texts and the sectors.
        let side = px((2.0 * hub - 6.0 * k) as f32);
        centered(Point::ZERO, full, size(side, side))
            .rounded_full()
            .border(px((2.0 * k) as f32))
            .border_color(tokens.accent)
    });
    let painted = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            for (tile, line) in sectors {
                paint(&tile, bounds.center(), window);
                if let Some(line) = line {
                    paint_line(tile, line, k, bounds.center(), window);
                }
            }
        },
    )
    .absolute()
    .size_full();
    let highlight = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            for shape in frame.shapes() {
                paint(&shape.scaled(grown), bounds.center(), window);
            }
        },
    )
    .absolute()
    .size_full();
    // A page that comes in passes under the highlight, which stays where it is.
    let faint = 0.25 + 0.75 * motion.turn;
    let side = px(2.0 * full as f32);
    let round = px(2.0 * disc(&appearance) as f32);
    div()
        .relative()
        .flex_none()
        .size(side)
        .opacity(motion.appear)
        .child(
            centered(Point::ZERO, full, size(round, round))
                .rounded_full()
                .bg(tokens.panel.opacity(DISC_OPACITY))
                .border_1()
                .border_color(tokens.outline)
                .shadow_lg(),
        )
        .child(div().absolute().size_full().opacity(faint).child(painted))
        .child(highlight)
        .child(
            div()
                .absolute()
                .size_full()
                .opacity(faint)
                .children(contents),
        )
        .children(center_line)
        .child(center(look, &appearance, full, tokens, cx))
}

/// A box of this size whose middle is at `at`, seen from the middle of the picture.
fn centered(at: Point, full: f64, room: Size<Pixels>) -> Div {
    div()
        .absolute()
        .left(px((full + at.x) as f32) - room.width / 2.0)
        .top(px((full + at.y) as f32) - room.height / 2.0)
        .w(room.width)
        .h(room.height)
}

fn show_item(
    item: &RadialItem,
    appearance: &Appearance,
    (icon, label): (Hsla, Hsla),
    is_highlighted: bool,
    width: Pixels,
    cx: &App,
) -> AnyElement {
    let k = scale(appearance);
    let has_label = appearance.labels && !item.label.is_empty();
    let icon = (item.icon.as_ref())
        .filter(|icon| exists(icon))
        .map(|shown| symbol(shown, if has_label { 21.0 } else { 26.0 } * k, icon));
    // Without an icon the label is all there is.
    let has_label = has_label || icon.is_none();
    let label = has_label.then(|| {
        let is_alone = icon.is_none();
        let size = px(text::SMALL * k as f32);
        let most = if is_alone { 3 } else { 2 };
        div()
            .w_full()
            .text_center()
            .text_size(size)
            .line_height(px((13.0 * k) as f32))
            .text_color(label)
            .when(is_highlighted, |label| {
                label.font_weight(FontWeight::MEDIUM)
            })
            .children(lines(&item.label, width, size, most, cx))
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px((3.0 * k) as f32))
        .children(icon)
        .children(label)
        .into_any_element()
}

/// Breaks a text into lines of this width, between words only. What does not fit into the last one,
/// and a word that is wider than a line, is cut with an ellipsis. GPUI would break such a word, and
/// cut a centered text at both ends.
fn lines(words: &str, width: Pixels, size: Pixels, most: usize, cx: &App) -> Vec<Div> {
    let family = &cx.global::<gpui_kit::component::Theme>().font_family;
    let system = cx.text_system();
    let mut bold = font(family.clone());
    // The highlighted one is a little wider than the others, and must not break otherwise.
    bold.weight = FontWeight::MEDIUM;
    let id = system.resolve_font(&bold);
    let measure = |text: &str| {
        let width = |c| system.advance(id, size, c).map_or(size, |size| size.width);
        text.chars().map(width).sum::<Pixels>()
    };
    (broken(words, most, |line| measure(line) <= width).into_iter())
        .map(|line| div().w_full().truncate().child(line))
        .collect()
}

fn broken(words: &str, most: usize, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in words.split_whitespace() {
        let is_last = lines.len() == most;
        match lines.last_mut() {
            Some(line) if is_last || fits(&format!("{line} {word}")) => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines
}

/// Whether there is a picture for it. The catalog of a later version may have lost some.
pub fn exists(icon: &Icon) -> bool {
    match icon {
        Icon::Lucide(name) => crate::assets::Assets
            .load(&crate::assets::icon_path(name))
            .is_ok_and(|file| file.is_some()),
        Icon::Emoji(emoji) => !emoji.is_empty(),
    }
}

/// The font of the system with emoji in color. The search for a missing character may end at a font
/// that has a few of them in black and white.
const EMOJI: &str = if cfg!(target_os = "windows") {
    "Segoe UI Emoji"
} else if cfg!(target_os = "macos") {
    "Apple Color Emoji"
} else {
    "Noto Color Emoji"
};

/// The icon of an item, this many pixels large. An emoji keeps its own colors.
pub fn symbol(icon: &Icon, length: f64, ink: Hsla) -> AnyElement {
    let length = px(length as f32);
    match icon {
        Icon::Lucide(name) => svg()
            .path(crate::assets::icon_path(name))
            .size(length)
            .flex_none()
            .text_color(ink)
            .into_any_element(),
        Icon::Emoji(emoji) => {
            let mut glyph = div()
                .h(length)
                .flex_none()
                .text_size(length * 0.86)
                .line_height(length)
                .text_color(ink)
                .child(emoji.clone());
            // Not as the font itself: GPUI refuses one without letters.
            let fonts = FontFallbacks::from_fonts(vec![EMOJI.to_owned()]);
            glyph.text_style().font_fallbacks = Some(fonts);
            glyph.into_any_element()
        }
    }
}

/// Faint, so that the places of the other slots stay easy to learn.
fn empty_slot(is_editor: bool, is_near: bool, k: f64, tokens: &Tokens) -> AnyElement {
    let ink = if is_near {
        tokens.text_secondary
    } else {
        tokens.text_tertiary
    };
    if is_editor {
        return symbol(&Icon::Lucide("plus".into()), 16.0 * k, ink);
    }
    let dot = px((5.0 * k) as f32);
    let ink = ink.opacity(crate::ui::DISABLED);
    div().size(dot).rounded_full().bg(ink).into_any_element()
}

/// More pages than this are told in numbers.
const MOST_DOTS: usize = 7;

/// How wide a line can be whose far edge is `y` away from the middle of a round `hub`.
fn chord(hub: f64, y: f64, k: f64) -> f64 {
    2.0 * (hub * hub - y * y).max(0.0).sqrt() - 16.0 * k
}

/// The name of the menu and what is highlighted, above the pointer, and the pages below it. The
/// pointer itself is where the menu opened, in the middle. Every line has its place, whether the
/// others are there or not.
fn center(look: &Look, appearance: &Appearance, full: f64, tokens: &Tokens, cx: &App) -> Div {
    let k = scale(appearance);
    let menu = &look.menu;
    let page = &menu.pages[look.page];
    let hub = inner(appearance);
    let label = (look.highlighted)
        .and_then(|slot| page.slots.get(slot))
        .map(|item| item.label.clone())
        .filter(|label| !label.is_empty());
    // From `top` to `top + height`, below the middle if positive, as wide as the hub is there.
    let line = |top: f64, height: f64, size: f32| {
        let far = top.abs().max((top + height).abs()) * k;
        let width = px(chord(hub, far, k) as f32);
        div()
            .absolute()
            .left(px(full as f32) - width / 2.0)
            .top(px((full + top * k) as f32))
            .w(width)
            .h(px((height * k) as f32))
            .text_size(px(size * k as f32))
            .text_center()
    };
    let height = |height: f64| px((height * k) as f32);
    let is_alone = label.is_none();
    let name = line(-60.0, 16.0, text::SMALL)
        .line_height(height(16.0))
        .truncate()
        .text_color(if is_alone {
            tokens.text
        } else {
            tokens.text_secondary
        })
        .when(is_alone, |name| name.font_weight(FontWeight::MEDIUM))
        .child(menu.name.clone());
    let label = label.map(|label| {
        let width = px(chord(hub, 42.0 * k, k) as f32);
        line(-42.0, 34.0, text::BODY)
            .line_height(height(17.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(tokens.text)
            .children(lines(&label, width, height(text::BODY.into()), 2, cx))
    });
    let count = menu.pages.len();
    let pages = (count > 1).then(|| {
        let page_name = line(22.0, 16.0, text::SMALL)
            .line_height(height(16.0))
            .truncate()
            .text_color(tokens.text_secondary)
            .child(super::page_name(menu, look.page));
        let place = if count > MOST_DOTS {
            line(40.0, 16.0, text::SMALL)
                .line_height(height(16.0))
                .text_color(tokens.text_secondary)
                .child(format!("{} / {count}", look.page + 1))
        } else {
            let dots = (0..count).map(|index| {
                let is_current = index == look.page;
                div()
                    .h(height(6.0))
                    .w(height(if is_current { 16.0 } else { 6.0 }))
                    .rounded_full()
                    .bg(if is_current {
                        fill_of(appearance.color, tokens).color
                    } else {
                        tokens.text_tertiary
                    })
            });
            line(45.0, 6.0, text::SMALL)
                .flex()
                .justify_center()
                .gap(height(5.0))
                .children(dots)
        };
        div().child(page_name).child(place)
    });
    div()
        .absolute()
        .size_full()
        .child(name)
        .children(label)
        .children(pages)
}

/// Fills a shape, seen from the middle of the ring.
fn paint(shape: &Shape, middle: gpui_kit::Point<Pixels>, window: &mut Window) {
    if let Ok(path) = outline(shape, middle, PathBuilder::fill()) {
        window.paint_path(path, color_of(shape.tint));
    }
}

/// Outlines a tile, inside of it, so that the lines of neighbours do not touch.
fn paint_line(
    tile: Shape,
    color: Hsla,
    k: f64,
    middle: gpui_kit::Point<Pixels>,
    window: &mut Window,
) {
    let width = 2.0 * k;
    let inside = Shape {
        height: tile.height - width / 2.0,
        ..tile
    };
    let brush = PathBuilder::stroke(px(width as f32));
    if let Ok(path) = outline(&inside, middle, brush) {
        window.paint_path(path, color);
    }
}

fn outline(shape: &Shape, middle: gpui_kit::Point<Pixels>, mut path: PathBuilder) -> Result<Path> {
    let at = |at: Point| middle + point(px(at.x as f32), px(at.y as f32));
    shape.outline(|stroke| match stroke {
        Stroke::Move(to) => path.move_to(at(to)),
        Stroke::Line(to) => path.line_to(at(to)),
        Stroke::Curve(first, second, to) => path.cubic_bezier_to(at(to), at(first), at(second)),
    });
    path.close();
    path.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{color, to_rgb};
    // GPUI has one as well.
    use std::prelude::v1::test;

    /// `over` as it looks on `under`.
    fn on(over: Hsla, under: Rgb) -> Rgb {
        under.mix(to_rgb(over), f64::from(over.a))
    }

    #[test]
    fn texts_are_readable_over_anything() {
        for accent in [Accent::Green, Accent::Custom(Rgb::new(255, 230, 0))] {
            let tokens = Tokens::new(true, accent.palette(true), false, 1.0);
            for behind in [Rgb::BLACK, Rgb::WHITE] {
                let disc = on(tokens.panel.opacity(DISC_OPACITY), behind);
                let sector = on(tokens.raised, disc);
                for surface in [disc, sector] {
                    for ink in [tokens.text, tokens.text_secondary] {
                        let contrast = to_rgb(ink).contrast(surface);
                        assert!(contrast >= 4.5, "{behind:?} {contrast}");
                    }
                }
                let accent = to_rgb(tokens.accent);
                assert!(accent.contrast(sector) >= 2.5, "{behind:?}");
                assert!(to_rgb(tokens.on_accent).contrast(accent) >= 4.5);
            }
        }
    }

    #[test]
    fn every_place_of_a_sector_belongs_to_its_slot() {
        let normal = Appearance::default();
        for (slots, slot, degrees) in [
            (2, 0, -80.0),
            (2, 0, 80.0),
            (2, 1, 100.0),
            (3, 0, 55.0),
            (3, 1, 65.0),
            (9, 8, -30.0_f64),
        ] {
            for distance in [inner(&normal) + 1.0, normal.radius, disc(&normal) - 1.0] {
                let at = Point::at_angle(degrees.to_radians(), distance);
                let part = part_at(&normal, slots, at);
                assert_eq!(part, Some(Part::Slot(slot)), "{slots} {degrees} {distance}");
            }
        }
        // The middle is larger than what a pointer has to leave to pick something.
        let near = Point::new(normal.dead_zone + 10.0, 0.0);
        assert_eq!(part_at(&normal, 4, near), Some(Part::Center));
        let corner = Point::new(disc(&normal), disc(&normal));
        assert_eq!(part_at(&normal, 4, corner), None);
    }

    #[test]
    fn the_texts_in_the_middle_stay_in_it() {
        let hub = inner(&Appearance::default());
        for far in [60.0, 42.0, 38.0, 56.0] {
            let half = chord(hub, far, 1.0) / 2.0;
            assert!(half.hypot(far) < hub - 4.0, "{far}");
            assert!(half > 40.0, "{far} {half}");
        }
    }

    #[test]
    fn lines_end_between_words() {
        let short = |line: &str| line.len() <= 9;
        assert_eq!(broken("Mute", 2, short), ["Mute"]);
        assert_eq!(broken("Stop all sounds", 2, short), ["Stop all", "sounds"]);
        // The rest is cut where it is drawn.
        let rest = broken("Sad trombone, slowed down", 2, short);
        assert_eq!(rest, ["Sad", "trombone, slowed down"]);
        assert_eq!(broken("Unbreakable", 2, short), ["Unbreakable"]);
        assert!(broken(" ", 2, short).is_empty());
    }

    #[test]
    fn everything_grows_with_the_menu() {
        let small = Appearance::default();
        let large = small.scaled(1.5);
        for measure in [reach, disc, outer, inner] {
            assert!((measure(&large) / measure(&small) - 1.5).abs() < 1e-9);
        }
        assert!(inner(&small) > small.dead_zone);
        for slots in 1..=9 {
            for place in layout(&small, slots) {
                assert!(slot_size(&small, &place).width >= px(66.0), "{slots}");
            }
        }
    }

    #[test]
    fn colors_of_items_are_readable() {
        let tokens = Tokens::new(true, Accent::Green.palette(true), true, 0.8);
        let own = fill_of(Some(Rgb::BLACK), &tokens);
        assert!(to_rgb(own.color).contrast(to_rgb(tokens.panel)) >= 3.0);
        assert_ne!(own.color, color(Rgb::BLACK));
        assert_eq!(fill_of(None, &tokens).color, tokens.accent);
    }
}
