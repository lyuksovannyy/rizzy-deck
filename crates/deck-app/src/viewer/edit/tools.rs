//! Drawing on a picture and covering parts of it, with the mouse and with keys.
//!
//! Everything the pointer does is counted on the stage, where a line that is level looks level however the picture was
//! turned. What is kept is in pixels of the upright original: [`Affine`] leads from one to the other.

use super::super::ViewerView;
use super::super::menu::Act;
use super::super::picture::Pair;
use super::{EditAct, Editing};
use crate::pages::recorder::geometry::{Guides, Handle, Rect, SnapLines, moved, resized};
use crate::theme::ActiveTokens as _;
use deck_core::color::Rgb;
use deck_media::edit::{
    Affine, Cover, Fill, Frame, LEAST_LETTERS, Mark, PictureEdit, Shape, Words,
};
use deck_media::levels::Area;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::*;
use std::collections::HashMap;

/// How near the pointer has to be to a handle, in pixels of the window.
const NEAR: f32 = 10.0;
/// The same for a line, on each side of it.
const NEAR_LINE: f32 = 5.0;
/// How near something has to be to a line to go there.
const SNAP: f32 = 6.0;
/// How far the pointer goes before a press is a drag.
const SHAKE: f32 = 3.0;
/// The side of a handle.
const HANDLE: f32 = 10.0;
/// How far a copy is beside what it is a copy of, on the stage.
const BESIDE: f32 = 16.0;
/// The least way between two places of the pen, in pixels of the window.
const PEN_STEP: f32 = 2.0;

/// What a drag on the picture does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// Takes hold of what is there, or moves the picture.
    Select,
    Arrow,
    Text,
    Rectangle,
    Ellipse,
    Line,
    Pen,
    Cover,
}

impl Tool {
    pub const ALL: [Self; 8] = [
        Self::Select,
        Self::Arrow,
        Self::Text,
        Self::Rectangle,
        Self::Ellipse,
        Self::Line,
        Self::Pen,
        Self::Cover,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Arrow => "Arrow",
            Self::Text => "Text",
            Self::Rectangle => "Rectangle",
            Self::Ellipse => "Ellipse",
            Self::Line => "Line",
            Self::Pen => "Pen",
            Self::Cover => "Cover",
        }
    }

    pub const fn sign(self) -> &'static str {
        match self {
            Self::Select => "mouse-pointer-2",
            Self::Arrow => "move-up-right",
            Self::Text => "type",
            Self::Rectangle => "rectangle-horizontal",
            Self::Ellipse => "circle",
            Self::Line => "slash",
            Self::Pen => "pencil",
            Self::Cover => "eye-off",
        }
    }

    /// Whether it stays for the next one. The others are done after one, which is chosen then.
    const fn stays(self) -> bool {
        matches!(self, Self::Select | Self::Pen | Self::Cover)
    }
}

/// Something on the picture, by its place in the edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chosen {
    Mark(usize),
    Cover(usize),
}

/// What is done with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkAct {
    /// Goes to the field with the words of a text.
    Type,
    Duplicate,
    /// Puts it above all others.
    ToFront,
    ToBack,
    Delete,
}

/// The same as [`Chosen`], as it was when the pointer took hold of it.
#[derive(Debug, Clone)]
enum Thing {
    Mark(Mark),
    Cover(Cover),
}

/// What the pointer has of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grip {
    /// All of it.
    Move,
    Handle(Handle),
    /// The start of a line, or its end.
    End(bool),
}

struct Drag {
    /// Where the pointer was, on the stage.
    from: Pair,
    /// What it takes, or `None` for something new.
    holds: Option<(Chosen, Thing, Grip)>,
    lines: SnapLines,
    guides: Guides,
    /// Whether it is a step of its own already.
    has_moved: bool,
}

/// What belongs to marks and covers while a picture is edited.
pub struct Marking {
    pub tool: Tool,
    pub chosen: Option<Chosen>,
    /// The color of the next mark, and of the next cover.
    pub color: Rgb,
    pub cover: Rgb,
    /// What is within the next rectangle or ellipse: nothing, unless the user chose it.
    pub fill: Option<Fill>,
    /// How wide the lines of the next one are, and how large its letters.
    pub width: f32,
    pub letters: f32,
    pub is_bold: bool,
    /// The field with the words gets the keyboard as soon as it is there.
    pub wants_typing: bool,
    drag: Option<Drag>,
    /// How much room each text takes, for letters of one pixel. Whoever draws them finds out.
    pub rooms: HashMap<(String, bool), Pair>,
}

/// A box on the stage. It is turned by less than an eighth, so that its handles are where they are looked for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Boxed {
    center: Pair,
    size: Pair,
    /// Clockwise, in degrees.
    angle: f32,
}

fn turned((x, y): Pair, degrees: f32) -> Pair {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (x * cos - y * sin, x * sin + y * cos)
}

fn between(from: Pair, to: Pair) -> Pair {
    (to.0 - from.0, to.1 - from.1)
}

fn degrees((x, y): Pair) -> f32 {
    y.atan2(x).to_degrees()
}

impl Boxed {
    fn of(rect: Rect) -> Self {
        Self {
            center: (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0),
            size: (rect.width, rect.height),
            angle: 0.0,
        }
    }

    /// Between two places, with level sides.
    fn from_to(from: Pair, to: Pair, is_square: bool) -> Self {
        let mut way = between(from, to);
        if is_square {
            let side = way.0.abs().max(way.1.abs());
            way = (side.copysign(way.0), side.copysign(way.1));
        }
        Self {
            center: (from.0 + way.0 / 2.0, from.1 + way.1 / 2.0),
            size: (way.0.abs(), way.1.abs()),
            angle: 0.0,
        }
    }

