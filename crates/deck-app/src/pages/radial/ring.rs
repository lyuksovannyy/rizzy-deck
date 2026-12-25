//! The picture of a ring, for the overlay and for the editor.
//!
//! Everything follows from the [`Appearance`] of the menu it is given, which is in pixels: the
//! texts and icons are as large, compared with the items, as in a menu of the default size.
//!
//! A sector belongs to each slot, as it does for the pointer, so the picture shows what a flick
//! will pick. The disc is nearly opaque and has an outline and a shadow, because nobody knows what
//! is behind it. For the same reason it is dark whatever the theme of the application is: see
//! [`tokens`].
//!
//! The highlight moves under the texts and icons, and what it covers of them has the color that is
//! readable on it, to the pixel: see [`Ink`]. What does not change while it moves is worked out
//! once: see [`Face`].

use crate::services::Services;
use crate::theme::{Tokens, text, to_rgb};
use deck_core::accent::Accent;
use deck_core::color::Rgb;
use deck_core::settings::Appearance as Looks;
use deck_radial::clip::{Cells, Silhouette};
use deck_radial::cursor::{Aim, Feel, Frame, Shape, Stage, Stroke, Tint};
use deck_radial::{
    Appearance, Cursor, Icon, MAX_SLOTS, Point, RadialItem, RadialMenu, RadialPage, Ring,
    SlotLayout,
};
use gpui_kit::*;
use std::cell::RefCell;
use std::f64::consts::TAU;
use std::sync::{Arc, LazyLock};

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
/// How much of the accent is in the cursor where nothing can be picked. With less, indigo would be
/// hard to find.
const BLOCKED: f64 = 0.75;
/// What can be read, as a ratio of contrast.
const READABLE: f64 = 4.5;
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
    /// The menu, its page and their texts.
    pub face: Arc<Face>,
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
    let count = page.slots.len();
    stage_of(
        appearance,
        count,
        accent,
        tint(blocked(accent, tokens)),
        tints,
    )
}

/// The color of a tile that cannot be picked. Opaque, on the disc.
fn disabled_tile(tokens: &Tokens) -> Hsla {
    let tile = tokens.raised;
    blend(tokens.panel, tile.alpha(1.0), f64::from(tile.a) * 0.5)
}

/// The cursor on such a tile: less of the accent, and still easy to find.
fn blocked(accent: Tint, tokens: &Tokens) -> Hsla {
    blend(disabled_tile(tokens), color_of(accent), BLOCKED)
}

