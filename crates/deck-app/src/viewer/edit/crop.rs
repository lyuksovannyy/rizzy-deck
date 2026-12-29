//! Choosing what is left of a picture. The whole picture is on the stage meanwhile, and what goes is dimmed.

use super::super::ViewerView;
use super::super::picture::{Pair, Place, Placement};
use crate::pages::recorder::geometry::{Handle, Rect, SnapLines, moved, resized};
use crate::theme::ActiveTokens as _;
use crate::ui::History;
use deck_media::edit::{Geometry, PictureEdit};
use deck_media::levels::Area;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How near the pointer has to be to a handle, in pixels of the window.
const NEAR: f32 = 14.0;
/// How near an edge has to be to the middle or the edge of the picture to go there.
const SNAP: f32 = 6.0;
/// The side of a handle.
const HANDLE: f32 = 10.0;
/// What is free around the picture, so that all handles can be reached: at the sides, and below, where the bar is.
pub(in super::super) const ROOM: (f32, f32) = (24.0, 72.0);

/// Which shape the crop keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Free,
    /// That of the picture.
    Original,
    Ratio(u8, u8),
}

impl Shape {
    pub const ALL: [Self; 6] = [
        Self::Free,
        Self::Original,
        Self::Ratio(1, 1),
        Self::Ratio(4, 3),
        Self::Ratio(16, 9),
        Self::Ratio(9, 16),
    ];

    pub fn title(self) -> SharedString {
        match self {
            Self::Free => "Free".into(),
            Self::Original => "Original".into(),
            Self::Ratio(width, height) => format!("{width}:{height}").into(),
        }
    }

    /// The width for each pixel of the height.
    fn ratio(self, frame: (u32, u32)) -> Option<f32> {
        match self {
            Self::Free => None,
            Self::Original => Some(frame.0 as f32 / frame.1 as f32),
            Self::Ratio(width, height) => Some(f32::from(width) / f32::from(height)),
        }
    }

    /// The same after the picture was turned.
    fn turned(self) -> Self {
        match self {
            Self::Ratio(width, height) if Self::ALL.contains(&Self::Ratio(height, width)) => {
                Self::Ratio(height, width)
            }
            Self::Ratio(..) => Self::Free,
            shape => shape,
        }
    }
}

/// What the pointer has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grip {
    /// All of it.
    Move,
    Handle(Handle),
}

struct Drag {
    grip: Grip,
    /// What was chosen before.
    start: Area,
    /// Where the pointer was, on the stage.
    from: Pair,
    /// Whether it is a step of its own already.
    has_moved: bool,
}

/// A crop that is being chosen.
pub struct Cropping {
    /// The edit as it is seen. The one outside stays as it is until this one is applied.
    pub edit: PictureEdit,
    pub history: History<PictureEdit>,
    /// It as it was before it was straightened, so that turning it back brings back the corners.
    pub level: Geometry,
    pub shape: Shape,
    drag: Option<Drag>,
}

fn rect_of(area: Area) -> Rect {
    let [x, y, width, height] = [area.x, area.y, area.width, area.height].map(|it| it as f32);
    Rect::new(x, y, width, height)
}

/// In whole pixels, and inside of a picture of this size.
fn area_of(rect: Rect, frame: (u32, u32)) -> Area {
    let side = |start: f32, length: f32, whole: u32| {
        // What is below zero becomes zero.
        let from = (start.round() as u32).min(whole.saturating_sub(1));
        let to = ((start + length).round() as u32).clamp(from + 1, whole.max(from + 1));
        (from, to - from)
    };
    let (x, width) = side(rect.x, rect.width, frame.0);
    let (y, height) = side(rect.y, rect.height, frame.1);
    Area {
        x,
        y,
        width,
        height,
    }
}

/// The largest part of this shape around the same middle, as far as there is room.
fn largest(ratio: f32, around: Area, frame: (u32, u32)) -> Area {
    let whole = (frame.0 as f32, frame.1 as f32);
    let width = whole.0.min(whole.1 * ratio).max(1.0);
    let height = (width / ratio).clamp(1.0, whole.1);
    let around = rect_of(around);
    let start = |start: f32, length: f32, new: f32, whole: f32| {
        (start + length / 2.0 - new / 2.0).clamp(0.0, whole - new)
    };
    let x = start(around.x, around.width, width, whole.0);
    let y = start(around.y, around.height, height, whole.1);
    area_of(Rect::new(x, y, width, height), frame)
}