    /// Where a box of the original is on the stage.
    fn on_stage(frame: &Frame, places: &Affine) -> Self {
        let across = places.along(turned((1.0, 0.0), frame.tilt));
        let down = places.along(turned((0.0, 1.0), frame.tilt));
        let mut size = (
            frame.size.0 * across.0.hypot(across.1),
            frame.size.1 * down.0.hypot(down.1),
        );
        let angle = degrees(across);
        let quarters = (angle / 90.0).round();
        if quarters as i32 % 2 != 0 {
            size = (size.1, size.0);
        }
        // So that a level one has level sides, whatever is lost in the numbers.
        let angle = angle - quarters * 90.0;
        Self {
            center: places.at(frame.center),
            size,
            angle: if angle.abs() < 0.01 { 0.0 } else { angle },
        }
    }

    /// The way back. `back` leads from the stage to the original.
    fn frame(&self, back: &Affine) -> Frame {
        let across = back.along(turned((1.0, 0.0), self.angle));
        let down = back.along(turned((0.0, 1.0), self.angle));
        Frame {
            center: back.at(self.center),
            size: (
                self.size.0 * across.0.hypot(across.1),
                self.size.1 * down.0.hypot(down.1),
            ),
            tilt: degrees(across),
        }
    }

    /// As if it was level.
    fn rect(&self) -> Rect {
        Rect::new(
            self.center.0 - self.size.0 / 2.0,
            self.center.1 - self.size.1 / 2.0,
            self.size.0,
            self.size.1,
        )
    }

    /// Where a place of the level box is.
    fn place(&self, (x, y): Pair) -> Pair {
        let (x, y) = turned((x - self.center.0, y - self.center.1), self.angle);
        (self.center.0 + x, self.center.1 + y)
    }

    fn corners(&self) -> [Pair; 4] {
        let corners = [(-1, -1), (1, -1), (1, 1), (-1, 1)];
        corners.map(|(x, y)| self.place(Handle { x, y }.on(self.rect())))
    }

    /// The level box around it.
    fn around(&self) -> Rect {
        around(&self.corners()).unwrap_or(self.rect())
    }

    fn has(&self, at: Pair) -> bool {
        let (x, y) = turned(between(self.center, at), -self.angle);
        x.abs() <= self.size.0 / 2.0 && y.abs() <= self.size.1 / 2.0
    }

    /// It after a handle went this far.
    fn resized(
        &self,
        handle: Handle,
        by: Pair,
        keeps_shape: bool,
        lines: &SnapLines,
        reach: f32,
    ) -> (Self, Guides) {
        // Only a level one has sides that can be on such a line.
        let reach = if self.angle == 0.0 { reach } else { 0.0 };
        let by = turned(by, -self.angle);
        let (rect, guides) = resized(self.rect(), handle, by, keeps_shape, lines, reach);
        let new = Self::of(rect);
        let new = Self {
            center: self.place(new.center),
            angle: self.angle,
            ..new
        };
        (new, guides)
    }
}

/// The box around these places.
fn around(places: &[Pair]) -> Option<Rect> {
    let first = *places.first()?;
    let start = (first, first);
    let (least, most) = places.iter().fold(start, |(least, most), (x, y)| {
        (
            (least.0.min(*x), least.1.min(*y)),
            (most.0.max(*x), most.1.max(*y)),
        )
    });
    let (width, height) = between(least, most);
    Some(Rect::new(least.0, least.1, width, height))
}

/// The area of whole pixels around a box of the original, as far as there is something of it.
fn area_of(frame: &Frame, size: (u32, u32)) -> Option<Area> {
    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let rect = around(&corners.map(|corner| frame.at(corner)))?;
    let side = |start: f32, length: f32, whole: u32| {
        // One that ends at a pixel does not get the next one, whatever is lost in the numbers.
        const ALMOST: f32 = 0.02;
        // What is below zero becomes zero.
        let from = ((start + ALMOST).floor() as u32).min(whole);
        let to = ((start + length - ALMOST).ceil() as u32).min(whole);
        (to > from).then_some((from, to - from))
    };
    let (x, width) = side(rect.x, rect.width, size.0)?;
    let (y, height) = side(rect.y, rect.height, size.1)?;
    Some(Area {
        x,
        y,
        width,
        height,
    })
}

fn frame_of(area: Area) -> Frame {
    let [x, y, width, height] = [area.x, area.y, area.width, area.height].map(|it| it as f32);
    Frame {
        center: (x + width / 2.0, y + height / 2.0),
        size: (width, height),
        tilt: 0.0,
    }
}

/// An area of the same size, this far away. It stays in the picture.
fn shifted(area: Area, by: Pair, size: (u32, u32)) -> Area {
    let side = |start: u32, length: u32, by: f32, whole: u32| {
        // What is below zero becomes zero.
        ((start as f32 + by).round() as u32).min(whole.saturating_sub(length))
    };
    Area {
        x: side(area.x, area.width, by.0, size.0),
        y: side(area.y, area.height, by.1, size.1),
        ..area
    }
}

/// The end of a line that goes in one of eight directions.
fn straight(from: Pair, to: Pair) -> Pair {
    let way = between(from, to);
    let angle = (degrees(way) / 45.0).round() * 45.0;
    let along = turned((1.0, 0.0), angle);
    let length = way.0 * along.0 + way.1 * along.1;
    (from.0 + along.0 * length, from.1 + along.1 * length)
}