fn stage_of(
    appearance: &Appearance,
    slots: usize,
    dot_tint: Tint,
    blocked_tint: Tint,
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
        blocked_tint,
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

/// The part of a ring that stays as it is while the highlight moves: its texts, broken into lines
/// that fit, its icons, and where they belong. In the size of the menu.
pub struct Face {
    menu: Arc<RadialMenu>,
    page: usize,
    family: SharedString,
    places: Vec<Place>,
    /// Between the name of the menu and the pages.
    name: Text,
    page_name: Option<Text>,
    /// On the empty slots of the editor.
    plus: Mark,
}

/// A slot.
struct Place {
    layout: SlotLayout,
    icon: Option<Mark>,
    /// Below the icon.
    label: Vec<Text>,
    /// In the middle, while the slot is highlighted.
    title: Vec<Text>,
}

/// One line.
#[derive(Clone)]
struct Text {
    words: SharedString,
    weight: FontWeight,
    size: f64,
    height: f64,
}

/// An icon, and how large it is.
struct Mark {
    kind: MarkKind,
    length: f64,
}

enum MarkKind {
    /// A path among the assets.
    Drawing(SharedString),
    /// In its own colors.
    Emoji(SharedString),
}

impl Face {
    /// Whether this is the face of that page. Another menu with the same content will do.
    fn is_of(&self, menu: &Arc<RadialMenu>, page: usize, family: &SharedString) -> bool {
        self.page == page
            && self.family == *family
            && (Arc::ptr_eq(&self.menu, menu) || self.menu == *menu)
    }

    /// The menu of this page.
    pub fn menu(&self) -> &Arc<RadialMenu> {
        &self.menu
    }

    /// Which page it is.
    pub fn page(&self) -> usize {
        self.page
    }

    /// The face of a page, which is `last` unless something about it has changed.
    pub fn of(
        last: &mut Option<Arc<Self>>,
        menu: &Arc<RadialMenu>,
        page: usize,
        cx: &App,
    ) -> Option<Arc<Self>> {
        let family = &cx.global::<gpui_kit::component::Theme>().font_family;
        if let Some(face) = last
            && face.is_of(menu, page, family)
        {
            return Some(face.clone());
        }
        *last = Self::new(menu, page, family.clone(), cx).map(Arc::new);
        last.clone()
    }

    fn new(menu: &Arc<RadialMenu>, page: usize, family: SharedString, cx: &App) -> Option<Self> {
        let shown = menu.pages.get(page)?;
        let appearance = &menu.appearance;
        let k = scale(appearance);
        let hub = inner(appearance);
        let text = |weight, size: f32, height: f64| Text {
            words: SharedString::default(),
            weight,
            size: f64::from(size) * k,
            height: height * k,
        };
        let small = text(FontWeight::NORMAL, text::SMALL, 16.0);
        let one = |words: &str, top: f64, style: &Text| {
            let far = top.abs().max((top + 16.0).abs()) * k;
            let words = words.replace(char::is_control, " ");
            style.cut(words, chord(hub, far, k), &family, cx)
        };
        let places = (layout(appearance, shown.slots.len()).into_iter())
            .zip(shown.slots.iter())
            .map(|(layout, item)| {
                let Some(item) = item else {
                    return Place {
                        layout,
                        icon: None,
                        label: Vec::new(),
                        title: Vec::new(),
                    };
                };
                let has_label = appearance.labels && !item.label.is_empty();
                let length = if has_label { 21.0 } else { 26.0 } * k;
                let icon = (item.icon.as_ref())
                    .filter(|icon| exists(icon))
                    .map(|icon| Mark::new(icon, length));
                // Without an icon the label is all there is.
                let label = if has_label || icon.is_none() {
                    let most = if icon.is_none() { 3 } else { 2 };
                    let width = f64::from(slot_size(appearance, &layout).width);
                    text(FontWeight::NORMAL, text::SMALL, 13.0).lines(
                        &item.label,
                        width,
                        most,
                        &family,
                        cx,
                    )
                } else {
                    Vec::new()
                };
                let title = text(FontWeight::MEDIUM, text::BODY, 17.0);
                let width = chord(hub, 42.0 * k, k);
                Place {
                    layout,
                    icon,
                    label,
                    title: title.lines(&item.label, width, 2, &family, cx),
                }
            })
            .collect();
        let is_one = menu.pages.len() < 2;
        Some(Self {
            page,
            places,
            name: one(&menu.name, -60.0, &small),
            page_name: (!is_one).then(|| one(&super::page_name(menu, page), 22.0, &small)),
            plus: Mark::new(&Icon::Lucide("plus".into()), 16.0 * k),
            menu: menu.clone(),
            family,
        })
    }
}

impl Text {
    fn font(&self, family: &SharedString) -> Font {
        let mut font = font(family.clone());
        font.weight = self.weight;
        font
    }

    /// One line in this style, no wider than `width`.
    fn cut(&self, words: String, width: f64, family: &SharedString, cx: &App) -> Self {
        let mut wrapper = (cx.text_system()).line_wrapper(self.font(family), px(self.size as f32));
        let end = TruncateFrom::End;
        let (words, _) = wrapper.truncate_line(words.into(), px(width as f32), "…", &[], end);
        Self {
            words,
            ..self.clone()
        }
    }

    /// Breaks a text into lines of this width, between words only. What does not fit into the last
    /// one, and a word that is wider than a line, is cut with an ellipsis. GPUI would break such a
    /// word, and cut a centered text at both ends.
    fn lines(
        &self,
        words: &str,
        width: f64,
        most: usize,
        family: &SharedString,
        cx: &App,
    ) -> Vec<Self> {
        let system = cx.text_system();
        let id = system.resolve_font(&self.font(family));
        let size = px(self.size as f32);
        let measure = |text: &str| {
            let width = |c| system.advance(id, size, c).map_or(size, |size| size.width);
            text.chars().map(width).sum::<Pixels>()
        };
        (broken(words, most, |line| f64::from(measure(line)) <= width).into_iter())
            .map(|line| self.cut(line, width, family, cx))
            .collect()
    }
}

impl Mark {
    fn new(icon: &Icon, length: f64) -> Self {
        let kind = match icon {
            Icon::Lucide(name) => MarkKind::Drawing(crate::assets::icon_path(name)),
            Icon::Emoji(emoji) => MarkKind::Emoji(emoji.replace(char::is_control, "").into()),
        };
        Self { kind, length }
    }
}

/// Draws a ring in a square whose sides are twice [`reach`], with the cursor or the highlight as
/// in `frame`.
pub fn ring(look: &Look, motion: Motion, frame: Frame, cx: &App) -> Div {
    let tokens = tokens(cx);
    let grown = SMALL + (1.0 - SMALL) * f64::from(motion.appear);
    let full = reach(&look.face.menu.appearance);
    let appearance = look.face.menu.appearance.scaled(grown);
    let k = scale(&appearance);

    let center_line = look.is_center_selected.then(|| {
        // Between the texts and the sectors.
        let side = 2.0 * inner(&appearance) - 6.0 * k;
        centered(full, side)
            .rounded_full()
            .border(px((2.0 * k) as f32))
            .border_color(tokens.accent)
    });
    let page = Painter {
        look: look.clone(),
        tokens: tokens.clone(),
        frame,
        appearance,
        grown,
        turned: -f64::from(motion.direction) * TURN * f64::from(1.0 - motion.turn),
    };
    let (tiles, middle) = (page.clone(), page.clone());
    // A page that comes in passes under the highlight, which stays where it is.
    let faint = 0.25 + 0.75 * motion.turn;
    div()
        .relative()
        .flex_none()
        .size(px(2.0 * full as f32))
        .opacity(motion.appear)
        .child(
            centered(full, 2.0 * disc(&appearance))
                .rounded_full()
                .bg(tokens.panel.opacity(DISC_OPACITY))
                .border_1()
                .border_color(tokens.outline)
                .shadow_lg(),
        )
        .child(layer(faint, move |at, window, _| tiles.tiles(at, window)))
        .child(layer(1.0, move |at, window, _| {
            for shape in frame.shapes() {
                paint(&shape.scaled(grown), at, window);
            }
        }))
        .child(layer(faint, move |at, window, cx| {
            page.contents(at, window, cx);
        }))
        .children(center_line)
        .child(layer(1.0, move |at, window, cx| {
            middle.middle(at, window, cx);
        }))
}

/// Something that is painted around the middle of the picture.
fn layer(
    opacity: f32,
    paint: impl FnOnce(gpui_kit::Point<Pixels>, &mut Window, &mut App) + 'static,
) -> Div {
    let painted = canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| paint(bounds.center(), window, cx),
    );
    (div().absolute().size_full().opacity(opacity)).child(painted.size_full())
}