/// The part after the pointer has gone this far with it. `reach` is how near a line has to be to pull it in.
fn dragged(
    start: Area,
    grip: Grip,
    by: (f32, f32),
    frame: (u32, u32),
    ratio: Option<f32>,
    reach: f32,
) -> Area {
    let whole = (frame.0 as f32, frame.1 as f32);
    let (lines, start) = (SnapLines::new(whole, []), rect_of(start));
    let handle = match grip {
        Grip::Move => {
            let (mut rect, _) = moved(start, by, &lines, reach);
            rect.x = rect.x.clamp(0.0, whole.0 - rect.width);
            rect.y = rect.y.clamp(0.0, whole.1 - rect.height);
            return area_of(rect, frame);
        }
        Grip::Handle(handle) => handle,
    };
    let (mut rect, _) = resized(start, handle, by, ratio.is_some(), &lines, reach);
    if let Some(ratio) = ratio {
        // From the corner that stays, as far as there is something in both directions.
        let room = |side: i8, start: f32, length: f32, whole: f32| match side > 0 {
            true => whole - start,
            false => start + length,
        };
        let across = room(handle.x, start.x, start.width, whole.0);
        let down = room(handle.y, start.y, start.height, whole.1);
        rect.width = rect.width.min(across).min(down * ratio).max(1.0);
        rect.height = (rect.width / ratio).max(1.0);
        if handle.x < 0 {
            rect.x = start.x + start.width - rect.width;
        }
        if handle.y < 0 {
            rect.y = start.y + start.height - rect.height;
        }
    }
    area_of(rect.within(Rect::new(0.0, 0.0, whole.0, whole.1)), frame)
}

/// One of the four numbers of a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    X,
    Y,
    Width,
    Height,
}

/// The part after a number was typed.
fn typed(area: Area, number: Number, value: u32, frame: (u32, u32), ratio: Option<f32>) -> Area {
    let mut area = area;
    match number {
        Number::X => area.x = value.min(frame.0 - area.width),
        Number::Y => area.y = value.min(frame.1 - area.height),
        Number::Width | Number::Height => {
            let most = (frame.0 - area.x, frame.1 - area.y);
            let ratio = ratio.unwrap_or(0.0);
            let is_width = number == Number::Width;
            if ratio == 0.0 {
                match is_width {
                    true => area.width = value.clamp(1, most.0),
                    false => area.height = value.clamp(1, most.1),
                }
            } else {
                let width = match is_width {
                    true => value as f32,
                    false => value as f32 * ratio,
                };
                let width = width.min(most.0 as f32).min(most.1 as f32 * ratio);
                area.width = (width.round() as u32).clamp(1, most.0);
                area.height = ((width / ratio).round() as u32).clamp(1, most.1);
            }
        }
    }
    area
}

impl Cropping {
    fn new(edit: PictureEdit) -> Self {
        Self {
            level: edit.geometry,
            edit,
            history: History::default(),
            shape: Shape::Free,
            drag: None,
        }
    }

    /// Whether the pointer has it.
    pub fn is_dragged(&self) -> bool {
        self.drag.is_some()
    }

    /// As near to `wanted` as there is something of the picture in every corner, on the way from `start`.
    fn reached(&self, size: (u32, u32), way: impl Fn(f32) -> Area) -> Area {
        let fits = |area: Area| {
            let mut geometry = self.edit.geometry;
            geometry.crop = Some(area);
            geometry.area(size) == area
        };
        let whole = way(1.0);
        if self.edit.geometry.straighten == 0.0 || fits(whole) {
            return whole;
        }
        let (mut least, mut most) = (0.0, 1.0);
        for _ in 0..12 {
            let middle = f32::midpoint(least, most);
            match fits(way(middle)) {
                true => least = middle,
                false => most = middle,
            }
        }
        way(least)
    }
}

impl ViewerView {
    pub fn is_cropping(&self) -> bool {
        self.cropping().is_some()
    }

    fn cropping(&self) -> Option<&Cropping> {
        self.editing.as_ref()?.cropping.as_ref()
    }

    pub(super) fn begin_crop(&mut self, cx: &mut Context<Self>) {
        if let Some(editing) = &mut self.editing {
            editing.cropping = Some(Cropping::new(editing.edit.clone()));
            editing.is_comparing = false;
            editing.is_new = true;
            // All of it has to be seen.
            self.placement = Placement::default();
            cx.notify();
        }
    }