impl Marking {
    /// For a picture of this size, on which lines and letters are neither too thin nor too large.
    pub fn new((width, height): (u32, u32)) -> Self {
        let middle = f32::midpoint(width as f32, height as f32);
        let whole = |size: f32, least: f32| size.round().max(least);
        Self {
            tool: Tool::Select,
            chosen: None,
            color: super::marks::colors()[0].1,
            cover: Rgb::BLACK,
            fill: None,
            width: whole(middle / 200.0, 2.0),
            letters: whole(middle / 20.0, 12.0),
            is_bold: true,
            wants_typing: false,
            drag: None,
            rooms: HashMap::new(),
        }
    }

    /// Remembers how much room these texts take, and forgets those that are not there any more.
    pub fn keep_rooms(&mut self, rooms: Vec<((String, bool), Pair)>, edit: &PictureEdit) {
        self.rooms.extend(rooms);
        self.rooms.retain(|(text, is_bold), _| {
            let mut marks = edit.marks.iter();
            marks.any(|mark| match &mark.shape {
                Shape::Text(words) => words.text == *text && words.bold == *is_bold,
                _ => false,
            })
        });
    }

    fn room_of(&self, words: &Words) -> Option<Pair> {
        let room = self.rooms.get(&(words.text.clone(), words.bold))?;
        Some((room.0 * words.height, room.1 * words.height))
    }
}

/// What is at this place, if there is something.
fn thing_of(edit: &PictureEdit, chosen: Chosen) -> Option<Thing> {
    match chosen {
        Chosen::Mark(at) => edit.marks.get(at).cloned().map(Thing::Mark),
        Chosen::Cover(at) => edit.covers.get(at).copied().map(Thing::Cover),
    }
}

impl Editing {
    /// What is chosen, if it is still there.
    pub fn chosen(&self) -> Option<Chosen> {
        let chosen = self.marking.chosen.filter(|_| self.cropping.is_none())?;
        thing_of(&self.edit, chosen).map(|_| chosen)
    }

    pub fn chosen_mark(&self) -> Option<&Mark> {
        match self.chosen()? {
            Chosen::Mark(at) => self.edit.marks.get(at),
            Chosen::Cover(_) => None,
        }
    }

    pub fn chosen_words(&self) -> Option<&Words> {
        match &self.chosen_mark()?.shape {
            Shape::Text(words) => Some(words),
            _ => None,
        }
    }

    /// All there is, the top one first.
    pub fn things(&self) -> Vec<Chosen> {
        let marks = (0..self.edit.marks.len()).rev().map(Chosen::Mark);
        let covers = (0..self.edit.covers.len()).rev().map(Chosen::Cover);
        marks.chain(covers).collect()
    }

    /// The box of something on the stage. Lines have none.
    fn boxed(&self, thing: &Thing, places: &Affine) -> Option<Boxed> {
        let mark = match thing {
            Thing::Cover(cover) => {
                return Some(Boxed::on_stage(&frame_of(cover.area), places));
            }
            Thing::Mark(mark) => mark,
        };
        match &mark.shape {
            Shape::Rectangle(frame) | Shape::Ellipse(frame) => Some(Boxed::on_stage(frame, places)),
            Shape::Pen(all) => {
                let all: Vec<_> = all.iter().map(|place| places.at(*place)).collect();
                around(&all).map(Boxed::of)
            }
            Shape::Text(words) => {
                let (width, height) = self.marking.room_of(words)?;
                let scale = places.scale();
                Some(Boxed {
                    center: places.at(words.center),
                    size: (width * scale, height * scale),
                    angle: 0.0,
                })
            }
            Shape::Line(..) | Shape::Arrow(..) => None,
        }
    }

    /// The level box around something on the stage.
    fn around(&self, thing: &Thing, places: &Affine) -> Option<Rect> {
        if let Thing::Mark(Mark {
            shape: Shape::Line(from, to) | Shape::Arrow(from, to),
            ..
        }) = thing
        {
            return around(&[places.at(*from), places.at(*to)]);
        }
        self.boxed(thing, places).map(|boxed| boxed.around())
    }

    /// Where the handles of something are.
    fn handles(&self, thing: &Thing, places: &Affine) -> Vec<(Grip, Pair)> {
        let mark = match thing {
            Thing::Mark(mark) => Some(&mark.shape),
            Thing::Cover(_) => None,
        };
        match mark {
            Some(Shape::Pen(_)) => return Vec::new(),
            Some(Shape::Line(from, to) | Shape::Arrow(from, to)) => {
                return vec![
                    (Grip::End(false), places.at(*from)),
                    (Grip::End(true), places.at(*to)),
                ];
            }
            _ => {}
        }
        // Letters keep their shape.
        let is_text = matches!(mark, Some(Shape::Text(_)));
        let all = Handle::ALL.into_iter();
        let all = all.filter(|handle| !is_text || handle.is_corner());
        let Some(boxed) = self.boxed(thing, places) else {
            return Vec::new();
        };
        let place = |handle: Handle| boxed.place(handle.on(boxed.rect()));
        all.map(|handle| (Grip::Handle(handle), place(handle)))
            .collect()
    }

    /// The top thing at a place of the stage.
    fn thing_at(&self, at: Pair, places: &Affine, reach: f32) -> Option<Chosen> {
        let own = places.back().at(at);
        let reach = reach / places.scale().max(1e-6);
        let is_there = |chosen: &Chosen| match thing_of(&self.edit, *chosen) {
            Some(Thing::Mark(mark)) => {
                if let Shape::Text(_) = mark.shape {
                    let boxed = self.boxed(&Thing::Mark(mark), places);
                    return boxed.is_some_and(|boxed| boxed.has(at));
                }
                mark.is_at(own, reach, None)
            }
            Some(Thing::Cover(cover)) => frame_of(cover.area).has(own, 0.0),
            None => false,
        };
        self.things().into_iter().find(is_there)
    }