/// A square in the middle of the picture.
fn centered(full: f64, side: f64) -> Div {
    let corner = px((full - side / 2.0) as f32);
    let side = px(side as f32);
    div().absolute().left(corner).top(corner).size(side)
}

/// One frame of a ring.
#[derive(Clone)]
struct Painter {
    look: Look,
    tokens: Arc<Tokens>,
    frame: Frame,
    /// In the size of this frame, which is smaller by `grown` than in the end.
    appearance: Appearance,
    grown: f64,
    turned: f64,
}

/// What the highlight covers of what is painted, in the pixels of the window.
struct Cover {
    /// The outline and the color of each visible shape.
    shapes: Vec<(Silhouette, Shape)>,
    middle: gpui_kit::Point<Pixels>,
    /// How large everything is, compared with the face.
    grown: f64,
    family: SharedString,
}

/// The color of a text or an icon, and the one that it has on the highlight.
#[derive(Clone, Copy)]
struct Ink {
    color: Hsla,
    /// The color that belongs to that of the highlight on this item. `None` for what is hidden by
    /// it.
    on: Option<Hsla>,
    /// What the highlight is on.
    ground: Hsla,
}

impl Ink {
    /// How this is painted where `shape` is behind it, if it can be read there at all. While a
    /// highlight fades in, that changes at once from one color to the other: nothing between the
    /// two is easy to read.
    fn on(self, shape: &Shape) -> Option<Hsla> {
        let own = self.on?;
        let highlight = color_of(shape.tint);
        let ground = to_rgb(blend(self.ground, highlight.alpha(1.0), shape.tint[3]));
        let contrast = |ink: Hsla| to_rgb(ink).contrast(ground);
        let best = |a, b| if contrast(a) >= contrast(b) { a } else { b };
        let ink = best(own, best(self.color.alpha(1.0), Hsla::white()));
        // The cursor is a thing in front of the others where its color is made for no text.
        (shape.landed > 0.5 || contrast(ink) >= READABLE).then_some(ink)
    }
}