    /// Ends choosing. What was chosen is one step.
    pub(super) fn finish_crop(&mut self, is_applied: bool, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        let Some(cropping) = editing.cropping.take() else {
            return;
        };
        editing.is_new = true;
        self.placement = Placement::default();
        self.dragged = None;
        if is_applied {
            self.change("", cx, |edit, _| *edit = cropping.edit);
        } else {
            // What was not wanted may be written down already.
            self.keep_soon(cx);
        }
        cx.notify();
    }

    /// The crop goes on from what is there now.
    pub(super) fn reshaped(&mut self, is_turned: bool) {
        let editing = self.editing.as_mut();
        if let Some(cropping) = editing.and_then(|editing| editing.cropping.as_mut()) {
            cropping.level = cropping.edit.geometry;
            if is_turned {
                cropping.shape = cropping.shape.turned();
            }
        }
    }

    pub(super) fn set_shape(&mut self, shape: Shape, cx: &mut Context<Self>) {
        let editing = self.editing.as_mut();
        let Some(cropping) = editing.and_then(|editing| editing.cropping.as_mut()) else {
            return;
        };
        cropping.shape = shape;
        self.change("", cx, |edit, size| {
            let frame = edit.geometry.frame(size);
            if let Some(ratio) = shape.ratio(frame) {
                let now = edit.geometry.area(size);
                edit.geometry
                    .set_crop(Some(largest(ratio, now, frame)), size);
            }
        });
        self.reshaped(false);
        self.renew_fields();
        cx.notify();
    }

    pub(super) fn type_crop(&mut self, number: Number, value: f64, cx: &mut Context<Self>) {
        let Some(shape) = self.cropping().map(|cropping| cropping.shape) else {
            return;
        };
        self.change(&format!("crop {number:?}"), cx, |edit, size| {
            let frame = edit.geometry.frame(size);
            let area = edit.geometry.area(size);
            // Whole numbers that are not below zero come from the field.
            let area = typed(area, number, value as u32, frame, shape.ratio(frame));
            edit.geometry.set_crop(Some(area), size);
        });
        self.reshaped(false);
    }

    pub(super) fn straighten(&mut self, degrees: f32, kind: &str, cx: &mut Context<Self>) {
        let Some(level) = self.cropping().map(|cropping| cropping.level) else {
            return;
        };
        self.change(kind, cx, |edit, size| {
            edit.geometry = level;
            edit.geometry.set_straighten(degrees, size);
        });
    }

    /// Where the picture and its crop are, on the stage and in pixels of the screen.
    fn crop_on_stage(&self) -> Option<(Place, Rect, f32)> {
        let editing = self.editing.as_ref()?;
        let geometry = editing.cropping.as_ref()?.edit.geometry;
        let frame = geometry.frame(editing.size());
        let frame = (frame.0 as f32, frame.1 as f32);
        let place = self.placement.place(frame, self.room());
        let scale = place.width / frame.0;
        let area = rect_of(geometry.area(editing.size()));
        let on_stage = Rect::new(
            place.left + area.x * scale,
            place.top + area.y * scale,
            area.width * scale,
            area.height * scale,
        );
        Some((place, on_stage, scale))
    }

    /// The handles there are. With a shape only the corners keep it.
    fn handles(&self) -> impl Iterator<Item = Handle> + use<> {
        let is_free = self.cropping().is_some_and(|it| it.shape == Shape::Free);
        let all = Handle::ALL.into_iter();
        all.filter(move |handle| is_free || handle.is_corner())
    }

    /// Takes hold of the crop, or of one of its handles. False if there is nothing of it here.
    pub(in super::super) fn grab_crop(&mut self, at: Point<Pixels>) -> bool {
        let Some((_, rect, _)) = self.crop_on_stage() else {
            return false;
        };
        let from = self.on_stage(at);
        let near = NEAR * self.scale_factor;
        let far = |handle: &Handle| {
            let place = handle.on(rect);
            (place.0 - from.0).hypot(place.1 - from.1)
        };
        let handle = self.handles().min_by(|a, b| far(a).total_cmp(&far(b)));
        let grip = match handle.filter(|handle| far(handle) <= near) {
            Some(handle) => Grip::Handle(handle),
            None if rect.contains(from.0, from.1) => Grip::Move,
            None => return false,
        };
        let Some(editing) = &mut self.editing else {
            return false;
        };
        let size = editing.size();
        let Some(cropping) = &mut editing.cropping else {
            return false;
        };
        cropping.drag = Some(Drag {
            grip,
            start: cropping.edit.geometry.area(size),
            from,
            has_moved: false,
        });
        true
    }