    /// The new mark or cover of a tool, from one place of the stage to another one.
    fn drawn_from_to(
        &self,
        tool: Tool,
        (from, to): (Pair, Pair),
        is_even: bool,
        back: &Affine,
    ) -> Option<Thing> {
        let ends = || {
            let to = if is_even { straight(from, to) } else { to };
            (back.at(from), back.at(to))
        };
        let frame = || Boxed::from_to(from, to, is_even).frame(back);
        let shape = match tool {
            Tool::Arrow => {
                let (from, to) = ends();
                Shape::Arrow(from, to)
            }
            Tool::Line => {
                let (from, to) = ends();
                Shape::Line(from, to)
            }
            Tool::Rectangle => Shape::Rectangle(frame()),
            Tool::Ellipse => Shape::Ellipse(frame()),
            Tool::Cover => {
                return Some(Thing::Cover(Cover {
                    area: area_of(&frame(), self.size())?,
                    color: self.marking.cover,
                }));
            }
            Tool::Pen => Shape::Pen(vec![back.at(from), back.at(to)]),
            Tool::Text => Shape::Text(Words {
                center: back.at(from),
                text: "Text".to_owned(),
                height: self.marking.letters,
                bold: self.marking.is_bold,
            }),
            Tool::Select => return None,
        };
        Some(Thing::Mark(Mark {
            fill: self.marking.fill.filter(|_| shape.has_inside()),
            shape,
            color: self.marking.color,
            width: self.marking.width,
        }))
    }
}

/// The thing after the pointer has gone this far with it.
struct Dragged<'a> {
    editing: &'a Editing,
    places: &'a Affine,
    lines: &'a SnapLines,
    /// How near such a line has to be.
    reach: f32,
    /// Shift is held.
    is_even: bool,
}

impl Dragged<'_> {
    fn thing(&self, start: &Thing, grip: Grip, by: Pair) -> Option<(Thing, Guides)> {
        let back = self.places.back();
        let size = self.editing.size();
        match grip {
            Grip::Move => {
                let rect = self.editing.around(start, self.places)?;
                // In both directions at once, or one of them.
                let by = match self.is_even {
                    true if by.0.abs() >= by.1.abs() => (by.0, 0.0),
                    true => (0.0, by.1),
                    false => by,
                };
                let (new, guides) = moved(rect, by, self.lines, self.reach);
                // What goes to no line goes with the pointer, and not by whole pixels of the screen.
                let way = |new: f32, old: f32, by: f32, guide: Option<f32>| match guide {
                    Some(_) => new - old,
                    None => by,
                };
                let by = (
                    way(new.x, rect.x, by.0, guides.x),
                    way(new.y, rect.y, by.1, guides.y),
                );
                Some((moved_by(start, back.along(by), size), guides))
            }
            Grip::End(is_end) => {
                let Thing::Mark(mark) = start else {
                    return None;
                };
                let mut mark = mark.clone();
                let (Shape::Line(from, to) | Shape::Arrow(from, to)) = &mut mark.shape else {
                    return None;
                };
                let (own, other) = if is_end { (to, from) } else { (from, to) };
                let at = self.places.at(*own);
                let at = (at.0 + by.0, at.1 + by.1);
                let at = match self.is_even {
                    true => straight(self.places.at(*other), at),
                    false => at,
                };
                *own = back.at(at);
                Some((Thing::Mark(mark), Guides::default()))
            }
            Grip::Handle(handle) => {
                let boxed = self.editing.boxed(start, self.places)?;
                let is_text =
                    matches!(start, Thing::Mark(mark) if matches!(mark.shape, Shape::Text(_)));
                let keeps_shape = is_text || self.is_even;
                let (new, guides) = boxed.resized(handle, by, keeps_shape, self.lines, self.reach);
                let mut thing = start.clone();
                match &mut thing {
                    Thing::Cover(cover) => cover.area = area_of(&new.frame(&back), size)?,
                    Thing::Mark(mark) => match &mut mark.shape {
                        Shape::Rectangle(frame) | Shape::Ellipse(frame) => {
                            *frame = new.frame(&back);
                        }
                        Shape::Text(words) => {
                            let share = new.size.1 / boxed.size.1.max(1.0);
                            words.height = (words.height * share).max(LEAST_LETTERS);
                            words.center = back.at(new.center);
                        }
                        _ => return None,
                    },
                }
                Some((thing, guides))
            }
        }
    }
}

/// It this far away, in pixels of the original.
fn moved_by(thing: &Thing, by: Pair, size: (u32, u32)) -> Thing {
    match thing {
        Thing::Mark(mark) => {
            let mut mark = mark.clone();
            mark.move_by(by);
            Thing::Mark(mark)
        }
        Thing::Cover(cover) => Thing::Cover(Cover {
            area: shifted(cover.area, by, size),
            ..*cover
        }),
    }
}

fn put(edit: &mut PictureEdit, chosen: Chosen, thing: Thing) {
    match (chosen, thing) {
        (Chosen::Mark(at), Thing::Mark(mark)) => {
            if let Some(own) = edit.marks.get_mut(at) {
                *own = mark;
            }
        }
        (Chosen::Cover(at), Thing::Cover(cover)) => {
            if let Some(own) = edit.covers.get_mut(at) {
                *own = cover;
            }
        }
        _ => {}
    }
}

/// Changes of this kind are one step for as long as the pointer has something.
const DRAGGED: &str = "dragged";

impl ViewerView {
    pub(in super::super) fn tool(&self) -> Tool {
        let editing = self.editing.as_ref();
        editing.map_or(Tool::Select, |editing| editing.marking.tool)
    }