impl Painter {
    fn cover(&self, middle: gpui_kit::Point<Pixels>, window: &Window) -> Cover {
        let pixel = f64::from(window.scale_factor());
        let at = Point::new(f64::from(middle.x) * pixel, f64::from(middle.y) * pixel);
        let shapes = (self.frame.shapes())
            .map(|shape| (Silhouette::new(shape, at, self.grown * pixel), *shape));
        Cover {
            shapes: shapes.collect(),
            middle,
            grown: self.grown,
            family: self.look.face.family.clone(),
        }
    }

    fn slots(&self) -> impl Iterator<Item = (&Place, Option<&RadialItem>)> {
        let face = &self.look.face;
        (face.places.iter()).zip(face.menu.pages[face.page].slots.iter())
    }

    fn is_hovered(&self, slot: usize) -> bool {
        // Where the highlight is about to be, another color would only flicker.
        self.look.hovered == Some(slot) && self.look.highlighted != Some(slot)
    }

    fn tile(&self, slot: usize, item: Option<&RadialItem>) -> Hsla {
        let tokens = &self.tokens;
        match item {
            Some(_) if self.is_hovered(slot) => tokens.pressed,
            Some(item) if item.enabled => tokens.raised,
            Some(_) => tokens.raised.opacity(0.5),
            None if self.is_hovered(slot) => tokens.hovered,
            None => tokens.raised.opacity(0.3),
        }
    }

    fn tiles(&self, middle: gpui_kit::Point<Pixels>, window: &mut Window) {
        let count = self.look.face.places.len();
        let none = [0.0; 4];
        let stage = stage_of(&self.appearance, count, none, none, [none; MAX_SLOTS]);
        let k = scale(&self.appearance);
        for (place, item) in self.slots() {
            let place = &place.layout;
            let fill = tint(self.tile(place.slot, item));
            let step = place.end - place.start;
            let tile = Shape::sector(place.angle + self.turned, step, &stage, fill);
            paint(&tile, middle, window);
            if self.look.selected == Some(place.slot) {
                paint_line(tile, self.tokens.accent, k, middle, window);
            }
        }
    }