    /// Follows the pointer. With Alt nothing is pulled in. False if it has nothing.
    pub(in super::super) fn drag_crop(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((.., scale)) = self.crop_on_stage() else {
            return false;
        };
        let to = self.on_stage(event.position);
        let reach = SNAP * self.scale_factor / scale;
        let Some(editing) = &mut self.editing else {
            return false;
        };
        let size = editing.size();
        let Some(cropping) = &mut editing.cropping else {
            return false;
        };
        let Some(drag) = &cropping.drag else {
            return false;
        };
        // It may have been let go of outside of the window.
        if event.pressed_button != Some(MouseButton::Left) {
            cropping.drag = None;
            return true;
        }
        let by = ((to.0 - drag.from.0) / scale, (to.1 - drag.from.1) / scale);
        let (grip, start) = (drag.grip, drag.start);
        let frame = cropping.edit.geometry.frame(size);
        let ratio = cropping.shape.ratio(frame);
        let reach = if event.modifiers.alt { 0.0 } else { reach };
        let area = cropping.reached(size, |share| {
            let by = (by.0 * share, by.1 * share);
            dragged(start, grip, by, frame, ratio, reach)
        });
        if area == cropping.edit.geometry.area(size) {
            return true;
        }
        if drag.has_moved {
            // The step is there since it began to move.
            cropping.edit.geometry.set_crop(Some(area), size);
            self.keep_soon(cx);
        } else {
            if let Some(drag) = &mut cropping.drag {
                drag.has_moved = true;
            }
            self.change("", cx, |edit, size| {
                edit.geometry.set_crop(Some(area), size);
            });
        }
        self.reshaped(false);
        self.renew_fields();
        true
    }

    pub(in super::super) fn drop_crop(&mut self) {
        let editing = self.editing.as_mut();
        if let Some(cropping) = editing.and_then(|editing| editing.cropping.as_mut()) {
            cropping.drag = None;
        }
    }

    fn renew_fields(&mut self) {
        if let Some(editing) = &mut self.editing {
            editing.is_new = true;
        }
    }