    /// Whether a drag on the picture draws something.
    pub(in super::super) fn is_drawing(&self) -> bool {
        self.tool() != Tool::Select && !self.is_cropping()
    }

    pub(super) fn take_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.finish_crop(true, cx);
        self.end_step();
        if let Some(editing) = &mut self.editing {
            editing.marking.tool = tool;
            editing.marking.drag = None;
            if tool != Tool::Select {
                editing.marking.chosen = None;
            }
            editing.is_comparing = false;
        }
        cx.notify();
    }

    pub(super) fn choose_thing(&mut self, chosen: Option<Chosen>, cx: &mut Context<Self>) {
        self.end_step();
        if let Some(editing) = &mut self.editing
            && editing.marking.chosen != chosen
        {
            editing.marking.chosen = chosen;
            // The fields are about something else now.
            editing.is_new = true;
        }
        cx.notify();
    }

    /// One step back: the tool, or what is chosen. False if there is neither.
    pub(in super::super) fn let_go_of_marks(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(editing) = self.editing.as_ref() else {
            return false;
        };
        if editing.marking.tool != Tool::Select {
            self.take_tool(Tool::Select, cx);
        } else if editing.chosen().is_some() {
            self.choose_thing(None, cx);
        } else {
            return false;
        }
        true
    }

    /// Where the places of the original are on the stage.
    fn places_on_stage(&self) -> Option<Affine> {
        let editing = self.editing.as_ref()?;
        if editing.cropping.is_some() {
            return None;
        }
        let size = editing.size();
        let geometry = editing.edit.geometry;
        let full = geometry.size(size);
        let full = (full.0 as f32, full.1 as f32);
        let place = self.placement.place(full, self.room());
        let scale = (place.width / full.0, place.height / full.1);
        let places = geometry.places(size, false);
        Some(places.then(scale, (place.left, place.top)))
    }

    /// What can be snapped to: the picture, and everything on it but this.
    fn snap_lines(&self, without: Option<Chosen>, places: &Affine) -> SnapLines {
        let Some(editing) = &self.editing else {
            return SnapLines::default();
        };
        let area = editing.edit.geometry.size(editing.size());
        let full = (area.0 as f32, area.1 as f32);
        let place = self.placement.place(full, self.room());
        let others = editing.things().into_iter();
        let others = others.filter(|other| Some(*other) != without);
        let others = others.filter_map(|other| {
            let rect = editing.around(&thing_of(&editing.edit, other)?, places)?;
            // They are moved to where the picture is below.
            Some(Rect::new(
                rect.x - place.left,
                rect.y - place.top,
                rect.width,
                rect.height,
            ))
        });
        let mut lines = SnapLines::new((place.width, place.height), others);
        lines.x.iter_mut().for_each(|x| *x += place.left);
        lines.y.iter_mut().for_each(|y| *y += place.top);
        lines
    }

    /// Chooses what is at this place of the window.
    pub(in super::super) fn choose_at(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(places) = self.places_on_stage() else {
            return;
        };
        let (at, reach) = (self.on_stage(at), NEAR_LINE * self.scale_factor);
        let Some(editing) = &self.editing else {
            return;
        };
        // What is chosen has all of its box.
        let chosen = editing.chosen().filter(|chosen| {
            let thing = thing_of(&editing.edit, *chosen);
            let boxed = thing.and_then(|thing| editing.boxed(&thing, &places));
            boxed.is_some_and(|boxed| boxed.has(at))
        });
        let chosen = chosen.or_else(|| editing.thing_at(at, &places, reach));
        self.choose_thing(chosen, cx);
    }

    /// Takes hold of what is here, or begins to draw. False if there is nothing and nothing is drawn.
    pub(in super::super) fn grab_mark(
        &mut self,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(places) = self.places_on_stage() else {
            return false;
        };
        let from = self.on_stage(event.position);
        let near = NEAR * self.scale_factor;
        let Some(editing) = self.editing.as_ref().filter(|it| !it.is_replacing) else {
            return false;
        };
        let chosen = editing.chosen();
        let grip = chosen.and_then(|chosen| {
            let thing = thing_of(&editing.edit, chosen)?;
            let far = |at: &Pair| (at.0 - from.0).hypot(at.1 - from.1);
            let handles = editing.handles(&thing, &places).into_iter();
            let nearest = handles.min_by(|(_, a), (_, b)| far(a).total_cmp(&far(b)));
            // A small thing has a middle to take it at, too.
            let boxed = editing.boxed(&thing, &places);
            let inside = boxed.filter(|boxed| boxed.has(from));
            let near = inside.map_or(near, |it| near.min(it.size.0.min(it.size.1) / 4.0));
            let grip = nearest
                .filter(|(_, at)| far(at) <= near)
                .map(|(grip, _)| grip);
            Some((chosen, thing, grip?))
        });
        let tool = editing.marking.tool;
        if grip.is_none() && tool == Tool::Select {
            self.choose_at(event.position, cx);
        }
        let Some(editing) = &self.editing else {
            return false;
        };
        let holds = match (grip, tool, editing.chosen()) {
            (Some(grip), ..) => Some(grip),
            (None, Tool::Select, None) => return false,
            (None, Tool::Select, Some(chosen)) => {
                let thing = thing_of(&editing.edit, chosen);
                thing.map(|thing| (chosen, thing, Grip::Move))
            }
            (None, ..) => None,
        };
        if holds.is_none() && tool == Tool::Text {
            let text = editing.drawn_from_to(tool, (from, from), false, &places.back());
            self.add_thing(text, cx);
            self.type_soon(cx);
            return true;
        }
        let is_text = editing.chosen_words().is_some();
        if event.click_count == 2 && tool == Tool::Select && is_text {
            self.type_soon(cx);
            return true;
        }
        let lines = self.snap_lines(holds.as_ref().map(|(chosen, ..)| *chosen), &places);
        self.end_step();
        if let Some(editing) = &mut self.editing {
            editing.marking.drag = Some(Drag {
                from,
                holds,
                lines,
                guides: Guides::default(),
                has_moved: false,
            });
        }
        true
    }

    /// Puts something new on the picture, and chooses it.
    fn add_thing(&mut self, thing: Option<Thing>, cx: &mut Context<Self>) {
        let Some(thing) = thing else {
            return;
        };
        let mut chosen = None;
        self.change("", cx, |edit, _| {
            chosen = Some(match thing {
                Thing::Mark(mark) => {
                    edit.marks.push(mark);
                    Chosen::Mark(edit.marks.len() - 1)
                }
                Thing::Cover(cover) => {
                    edit.covers.push(cover);
                    Chosen::Cover(edit.covers.len() - 1)
                }
            });
        });
        if let Some(editing) = &mut self.editing
            && !editing.marking.tool.stays()
        {
            editing.marking.tool = Tool::Select;
        }
        self.choose_thing(chosen, cx);
    }

    /// Shows the fields of the text that is chosen, and gives the keyboard to the one with its words.
    fn type_soon(&mut self, cx: &mut Context<Self>) {
        if let Some(editing) = &mut self.editing {
            editing.marking.wants_typing = editing.chosen_words().is_some();
            cx.notify();
        }
    }

    /// Follows the pointer. With Alt nothing is pulled in, and with Shift lines are level and boxes keep their shape.
    /// False if it has nothing.
    pub(in super::super) fn drag_mark(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let to = self.on_stage(event.position);
        let scale = self.scale_factor;
        let places = self.places_on_stage();
        let Some(editing) = &mut self.editing else {
            return false;
        };
        let Some(drag) = &editing.marking.drag else {
            return false;
        };
        // It may have been let go of outside of the window.
        let is_held = event.pressed_button == Some(MouseButton::Left);
        let (true, Some(places)) = (is_held, places) else {
            self.drop_mark(cx);
            return true;
        };
        let by = between(drag.from, to);
        if !drag.has_moved && by.0.hypot(by.1) < SHAKE * scale {
            return true;
        }
        let (from, has_moved) = (drag.from, drag.has_moved);
        let is_even = event.modifiers.shift;
        let Some((chosen, start, grip)) = drag.holds.clone() else {
            let tool = editing.marking.tool;
            let back = places.back();
            if !has_moved {
                let thing = editing.drawn_from_to(tool, (from, to), is_even, &back);
                if thing.is_none() {
                    // A cover that is outside so far.
                    return true;
                }
                self.add_drawn(thing, cx);
                return true;
            }
            let Some(chosen) = editing.marking.chosen else {
                return true;
            };
            if tool == Tool::Pen {
                let step = PEN_STEP * scale;
                let at = back.at(to);
                self.change(DRAGGED, cx, |edit, _| {
                    let Chosen::Mark(own) = chosen else {
                        return;
                    };
                    if let Some(Shape::Pen(all)) = edit.marks.get_mut(own).map(|it| &mut it.shape) {
                        let last = all.last().map(|last| between(places.at(*last), to));
                        if last.is_none_or(|way| way.0.hypot(way.1) >= step) {
                            all.push(at);
                        }
                    }
                });
                return true;
            }
            // The tool is another one already if it was done after one.
            let own = match thing_of(&editing.edit, chosen) {
                Some(Thing::Cover(_)) => Tool::Cover,
                Some(Thing::Mark(mark)) => match mark.shape {
                    Shape::Arrow(..) => Tool::Arrow,
                    Shape::Line(..) => Tool::Line,
                    Shape::Rectangle(_) => Tool::Rectangle,
                    _ => Tool::Ellipse,
                },
                None => return true,
            };
            if let Some(thing) = editing.drawn_from_to(own, (from, to), is_even, &back) {
                self.change(DRAGGED, cx, |edit, _| put(edit, chosen, thing));
            }
            return true;
        };
        let dragged = Dragged {
            editing,
            places: &places,
            lines: &drag.lines,
            reach: if event.modifiers.alt {
                0.0
            } else {
                SNAP * scale
            },
            is_even,
        };
        let Some((thing, guides)) = dragged.thing(&start, grip, by) else {
            return true;
        };
        self.change(DRAGGED, cx, |edit, _| put(edit, chosen, thing));
        if let Some(editing) = &mut self.editing {
            if let Some(drag) = &mut editing.marking.drag {
                (drag.guides, drag.has_moved) = (guides, true);
            }
            editing.held = Some(DRAGGED);
        }
        cx.notify();
        true
    }

    /// The same as [`Self::add_thing`] while the pointer goes on with it.
    fn add_drawn(&mut self, thing: Option<Thing>, cx: &mut Context<Self>) {
        let Some(mut drag) = self
            .editing
            .as_mut()
            .and_then(|editing| editing.marking.drag.take())
        else {
            return;
        };
        self.add_thing(thing, cx);
        if let Some(editing) = &mut self.editing {
            drag.has_moved = true;
            editing.marking.drag = Some(drag);
            editing.held = Some(DRAGGED);
        }
    }

    pub(in super::super) fn drop_mark(&mut self, cx: &mut Context<Self>) {
        let drag = self
            .editing
            .as_mut()
            .and_then(|editing| editing.marking.drag.take());
        let Some(drag) = drag else {
            return;
        };
        self.end_step();
        let is_pen = self.tool() == Tool::Pen;
        if is_pen && !drag.has_moved && drag.holds.is_none() {
            // A dot.
            let places = self.places_on_stage();
            let editing = self.editing.as_ref();
            let dot = places.zip(editing).and_then(|(places, editing)| {
                let from = drag.from;
                editing.drawn_from_to(Tool::Pen, (from, from), false, &places.back())
            });
            self.add_thing(dot, cx);
        }
        cx.notify();
    }

    /// Moves what is chosen by a pixel. False if there is nothing.
    pub(in super::super) fn nudge(&mut self, (x, y): (i8, i8), cx: &mut Context<Self>) -> bool {
        let places = self.places_on_stage();
        let editing = self.editing.as_ref();
        let chosen = editing.and_then(Editing::chosen);
        let (Some(places), Some(chosen)) = (places, chosen) else {
            return false;
        };
        let (x, y) = places.back().along((x.into(), y.into()));
        let length = x.hypot(y).max(1e-6);
        self.change("nudge", cx, |edit, size| {
            if let Some(thing) = thing_of(edit, chosen) {
                put(
                    edit,
                    chosen,
                    moved_by(&thing, (x / length, y / length), size),
                );
            }
        });
        true
    }

    /// Does something with what is chosen, whoever asked for it.
    pub(super) fn act_on_mark(&mut self, act: MarkAct, cx: &mut Context<Self>) {
        let editing = self.editing.as_ref();
        let Some(chosen) = editing.and_then(Editing::chosen) else {
            return;
        };
        let places = self.places_on_stage();
        self.end_step();
        match act {
            MarkAct::Type => self.type_soon(cx),
            MarkAct::Duplicate => {
                let editing = self.editing.as_ref();
                let thing = editing.and_then(|editing| {
                    let thing = thing_of(&editing.edit, chosen)?;
                    let beside = BESIDE * self.scale_factor;
                    let by = places?.back().along((beside, beside));
                    let copy = moved_by(&thing, by, editing.size());
                    Some(match (&thing, copy) {
                        // One in the lower right corner cannot go there.
                        (Thing::Cover(own), Thing::Cover(copy)) if own.area == copy.area => {
                            moved_by(&thing, (-by.0, -by.1), editing.size())
                        }
                        (_, copy) => copy,
                    })
                });
                self.add_thing(thing, cx);
            }
            MarkAct::ToFront | MarkAct::ToBack => {
                let mut now = chosen;
                self.change("", cx, |edit, _| {
                    let Chosen::Mark(at) = chosen else {
                        return;
                    };
                    let mark = edit.marks.remove(at);
                    let to = match act {
                        MarkAct::ToFront => edit.marks.len(),
                        _ => 0,
                    };
                    edit.marks.insert(to, mark);
                    now = Chosen::Mark(to);
                });
                self.choose_thing(Some(now), cx);
            }
            MarkAct::Delete => {
                self.change("", cx, |edit, _| match chosen {
                    Chosen::Mark(at) => {
                        edit.marks.remove(at);
                    }
                    Chosen::Cover(at) => {
                        edit.covers.remove(at);
                    }
                });
                self.choose_thing(None, cx);
            }
        }
    }

    /// Gives what is chosen another color, and with it whatever is drawn next.
    pub(super) fn paint_mark(&mut self, color: Rgb, kind: &str, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        let chosen = editing.chosen();
        let is_cover = match chosen {
            Some(chosen) => matches!(chosen, Chosen::Cover(_)),
            None => editing.marking.tool == Tool::Cover,
        };
        match is_cover {
            true => editing.marking.cover = color,
            false => editing.marking.color = color,
        }
        self.change(kind, cx, |edit, _| match chosen {
            Some(Chosen::Mark(at)) => edit.marks[at].color = color,
            Some(Chosen::Cover(at)) => edit.covers[at].color = color,
            None => {}
        });
        cx.notify();
    }

    /// Fills the shape that is chosen, or nothing any more, and with it whatever shape is drawn next.
    pub(super) fn fill_mark(&mut self, fill: Option<Fill>, kind: &str, cx: &mut Context<Self>) {
        if let Some(editing) = &mut self.editing {
            editing.marking.fill = fill;
        }
        self.change_mark(kind, cx, |mark| {
            if mark.shape.has_inside() {
                mark.fill = fill;
            }
        });
        cx.notify();
    }

    /// Changes the mark that is chosen. `kind` is that of [`Self::change`].
    pub(super) fn change_mark(
        &mut self,
        kind: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Mark),
    ) {
        let editing = self.editing.as_ref();
        if let Some(Chosen::Mark(at)) = editing.and_then(Editing::chosen) {
            // What goes on is one step, but not with another mark.
            let kind = match kind {
                "" => String::new(),
                kind => format!("{kind} {at}"),
            };
            self.change(&kind, cx, |edit, _| change(&mut edit.marks[at]));
        }
    }

    // Drawing

    /// What surrounds the thing that is chosen.
    pub(in super::super) fn render_chosen(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let places = self.places_on_stage()?;
        let editing = self.editing.as_ref()?;
        let chosen = editing.chosen()?;
        let thing = thing_of(&editing.edit, chosen)?;
        let rect = editing.around(&thing, &places)?;
        let tokens = cx.tokens();
        let scale = self.scale_factor;
        let one = move |length: f32| px(length / scale);
        let outline = editing.boxed(&thing, &places).map(|boxed| {
            let corners = boxed.corners();
            let color = tokens.accent;
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let at = |(x, y): Pair| bounds.origin + point(one(x), one(y));
                    let mut path = PathBuilder::stroke(px(1.0));
                    path.move_to(at(corners[0]));
                    corners[1..].iter().for_each(|it| path.line_to(at(*it)));
                    path.close();
                    // Fails only for a path without points.
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                },
            )
            .absolute()
            .inset_0()
        });
        let drag = editing.marking.drag.as_ref();
        let guides = drag.map(|drag| drag.guides).unwrap_or_default();
        let line = || div().absolute().bg(tokens.accent);
        let across = guides
            .x
            .map(|x| line().left(one(x)).top_0().h_full().w(px(1.0)));
        let down = guides
            .y
            .map(|y| line().top(one(y)).left_0().w_full().h(px(1.0)));
        let handles = editing.handles(&thing, &places).into_iter().enumerate();
        let handles = handles.map(|(index, (grip, (x, y)))| {
            let cursor = match grip {
                Grip::Handle(handle) => match (handle.x * handle.y, handle.x) {
                    (1, _) => CursorStyle::ResizeUpLeftDownRight,
                    (-1, _) => CursorStyle::ResizeUpRightDownLeft,
                    (_, 0) => CursorStyle::ResizeUpDown,
                    _ => CursorStyle::ResizeLeftRight,
                },
                _ => CursorStyle::Crosshair,
            };
            div()
                .id(("mark-handle", index))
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
        let own = div()
            .id("chosen")
            .role(Role::Group)
            .aria_label(self.name_of_thing(chosen))
            .test_support()
            .absolute()
            .left(one(rect.x))
            .top(one(rect.y))
            .w(one(rect.width))
            .h(one(rect.height))
            .cursor_move();
        let layer = div()
            .absolute()
            .inset_0()
            .children(outline)
            .child(own)
            .children(across)
            .children(down)
            .children(handles);
        Some(layer.into_any_element())
    }
}