    fn contents(&self, middle: gpui_kit::Point<Pixels>, window: &mut Window, cx: &mut App) {
        let (tokens, look) = (&*self.tokens, &self.look);
        let cover = self.cover(middle, window);
        let k = scale(&self.appearance);
        let accent = fill_of(self.appearance.color, tokens);
        // In the middle of the sector, which is not quite where the items are aimed at.
        let far = (inner(&self.appearance) + outer(&self.appearance)) / 2.0;
        for (place, item) in self.slots() {
            let slot = place.layout.slot;
            let at = Point::at_angle(place.layout.angle + self.turned, far);
            let ground = self.tile(slot, item);
            let ground = blend(tokens.panel, ground.alpha(1.0), ground.a.into());
            let ink = |color, on| Ink { color, on, ground };
            let Some(item) = item else {
                let is_near = self.is_hovered(slot) || look.selected == Some(slot);
                let color = if is_near {
                    tokens.text_secondary
                } else {
                    tokens.text_tertiary
                };
                if look.is_editor {
                    let plus = &look.face.plus;
                    cover.mark(plus, at, ink(color, None), window, cx);
                } else {
                    let color = color.opacity(crate::ui::DISABLED);
                    let side = 5.0 * k;
                    cover.pill(at, (side, side), ink(color, None), window);
                }
                continue;
            };
            let own = item.color;
            let filled = own.map_or(accent, |_| fill_of(own, tokens));
            let (icon, label) = if item.enabled {
                (own.map_or(tokens.text, |_| filled.color), tokens.text)
            } else {
                let faint = tokens.text_secondary.opacity(crate::ui::DISABLED);
                (faint, faint)
            };
            let size = self.grown;
            let icon_height = place.icon.as_ref().map_or(0.0, |icon| icon.length * size);
            let lines: f64 = place.label.iter().map(|line| line.height * size).sum();
            let is_pair = icon_height > 0.0 && lines > 0.0;
            let gap = if is_pair { 3.0 * k } else { 0.0 };
            let mut top = at.y - (icon_height + gap + lines) / 2.0;
            if let Some(mark) = &place.icon {
                let at = Point::new(at.x, top + icon_height / 2.0);
                cover.mark(mark, at, ink(icon, Some(filled.on)), window, cx);
                top += icon_height + gap;
            }
            for line in &place.label {
                cover.text(
                    line,
                    Point::new(at.x, top),
                    ink(label, Some(filled.on)),
                    window,
                    cx,
                );
                top += line.height * size;
            }
        }
    }

    /// The name of the menu and what is highlighted, above the pointer, and the pages below it. The
    /// pointer itself is where the menu opened, in the middle. Every line has its place, whether
    /// the others are there or not.
    fn middle(&self, middle: gpui_kit::Point<Pixels>, window: &mut Window, cx: &mut App) {
        let (tokens, look) = (&*self.tokens, &self.look);
        let face = &look.face;
        let cover = self.cover(middle, window);
        let k = scale(&self.appearance);
        let accent = fill_of(self.appearance.color, tokens);
        let ink = |color| Ink {
            color,
            on: Some(accent.on),
            ground: tokens.panel,
        };
        let title = (look.highlighted)
            .and_then(|slot| face.places.get(slot))
            .map_or(&[][..], |place| &place.title);
        let mut name = face.name.clone();
        let color = if title.is_empty() {
            name.weight = FontWeight::MEDIUM;
            tokens.text
        } else {
            tokens.text_secondary
        };
        let mut text = |text: &Text, top: f64, color| {
            cover.text(text, Point::new(0.0, top * k), ink(color), window, cx);
        };
        text(&name, -60.0, color);
        for (line, top) in title.iter().zip([-42.0, -25.0]) {
            text(line, top, tokens.text);
        }
        let Some(page_name) = &face.page_name else {
            return;
        };
        text(page_name, 22.0, tokens.text_secondary);
        let count = face.menu.pages.len();
        if count > MOST_DOTS {
            let place = Text {
                words: format!("{} / {count}", face.page + 1).into(),
                ..page_name.clone()
            };
            text(&place, 40.0, tokens.text_secondary);
            return;
        }
        let mut left = -(16.0 + 11.0 * (count - 1) as f64) / 2.0;
        for index in 0..count {
            let (width, color) = if index == face.page {
                (16.0, accent.color)
            } else {
                (6.0, tokens.text_tertiary)
            };
            let at = Point::new((left + width / 2.0) * k, 48.0 * k);
            cover.pill(at, (width * k, 6.0 * k), ink(color), window);
            left += width + 5.0;
        }
    }
}