    /// What is above the picture while the crop is chosen.
    pub(in super::super) fn render_crop(&self, cx: &App) -> Option<AnyElement> {
        let (place, rect, _) = self.crop_on_stage()?;
        let tokens = cx.tokens();
        let shade = tokens.window.opacity(0.65);
        let one = |length: f32| px(length / self.scale_factor);
        let part = |x: f32, y: f32, width: f32, height: f32| {
            let part = div().absolute().left(one(x)).top(one(y));
            part.w(one(width.max(0.0))).h(one(height.max(0.0)))
        };
        let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
        let (end, foot) = (place.left + place.width, place.top + place.height);
        let shades = [
            part(place.left, place.top, place.width, rect.y - place.top),
            part(place.left, bottom, place.width, foot - bottom),
            part(place.left, rect.y, rect.x - place.left, rect.height),
            part(right, rect.y, end - right, rect.height),
        ];
        let is_dragged = self.cropping().is_some_and(Cropping::is_dragged);
        let thirds = is_dragged.then(|| {
            let line = tokens.text.opacity(0.4);
            [1.0, 2.0].into_iter().flat_map(move |at| {
                let (x, y) = (rect.width * at / 3.0, rect.height * at / 3.0);
                [
                    part(rect.x + x, rect.y, 0.0, rect.height)
                        .w(px(1.0))
                        .bg(line),
                    part(rect.x, rect.y + y, rect.width, 0.0)
                        .h(px(1.0))
                        .bg(line),
                ]
            })
        });
        let handles = self.handles().map(|handle| {
            let (x, y) = handle.on(rect);
            let cursor = match (handle.x * handle.y, handle.x) {
                (1, _) => CursorStyle::ResizeUpLeftDownRight,
                (-1, _) => CursorStyle::ResizeUpRightDownLeft,
                (_, 0) => CursorStyle::ResizeUpDown,
                _ => CursorStyle::ResizeLeftRight,
            };
            div()
                .id(("crop-handle", (handle.x * 3 + handle.y + 4) as usize))
                .test_support()
                .absolute()
                .left(one(x) - px(HANDLE / 2.0))
                .top(one(y) - px(HANDLE / 2.0))
                .size(px(HANDLE))
                .rounded(px(2.0))
                .border_1()
                .border_color(tokens.window)
                .bg(tokens.accent)
                .cursor(cursor)
        });
        let border = part(rect.x, rect.y, rect.width, rect.height)
            .id("crop")
            .role(Role::Group)
            .aria_label("What is left of the picture")
            .test_support()
            .border_1()
            .border_color(tokens.accent)
            .cursor_move();
        let layer = div()
            .absolute()
            .top(px(ROOM.0))
            .left(px(ROOM.0))
            .right(px(ROOM.0))
            .bottom(px(ROOM.1))
            .children(shades.map(|part| part.bg(shade)))
            .child(border)
            .when_some(thirds, |this, thirds| this.children(thirds))
            .children(handles);
        Some(layer.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    const FRAME: (u32, u32) = (400, 300);

    fn area(x: u32, y: u32, width: u32, height: u32) -> Area {
        Area {
            x,
            y,
            width,
            height,
        }
    }

    fn corner(x: i8, y: i8) -> Grip {
        Grip::Handle(Handle { x, y })
    }

    #[test]
    fn it_stays_in_the_picture() {
        let start = area(100, 100, 100, 50);
        let drag = |grip, by| dragged(start, grip, by, FRAME, None, 0.0);
        assert_eq!(drag(Grip::Move, (10.0, -20.0)), area(110, 80, 100, 50));
        assert_eq!(drag(Grip::Move, (1e6, 1e6)), area(300, 250, 100, 50));
        assert_eq!(drag(corner(1, 1), (1e6, 10.0)), area(100, 100, 300, 60));
        assert_eq!(drag(corner(-1, 0), (-1e6, 99.0)), area(0, 100, 200, 50));
    }

    #[test]
    fn a_shape_is_kept_wherever_it_ends() {
        let start = area(100, 100, 160, 90);
        for grip in [corner(1, 1), corner(-1, 1), corner(1, -1), corner(-1, -1)] {
            for by in [(500.0, 7.0), (-500.0, 0.0), (20.0, 300.0), (0.0, -300.0)] {
                let new = dragged(start, grip, by, FRAME, Some(16.0 / 9.0), 0.0);
                assert!(new.x + new.width <= 400 && new.y + new.height <= 300);
                let ratio = new.width as f32 / new.height as f32;
                assert!((ratio - 16.0 / 9.0).abs() < 0.12, "{new:?}");
            }
        }
        assert_eq!(largest(1.0, start, FRAME), area(30, 0, 300, 300));
        assert_eq!(largest(4.0, area(0, 0, 9, 9), FRAME), area(0, 0, 400, 100));
    }

    #[test]
    fn numbers_stay_within_what_there_is() {
        let start = area(100, 100, 160, 90);
        let number = |number, value| typed(start, number, value, FRAME, None);
        assert_eq!(number(Number::X, 999), area(240, 100, 160, 90));
        assert_eq!(number(Number::Width, 999), area(100, 100, 300, 90));
        assert_eq!(number(Number::Height, 0), area(100, 100, 160, 1));
        let shaped = typed(start, Number::Width, 999, FRAME, Some(1.0));
        assert_eq!(shaped, area(100, 100, 200, 200));
        let shaped = typed(start, Number::Height, 50, FRAME, Some(2.0));
        assert_eq!(shaped, area(100, 100, 100, 50));
    }

    #[test]
    fn a_shape_goes_with_a_turn() {
        assert_eq!(Shape::Ratio(16, 9).turned(), Shape::Ratio(9, 16));
        assert_eq!(Shape::Ratio(4, 3).turned(), Shape::Free);
        assert_eq!(Shape::Ratio(1, 1).turned(), Shape::Ratio(1, 1));
        assert_eq!(Shape::Original.turned(), Shape::Original);
    }

    #[test]
    fn a_straightened_picture_has_something_in_every_corner() {
        let mut edit = PictureEdit::default();
        edit.geometry
            .set_crop(Some(area(150, 100, 100, 100)), FRAME);
        edit.geometry.set_straighten(20.0, FRAME);
        let start = edit.geometry.area(FRAME);
        let cropping = Cropping::new(edit.clone());
        let grip = corner(1, 1);
        let new = cropping.reached(FRAME, |share| {
            let by = (500.0 * share, 500.0 * share);
            dragged(start, grip, by, FRAME, None, 0.0)
        });
        assert_eq!((new.x, new.y), (start.x, start.y), "the other corner stays");
        assert!(new.width > start.width && new.height > start.height);
        edit.geometry.set_crop(Some(new), FRAME);
        assert_eq!(edit.geometry.area(FRAME), new);
    }
}