/// The act for a tool, as its button, its key and the menu have it.
pub const fn act_of(tool: Tool) -> Act {
    Act::Editor(EditAct::Tool(tool))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_media::Turn;
    use deck_media::edit::Geometry;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    const SIZE: (u32, u32) = (400, 300);

    fn places() -> Vec<Affine> {
        let mut turned = Geometry::default();
        turned.turn(Turn::quarters(1), SIZE);
        let mut flipped = turned;
        flipped.flip(SIZE);
        let mut straightened = flipped;
        straightened.set_straighten(10.0, SIZE);
        [Geometry::default(), turned, flipped, straightened]
            .map(|geometry| geometry.places(SIZE, false).then((0.5, 0.5), (30.0, 20.0)))
            .into()
    }

    #[test]
    fn a_box_is_level_where_it_was_drawn_and_comes_back() {
        for places in places() {
            let drawn = Boxed::from_to((80.0, 60.0), (140.0, 90.0), false);
            let frame = drawn.frame(&places.back());
            let again = Boxed::on_stage(&frame, &places);
            assert_eq!(again.angle, 0.0, "{places:?}");
            let near = |a: Pair, b: Pair| (a.0 - b.0).abs() < 0.1 && (a.1 - b.1).abs() < 0.1;
            assert!(near(again.center, drawn.center), "{again:?}");
            assert!(near(again.size, drawn.size), "{again:?}");
        }
    }

    #[test]
    fn a_cover_has_every_pixel_that_was_chosen() {
        for places in places() {
            let drawn = Boxed::from_to((90.0, 70.0), (120.3, 90.7), false);
            let back = places.back();
            let area = area_of(&drawn.frame(&back), SIZE).unwrap();
            for corner in drawn.corners() {
                let (x, y) = back.at(corner);
                let is_in = |at: f32, start: u32, length: u32| {
                    at >= start as f32 - 0.1 && at <= (start + length) as f32 + 0.1
                };
                assert!(is_in(x, area.x, area.width) && is_in(y, area.y, area.height));
            }
            // What was taken and put back is the same.
            let again = Boxed::on_stage(&frame_of(area), &places);
            assert_eq!(area_of(&again.frame(&back), SIZE), Some(area));
        }
        // Beside the picture there is nothing to cover.
        let outside = frame_of(Area {
            x: 500,
            y: 10,
            width: 5,
            height: 5,
        });
        assert_eq!(area_of(&outside, SIZE), None);
        let area = Area {
            x: 390,
            y: 5,
            width: 10,
            height: 10,
        };
        assert_eq!(shifted(area, (50.0, -50.0), SIZE), Area { y: 0, ..area });
    }

    #[test]
    fn a_tilted_box_keeps_the_corner_that_is_not_held() {
        let tilted = Boxed {
            center: (100.0, 100.0),
            size: (60.0, 40.0),
            angle: 30.0,
        };
        let handle = Handle { x: 1, y: 1 };
        let lines = SnapLines::default();
        let (new, _) = tilted.resized(handle, (20.0, 20.0), false, &lines, 6.0);
        let (before, after) = (tilted.corners()[0], new.corners()[0]);
        assert!((before.0 - after.0).abs() < 1.0 && (before.1 - after.1).abs() < 1.0);
        assert!(new.size.0 > tilted.size.0);
        assert!(tilted.has((100.0, 115.0)) && !tilted.has((75.0, 118.0)));
    }

    #[test]
    fn shift_makes_things_even() {
        let square = Boxed::from_to((10.0, 10.0), (0.0, 40.0), true);
        assert_eq!((square.center, square.size), ((-5.0, 25.0), (30.0, 30.0)));
        let (x, y) = straight((0.0, 0.0), (100.0, 8.0));
        assert!((x - 100.0).abs() < 0.01 && y.abs() < 0.01);
        let (x, y) = straight((0.0, 0.0), (90.0, 100.0));
        assert!((x - y).abs() < 0.01 && (x - 95.0).abs() < 0.01);
    }
}