impl Cover {
    /// Paints something that is within `size` around `at` with the right ink in every place.
    fn paint(
        &self,
        at: Point,
        size: (f64, f64),
        ink: Ink,
        window: &mut Window,
        mut paint: impl FnMut(Hsla, &mut Window),
    ) {
        let pixel = window.scale_factor();
        let scaled = |at: Pixels| f64::from(at) * f64::from(pixel);
        let edge = |middle: Pixels, at: f64| scaled(middle) + at * f64::from(pixel);
        // Glyphs may reach out of their lines.
        let (width, height) = (size.0 / 2.0 + 2.0, size.1 / 2.0 + 2.0);
        let area = Cells {
            left: edge(self.middle.x, at.x - width).floor() as i32,
            top: edge(self.middle.y, at.y - height).floor() as i32,
            right: edge(self.middle.x, at.x + width).ceil() as i32,
            bottom: edge(self.middle.y, at.y + height).ceil() as i32,
        };
        // The last one is in front. Two of them are never on the same thing.
        let near = (self.shapes.iter().rev()).find(|(outline, _)| outline.touches(area));
        let Some((outline, shape)) = near else {
            paint(ink.color, window);
            return;
        };
        let on = ink.on(shape);
        outline.split(area, |cells, is_inside| {
            let Some(color) = (if is_inside { on } else { Some(ink.color) }) else {
                return;
            };
            if cells == area {
                paint(color, window);
                return;
            }
            let px = |at: i32| px(at as f32 / pixel);
            let bounds = Bounds::from_corners(
                point(px(cells.left), px(cells.top)),
                point(px(cells.right), px(cells.bottom)),
            );
            window.with_content_mask(Some(ContentMask { bounds }), |window| paint(color, window));
        });
    }

    /// Paints a line of text whose top is at `y`, with `x` in the middle of it.
    fn text(&self, text: &Text, at: Point, ink: Ink, window: &mut Window, cx: &mut App) {
        self.glyphs(text, text.font(&self.family), at, ink, window, cx);
    }

    fn glyphs(
        &self,
        text: &Text,
        font: Font,
        at: Point,
        ink: Ink,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (size, height) = (text.size * self.grown, text.height * self.grown);
        let shape = |color, window: &Window| {
            let run = TextRun {
                len: text.words.len(),
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let (words, size) = (text.words.clone(), px(size as f32));
            window.text_system().shape_line(words, size, &[run], None)
        };
        let mut color = ink.color;
        let mut line = shape(color, window);
        let width = f64::from(line.width());
        let origin = self.middle + point(px((at.x - width / 2.0) as f32), px(at.y as f32));
        let middle = Point::new(at.x, at.y + height / 2.0);
        self.paint(middle, (width, height), ink, window, |wanted, window| {
            if wanted != color {
                // The glyphs are the same and come from the cache.
                line = shape(wanted, window);
                color = wanted;
            }
            let height = px(height as f32);
            if let Err(error) = line.paint(origin, height, TextAlign::Left, None, window, cx) {
                log::debug!("a text of a radial menu was not painted: {error:#}");
            }
        });
    }

    /// Paints an icon around `at`.
    fn mark(&self, mark: &Mark, at: Point, ink: Ink, window: &mut Window, cx: &mut App) {
        let length = mark.length * self.grown;
        let corner = at - Point::new(length / 2.0, length / 2.0);
        match &mark.kind {
            MarkKind::Drawing(path) => {
                let origin = self.middle + point(px(corner.x as f32), px(corner.y as f32));
                let side = px(length as f32);
                let bounds = Bounds::new(origin, size(side, side));
                self.paint(at, (length, length), ink, window, |color, window| {
                    let unit = TransformationMatrix::unit();
                    let painted = window.paint_svg(bounds, path.clone(), None, unit, color, cx);
                    if let Err(error) = painted {
                        log::debug!("an icon of a radial menu was not painted: {error:#}");
                    }
                });
            }
            MarkKind::Emoji(emoji) => {
                let glyph = Text {
                    words: emoji.clone(),
                    weight: FontWeight::NORMAL,
                    size: 0.86 * mark.length,
                    height: mark.length,
                };
                let mut font = glyph.font(&self.family);
                font.fallbacks = Some(emoji_fonts());
                self.glyphs(&glyph, font, Point::new(at.x, corner.y), ink, window, cx);
            }
        }
    }

    /// Paints a small shape with round ends around `at`.
    fn pill(&self, at: Point, (width, height): (f64, f64), ink: Ink, window: &mut Window) {
        let corner = point(
            px((at.x - width / 2.0) as f32),
            px((at.y - height / 2.0) as f32),
        );
        let bounds = Bounds::new(
            self.middle + corner,
            size(px(width as f32), px(height as f32)),
        );
        self.paint(at, (width, height), ink, window, |color, window| {
            window.paint_quad(fill(bounds, color).corner_radii(px((height / 2.0) as f32)));
        });
    }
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

/// Not as the font itself: GPUI refuses one without letters.
fn emoji_fonts() -> FontFallbacks {
    static FONTS: LazyLock<FontFallbacks> =
        LazyLock::new(|| FontFallbacks::from_fonts(vec![EMOJI.to_owned()]));
    FONTS.clone()
}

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
            glyph.text_style().font_fallbacks = Some(emoji_fonts());
            glyph.into_any_element()
        }
    }
}

/// More pages than this are told in numbers.
const MOST_DOTS: usize = 7;

/// How wide a line can be whose far edge is `y` away from the middle of a round `hub`.
fn chord(hub: f64, y: f64, k: f64) -> f64 {
    2.0 * (hub * hub - y * y).max(0.0).sqrt() - 16.0 * k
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
    use crate::theme::color;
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

    fn every_accent() -> impl Iterator<Item = Tokens> {
        let custom = [0xffe600, 0x101010, 0xffffff, 0x7f7f7f].map(Rgb::from_u32);
        (Accent::presets().iter().copied())
            .chain(custom.map(Accent::Custom))
            .map(|accent| Tokens::new(true, accent.palette(true), false, 1.0))
    }

    fn shape(color: Hsla, opacity: f64, landed: f64) -> Shape {
        let mut tint = tint(color);
        tint[3] = opacity;
        let look = stage_of(&Appearance::default(), 8, tint, tint, [tint; MAX_SLOTS]);
        Shape {
            landed,
            ..Shape::tile(0, &look, tint)
        }
    }

    #[test]
    fn what_is_on_the_highlight_can_be_read() {
        for tokens in every_accent() {
            for color in [tokens.text, tokens.text_secondary, tokens.text_tertiary] {
                let ink = Ink {
                    color,
                    on: Some(tokens.on_accent),
                    ground: tokens.panel,
                };
                // The circle as well as the tile, and everything between.
                for landed in [0.0, 0.3, 1.0] {
                    let on = ink.on(&shape(tokens.accent, 1.0, landed)).unwrap();
                    let contrast = to_rgb(on).contrast(to_rgb(tokens.accent));
                    assert!(contrast >= READABLE, "{contrast}");
                }
                // A tile that fades in never swallows its name.
                for step in 0..=20 {
                    let opacity = f64::from(step) / 20.0;
                    let on = ink.on(&shape(tokens.accent, opacity, 1.0)).unwrap();
                    let ground = to_rgb(tokens.panel).mix(to_rgb(tokens.accent), opacity);
                    let contrast = to_rgb(on).contrast(ground);
                    assert!(contrast >= 4.0, "{opacity} {contrast}");
                }
            }
        }
    }

    #[test]
    fn the_cursor_is_seen_where_nothing_can_be_picked() {
        for (tokens, accent) in every_accent().zip(Accent::presets()) {
            let dot = to_rgb(blocked(tint(tokens.accent), &tokens));
            for tile in [tokens.raised.opacity(0.5), tokens.raised.opacity(0.3)] {
                let contrast = dot.contrast(on(tile, to_rgb(tokens.panel)));
                assert!(contrast >= 3.0, "{accent} {contrast}");
            }
            assert_ne!(dot, to_rgb(tokens.accent));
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
