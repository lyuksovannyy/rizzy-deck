//! The one moving shape of a ring: a cursor that becomes the highlight.
//!
//! Where nothing can be picked, the shape is a small circle at the pointer. On an item it grows
//! into the sector of its slot, from slot to slot it travels along the ring, and back in the middle
//! it is the circle again. This module says how it looks at any moment, in plain numbers.
//!
//! A [`Cursor`] has no clock and draws nothing: the app tells it what is pointed at with
//! [`follow`](Cursor::follow), and asks for a [`Frame`] whenever it draws one. It only follows what
//! the [session](crate::session) has already decided, so nothing ever waits for it.
//!
//! # How one shape can be both
//!
//! A [`Shape`] is a rectangle with round corners that is bent around a pivot. Without a bend, and
//! with corners as large as itself, it is a circle; bent around the middle of the ring it is
//! exactly the sector that [`Shape::sector`] gives for the tile underneath. Everything between is
//! such a rectangle as well: it bends early on its way to a tile, and is never so wide that it
//! would leave the ring, not even when the tile is all of it.
//!
//! # Which way it goes
//!
//! On the ring the shape goes around the middle. In the middle it goes straight, however little is
//! left there of the tile that it was: a pointer that crosses to the opposite side has gone
//! straight as well. In between it does some of both ([`Stage::on_ring`]).
//!
//! # Motion
//!
//! Every change starts from what is visible, wherever the last one had got to, and slows down
//! towards its end without passing it ([`ease`]). The times are short, as a menu is used many times
//! a minute: see the constants. The circle itself is where the pointer is, without any delay.

use crate::geometry::Point;
use crate::model::MAX_SLOTS;
use std::f64::consts::{PI, SQRT_2, TAU};
use std::time::{Duration, Instant};

/// How long a circle takes to become a sector.
pub const MORPH: Duration = Duration::from_millis(120);
/// How long a sector takes to become the circle. Shorter, as nobody waits for it.
pub const RETURN: Duration = Duration::from_millis(100);
/// How long the shortest way along the ring takes. The angle adds to it, up to [`GLIDE_MOST`].
pub const GLIDE_LEAST: Duration = Duration::from_millis(80);
/// How long half a turn takes, the longest way there is.
pub const GLIDE_MOST: Duration = Duration::from_millis(120);
/// How long a fade takes: of the circle that is dimmed, and of a highlight without a cursor.
pub const FADE: Duration = Duration::from_millis(100);
/// How long a tile takes to appear with reduced motion.
pub const FADE_IN: Duration = Duration::from_millis(60);
/// How long the last one takes to disappear. It is gone before the new one is all there, so that
/// there is never a doubt which one is meant.
pub const FADE_OUT: Duration = Duration::from_millis(40);
/// What is left of a change that was turned around early takes at least this long.
const LEAST: Duration = Duration::from_millis(60);
/// Something that starts to move was at rest during the last frame, up to this long, so that the
/// first frame already shows that it moves.
const HEAD_START: Duration = Duration::from_millis(8);
/// How far a shape is on its way to a tile when it is bent like one.
const BENT: f64 = 0.5;
/// What the ends of a shape may stick out of the ring, in pixels, for the sake of rounding.
const TOLERANCE: f64 = 0.1;
/// Where the way around the middle begins to be one, compared with the inner radius of the tiles.
const HUB: f64 = 0.72;
/// How much longer the shape gets on its way, compared with the way, and with itself at most.
const STRETCH: (f64, f64) = (0.1, 0.3);
/// Two ways around the ring that differ by less than this, in radians, are equally short. The
/// pointer then says which one it took.
const SAME_WAY: f64 = 0.1;
/// Below this a bend is none.
const STRAIGHT: f64 = 1e-9;
/// How far the handles of a curve are towards the corner: in the corners of a tile, and in a
/// quarter of a circle.
const TILE_HANDLE: f64 = 2.0 / 3.0;
const ROUND_HANDLE: f64 = 0.552_284_749_830_793_6;

/// A color: red, green, blue and opacity, from 0 to 1.
pub type Tint = [f64; 4];

/// Fast at first and slow at the end (a cubic ease-out), without passing it.
pub fn ease(progress: f64) -> f64 {
    1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(3)
}

fn mix(from: f64, to: f64, by: f64) -> f64 {
    from + (to - from) * by
}

fn mix_tint(from: Tint, to: Tint, by: f64) -> Tint {
    std::array::from_fn(|part| mix(from[part], to[part], by))
}

fn visible(tint: Tint, by: f64) -> Tint {
    [tint[0], tint[1], tint[2], tint[3] * by]
}

/// The same direction as `angle`, between minus and plus half a turn.
fn shortest(angle: f64) -> f64 {
    let angle = (angle + PI).rem_euclid(TAU) - PI;
    if angle.is_finite() { angle } else { 0.0 }
}

/// From 0 to 1 while `at` goes from `from` to `to`, without corners.
fn smooth(at: f64, from: f64, to: f64) -> f64 {
    let by = ((at - from) / (to - from).max(1e-9)).clamp(0.0, 1.0);
    by * by * (3.0 - 2.0 * by)
}

/// The direction of a point, clockwise from the top.
fn direction(at: Point) -> f64 {
    at.x.atan2(-at.y)
}

fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}

/// The ring that the shape moves on, in the size it is drawn in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stage {
    /// How many slots there are, empty ones included.
    pub slots: usize,
    /// The inner radius of the tiles.
    pub inner: f64,
    /// Their outer radius.
    pub outer: f64,
    /// From the border of a slot to the side of its tile.
    pub gap: f64,
    /// The size of their corners.
    pub corner: f64,
    /// The radius of the circle.
    pub dot: f64,
    /// The color of the circle.
    pub dot_tint: Tint,
    /// The color of the circle where nothing can be picked. Opaque, so that what is under the
    /// circle does not shine through.
    pub blocked_tint: Tint,
    /// The color of the highlight on each slot.
    pub tints: [Tint; MAX_SLOTS],
}

impl Stage {
    /// Whether something at this distance from the middle belongs to the ring, from 0 to 1.
    fn on_ring(&self, distance: f64) -> f64 {
        smooth(distance, HUB * self.inner, self.inner)
    }
}

/// What is pointed at.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Aim {
    /// The highlighted slot.
    pub slot: Option<usize>,
    /// From the middle to the pointer. `None` if there is none.
    pub pointer: Option<Point>,
    /// Whether the pointer is on something that cannot be picked. The circle is then dimmed.
    pub is_blocked: bool,
}

/// How the user wants it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feel {
    /// Whether there is a circle at all. Without one, the highlight appears on the first slot.
    pub shows_dot: bool,
    /// Nothing travels or changes its shape, it only fades.
    pub reduce_motion: bool,
}

/// A piece of an outline, relative to the middle of the ring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stroke {
    /// The outline starts here.
    Move(Point),
    /// A straight line to here.
    Line(Point),
    /// A cubic Bézier curve with these handles, to the last point.
    Curve(Point, Point, Point),
}

/// A bent rectangle with round corners; see the [module](self). Lengths are in pixels and angles
/// in radians, clockwise from the top.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    /// The direction that is up for the shape.
    pub angle: f64,
    /// From the middle of the ring to that of the shape, in this direction.
    pub along: f64,
    /// The same, clockwise and square to it.
    pub across: f64,
    /// Half of the width, measured along the bend.
    pub width: f64,
    /// Half of the height.
    pub height: f64,
    /// The size of the corners.
    pub corner: f64,
    /// What both sides leave free. It stays as wide while the shape gets narrower inwards.
    pub gap: f64,
    /// One divided by the distance to the pivot, which is below the shape.
    pub bend: f64,
    /// How the corners are curved.
    pub handle: f64,
    /// From 0 for the circle to 1 for a tile.
    pub landed: f64,
    /// Its color.
    pub tint: Tint,
}

impl Shape {
    /// The part of a ring between two radii whose middle is at `angle`, `step` wide. This is what
    /// tiles are made of too, so that the highlight covers one to the pixel.
    pub fn sector(angle: f64, step: f64, stage: &Stage, tint: Tint) -> Self {
        let along = (stage.inner + stage.outer) / 2.0;
        Self {
            angle,
            along,
            across: 0.0,
            width: along * step / 2.0,
            height: (stage.outer - stage.inner) / 2.0,
            corner: stage.corner,
            gap: stage.gap,
            bend: 1.0 / along.max(1e-3),
            handle: TILE_HANDLE,
            landed: 1.0,
            tint,
        }
    }

    /// The tile of a slot.
    pub fn tile(slot: usize, stage: &Stage, tint: Tint) -> Self {
        let step = TAU / stage.slots.max(1) as f64;
        Self::sector(slot as f64 * step, step, stage, tint)
    }

    /// The circle at `at`, seen from `angle`.
    fn dot(at: Point, angle: f64, stage: &Stage, tint: Tint) -> Self {
        // All of it stays on the ring, however far away the pointer is.
        let at = at.clamp_length((stage.outer - stage.dot).max(0.0));
        Self {
            angle: 0.0,
            along: -at.y,
            across: at.x,
            width: stage.dot,
            height: stage.dot,
            corner: stage.dot,
            gap: 0.0,
            bend: 0.0,
            handle: ROUND_HANDLE,
            landed: 0.0,
            tint,
        }
        .seen_from(angle)
    }

    /// The same circle with another direction as up. Only a circle stays the same.
    fn seen_from(self, angle: f64) -> Self {
        let center = self.center();
        Self {
            angle,
            along: dot(center, Point::at_angle(angle, 1.0)),
            across: dot(center, Point::at_angle(angle + PI / 2.0, 1.0)),
            ..self
        }
    }

    /// What it is on its way to another shape, with its middle at `center`, up in the direction
    /// `angle`, and `stretch` wider than between the two.
    fn between(
        self,
        to: Self,
        by: f64,
        (center, angle): (Point, f64),
        stretch: f64,
        stage: &Stage,
    ) -> Self {
        let height = mix(self.height, to.height, by);
        let landed = mix(self.landed, to.landed, by);
        // As round for its size as it is far, or a circle would be a square as soon as it grows.
        let roundness = mix(self.roundness(), to.roundness(), by);
        let mut shape = Self {
            width: mix(self.width, to.width, by) + stretch,
            height,
            corner: 0.0,
            gap: mix(self.gap, to.gap, by),
            handle: mix(self.handle, to.handle, by),
            landed,
            tint: mix_tint(self.tint, to.tint, by),
            ..Self::dot(center, angle, stage, to.tint)
        };
        // Around the middle of the ring as soon as it is far enough from it.
        let pivot = shape.along.max(stage.inner).max(1.15 * height);
        shape.bend = smooth(landed, 0.0, BENT) / pivot.max(1e-3);
        let corner = roundness * height;
        shape.width = (shape.width).min(shape.widest(corner, stage.outer));
        shape.corner = corner.min(shape.width);
        shape
    }

    /// Half of the largest width with which it stays on a ring of this radius.
    fn widest(&self, corner: f64, outer: f64) -> f64 {
        // The corners are circles whose middles have to stay this far inside. Those of a tile are
        // less round, and a bend makes the outer ones wider, so on the way to one they stick out by
        // some more, as long as they do not point along the ring like its own.
        let wider = 1.0 + self.bend * self.height / 2.0;
        let pointed = SQRT_2 * (4.0 + 3.0 * self.handle) / 8.0 * wider;
        let most = outer - corner * mix(pointed, 1.0, self.landed) + TOLERANCE;
        let side = (self.height - corner).max(0.0);
        let half = |v: f64| {
            if self.bend < 1e-6 {
                let up = self.along + v;
                return (most * most - up * up).max(0.0).sqrt() - self.across.abs();
            }
            // Seen from the pivot, the middle of the ring is this far away in this direction, and
            // the place at the angle `turned` of the shape is on a circle around the pivot.
            let radius = 1.0 / self.bend + v;
            let (up, aside) = (self.along - 1.0 / self.bend, self.across);
            let far = up.hypot(aside);
            let outside = (most * most - far * far - radius * radius) / (2.0 * radius * far);
            // Whether that is too far away is a matter of the angle between the two.
            let free = aside.atan2(up).abs() - outside.clamp(-1.0, 1.0).acos();
            if outside >= 1.0 || far < 1e-9 {
                f64::MAX
            } else {
                free / self.bend
            }
        };
        let turn = if self.bend < STRAIGHT {
            f64::MAX
        } else {
            PI / self.bend
        };
        (half(side).min(half(-side)).max(0.0) + corner).min(turn)
    }

    /// The size of the corners compared with the height.
    fn roundness(&self) -> f64 {
        self.corner / self.height.max(1e-3)
    }

    /// Everything larger or smaller, for a ring that grows.
    #[must_use]
    pub fn scaled(self, by: f64) -> Self {
        Self {
            along: self.along * by,
            across: self.across * by,
            width: self.width * by,
            height: self.height * by,
            corner: self.corner * by,
            gap: self.gap * by,
            bend: self.bend / by,
            ..self
        }
    }

    /// The middle, seen from that of the ring.
    pub fn center(&self) -> Point {
        Point::at_angle(self.angle, self.along)
            + Point::at_angle(self.angle + PI / 2.0, self.across)
    }

    /// A place of the unbent rectangle, seen from the middle of the ring.
    fn at(&self, u: f64, v: f64) -> Point {
        let (x, y) = if self.bend < STRAIGHT {
            (u, v)
        } else {
            let turned = self.bend * u;
            // Without the difference of two large numbers that a slight bend would have.
            let sag = 2.0 * (turned / 2.0).sin().powi(2) / self.bend;
            (
                turned.sin() / self.bend * (1.0 + self.bend * v),
                v * turned.cos() - sag,
            )
        };
        self.center() + self.turned(x, y)
    }

    fn turned(&self, x: f64, y: f64) -> Point {
        Point::at_angle(self.angle + PI / 2.0, x) + Point::at_angle(self.angle, y)
    }

    /// Half of the width at the height `v`, without `less` at each end.
    fn half(&self, less: f64, v: f64) -> f64 {
        self.width - (self.gap + less) / (1.0 + self.bend * v)
    }

    /// Hands out the outline, clockwise from the outer left corner, without allocating.
    pub fn outline(&self, mut draw: impl FnMut(Stroke)) {
        let top = self.height;
        // Corners never meet, however narrow the shape is.
        let room = self.half(0.0, -top) * (1.0 - self.bend * top);
        let corner = self.corner.min(top).min(room).max(0.0);
        let side = top - corner;

        let (outer, inner) = (self.half(0.0, top), self.half(0.0, -top));
        let (outer_end, inner_end) = (self.half(corner, top), self.half(corner, -top));
        let (above, below) = (self.half(0.0, side), self.half(0.0, -side));

        draw(Stroke::Move(self.at(-outer_end, top)));
        self.arc(-outer_end, outer_end, top, &mut draw);
        draw(self.bow((outer_end, top), (outer, top), (above, side)));
        draw(Stroke::Line(self.at(below, -side)));
        draw(self.bow((below, -side), (inner, -top), (inner_end, -top)));
        self.arc(inner_end, -inner_end, -top, &mut draw);
        draw(self.bow((-inner_end, -top), (-inner, -top), (-below, -side)));
        draw(Stroke::Line(self.at(-above, side)));
        draw(self.bow((-above, side), (-outer, top), (-outer_end, top)));
    }

    /// The curve of a corner.
    fn bow(&self, from: (f64, f64), around: (f64, f64), to: (f64, f64)) -> Stroke {
        let [from, around, to] = [from, around, to].map(|(u, v)| self.at(u, v));
        let first = from + (around - from) * self.handle;
        let second = to + (around - to) * self.handle;
        Stroke::Curve(first, second, to)
    }

    /// The bent edge at the height `v`, in pieces that are no more than an eighth of a turn.
    fn arc(&self, from: f64, to: f64, v: f64, draw: &mut impl FnMut(Stroke)) {
        let length = to - from;
        if length.abs() < 1e-6 {
            return;
        }
        let pieces = (length.abs() * self.bend / (PI / 4.0))
            .ceil()
            .clamp(1.0, 8.0);
        let step = length / pieces;
        let reach = if self.bend < STRAIGHT {
            step / 3.0
        } else {
            4.0 / 3.0 * (self.bend * step / 4.0).tan() / self.bend * (1.0 + self.bend * v)
        };
        let handle = |u: f64, by: f64| {
            let turned = self.bend * u;
            self.at(u, v) + self.turned(turned.cos() * by, -turned.sin() * by)
        };
        for piece in 0..pieces as usize {
            let a = from + step * piece as f64;
            let b = a + step;
            draw(Stroke::Curve(
                handle(a, reach),
                handle(b, -reach),
                self.at(b, v),
            ));
        }
    }
}

/// What to draw at one moment: one shape, or with reduced motion those that fade.
#[derive(Debug, Clone, Copy)]
pub struct Frame([Option<Shape>; MAX_SLOTS + 1]);

impl Frame {
    /// The visible shapes.
    pub fn shapes(&self) -> impl Iterator<Item = &Shape> {
        self.0.iter().flatten().filter(|shape| shape.tint[3] > 0.0)
    }
}

/// What the shape becomes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Goal {
    Tile {
        slot: usize,
        /// The same slot of a page with more of them is another place.
        slots: usize,
    },
    Dot {
        is_blocked: bool,
    },
    Nothing,
}

impl Goal {
    fn of(stage: &Stage, aim: &Aim, feel: Feel) -> Self {
        let slot = aim.slot.filter(|slot| *slot < stage.slots.min(MAX_SLOTS));
        match (slot, aim.pointer) {
            (Some(slot), _) => Self::Tile {
                slot,
                slots: stage.slots,
            },
            (None, Some(_)) if feel.shows_dot => Self::Dot {
                is_blocked: aim.is_blocked,
            },
            _ => Self::Nothing,
        }
    }
}

/// How it gets there.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    /// Already in place; only the color changes.
    There,
    /// From one shape to the other.
    Morph {
        /// How far it turns itself.
        turn: f64,
        /// How far it goes around the middle, as far as it does.
        around: f64,
        /// How much longer it gets in between.
        stretch: f64,
    },
}

/// The shape and where it is going.
#[derive(Debug, Clone)]
pub struct Cursor {
    stage: Stage,
    aim: Aim,
    feel: Feel,
    goal: Goal,
    way: Way,
    /// What was visible when the goal changed.
    from: Shape,
    /// When that was, and how long it takes. `None` if there is nothing left to do.
    since: Option<(Instant, Duration)>,
    /// How visible each tile and, last, the circle is with reduced motion.
    fades: [f64; MAX_SLOTS + 1],
    /// When it was last told what is pointed at, and what `fades` were then.
    seen: Option<Instant>,
}

impl Cursor {
    /// A shape that is already where it belongs.
    pub fn new(stage: Stage, aim: Aim, feel: Feel) -> Self {
        let mut this = Self {
            stage,
            aim,
            feel,
            goal: Goal::of(&stage, &aim, feel),
            way: Way::There,
            from: Shape::dot(Point::ZERO, 0.0, &stage, visible(stage.dot_tint, 0.0)),
            since: None,
            fades: [0.0; MAX_SLOTS + 1],
            seen: None,
        };
        this.settle();
        this
    }

    fn settle(&mut self) {
        self.since = None;
        self.way = Way::There;
        self.fades = std::array::from_fn(|index| self.fade_goal(index));
    }

    /// Takes over what is pointed at, and starts to move there from what is visible at `now`.
    pub fn follow(&mut self, stage: Stage, mut aim: Aim, feel: Feel, now: Instant) {
        aim.pointer = aim.pointer.filter(|pointer| pointer.is_finite());
        let goal = Goal::of(&stage, &aim, feel);
        let is_same = goal == self.goal
            && match goal {
                Goal::Tile { slot, .. } => stage.tints[slot] == self.stage.tints[slot],
                _ => true,
            };
        let rested = now.saturating_duration_since(self.seen.unwrap_or(now));
        let start = now.checked_sub(rested.min(HEAD_START)).unwrap_or(now);
        if feel.reduce_motion || self.feel.reduce_motion {
            let was_moving = self.is_moving(now);
            self.fades = std::array::from_fn(|index| self.fade(index, now));
            self.seen = Some(if is_same || was_moving { now } else { start });
            let moved = stage.slots != self.stage.slots;
            (self.stage, self.aim, self.goal) = (stage, aim, goal);
            if moved || feel.reduce_motion != self.feel.reduce_motion {
                self.settle();
            }
            self.feel = feel;
            return;
        }
        self.seen = Some(now);
        if is_same {
            (self.stage, self.aim, self.feel) = (stage, aim, feel);
            self.keep_around();
            return;
        }
        let was_moving = self.is_moving(now);
        let mut from = self.shape(now);
        let was_dot = from.landed == 0.0;
        (self.stage, self.aim, self.feel, self.goal) = (stage, aim, feel, goal);
        let mut way = Way::There;
        let mut time = FADE;
        let mut since = now;
        let target = self.target(from.angle);
        if goal == Goal::Nothing {
            // Fades where it is.
        } else if from.tint[3] <= 0.0 {
            // Nobody sees where it was.
            from = target;
            from.tint = visible(target.tint, 0.0);
        } else if !(was_dot && matches!(goal, Goal::Dot { .. })) {
            if was_dot {
                // It is where the pointer is by now, as it always was.
                let at = aim.pointer.unwrap_or_else(|| from.center());
                from = Shape::dot(at, target.angle, &stage, from.tint);
            }
            let left = (target.landed - from.landed).abs();
            let whole = if target.landed > 0.0 { MORPH } else { RETURN };
            time = whole.mul_f64(left).max(LEAST);
            let (here, there) = (from.center(), target.center());
            let around = match goal {
                Goal::Tile { .. } => self.turn(direction(here), direction(there)),
                _ => shortest(direction(there) - direction(here)),
            };
            let on_ring = self.on_ring(here, there);
            let mut turn = around * on_ring;
            if target.landed > 0.0 {
                turn = shortest(target.angle - from.angle);
                if on_ring >= 0.5 {
                    // The same way as it goes.
                    turn = around + shortest(turn - around);
                }
                if from.landed > 0.0 {
                    let straight = (there - here).length() / (2.0 * target.along);
                    let part = mix(straight, around.abs() / PI, on_ring).min(1.0);
                    if part > 1e-6 {
                        let longest = GLIDE_MOST - GLIDE_LEAST;
                        time = time.max(GLIDE_LEAST + longest.mul_f64(part));
                    }
                }
            }
            let (by_way, by_width) = STRETCH;
            let stretch = (by_way * around.abs() * target.along).min(by_width * target.width)
                * on_ring
                * from.landed
                * target.landed;
            way = Way::Morph {
                turn,
                around,
                stretch,
            };
            if !was_moving {
                since = start;
            }
        }
        self.from = from;
        self.way = way;
        self.since = Some((since, time));
    }

    /// How much of the way between two places goes around the middle, and not straight.
    fn on_ring(&self, from: Point, to: Point) -> f64 {
        self.stage.on_ring(from.length()) * self.stage.on_ring(to.length())
    }

    /// The circle that the shape becomes moves with the pointer: it stays on the side of the ring
    /// that it has taken.
    fn keep_around(&mut self) {
        let (from, to) = (self.from.center(), self.target(self.from.angle).center());
        let on_ring = self.on_ring(from, to);
        if let (Goal::Dot { .. }, Way::Morph { around, turn, .. }) = (self.goal, &mut self.way) {
            let now = direction(to) - direction(from);
            *around = if on_ring <= 0.0 {
                shortest(now)
            } else {
                *around + shortest(now - *around)
            };
            *turn = *around * on_ring;
        }
    }

    /// How far to turn from one angle to the other: the short way.
    fn turn(&self, from: f64, to: f64) -> f64 {
        let short = shortest(to - from);
        let Some(pointer) = self.aim.pointer else {
            return short;
        };
        let taken = shortest(direction(pointer) - from);
        if PI - short.abs() < SAME_WAY && short * taken < 0.0 {
            short - TAU.copysign(short)
        } else {
            short
        }
    }

    /// The shape when it has arrived. `angle` is up for a circle.
    fn target(&self, angle: f64) -> Shape {
        match self.goal {
            Goal::Tile { slot, .. } => Shape::tile(slot, &self.stage, self.stage.tints[slot]),
            Goal::Dot { is_blocked } => {
                let tint = if is_blocked {
                    self.stage.blocked_tint
                } else {
                    self.stage.dot_tint
                };
                let at = self.aim.pointer.unwrap_or_default();
                Shape::dot(at, angle, &self.stage, tint)
            }
            Goal::Nothing => Shape {
                tint: visible(self.from.tint, 0.0),
                ..self.from
            },
        }
    }

    /// The one shape, without reduced motion.
    fn shape(&self, now: Instant) -> Shape {
        let progress = self.since.map_or(1.0, |(since, time)| {
            now.saturating_duration_since(since).as_secs_f64() / time.as_secs_f64()
        });
        let target = self.target(self.from.angle);
        if progress >= 1.0 {
            return target;
        }
        let by = ease(progress);
        match self.way {
            Way::There => Shape {
                tint: mix_tint(self.from.tint, target.tint, by),
                ..target
            },
            Way::Morph {
                turn,
                around,
                stretch,
            } => {
                let (here, there) = (self.from.center(), target.center());
                let straight = here + (there - here) * by;
                let far = mix(here.length(), there.length(), by);
                let round = Point::at_angle(direction(here) + around * by, far);
                let center = straight + (round - straight) * self.on_ring(here, there);
                let angle = self.from.angle + turn * by;
                // Longest in the middle of the way.
                let stretch = stretch * 4.0 * by * (1.0 - by);
                (self.from).between(target, by, (center, angle), stretch, &self.stage)
            }
        }
    }

    /// How visible a tile or the circle should be with reduced motion.
    fn fade_goal(&self, index: usize) -> f64 {
        let is_there = match self.goal {
            Goal::Tile { slot, .. } => slot == index,
            Goal::Dot { .. } => index == MAX_SLOTS,
            Goal::Nothing => false,
        };
        if is_there { 1.0 } else { 0.0 }
    }

    fn fade(&self, index: usize, now: Instant) -> f64 {
        let (from, to) = (self.fades[index], self.fade_goal(index));
        let Some(seen) = self.seen else {
            return to;
        };
        let passed = now.saturating_duration_since(seen).as_secs_f64();
        if to > 0.0 {
            // Goes on from where it was on the same curve.
            let begun = 1.0 - (1.0 - from).max(0.0).cbrt();
            let progress = begun + passed / FADE_IN.as_secs_f64();
            if progress > 1.0 - 1e-6 {
                1.0
            } else {
                ease(progress)
            }
        } else if index == MAX_SLOTS && matches!(self.goal, Goal::Tile { .. }) {
            // There is one mark for what is meant, and this is no longer it.
            0.0
        } else {
            (from - passed / FADE_OUT.as_secs_f64()).max(0.0)
        }
    }

    /// Whether the frame after `now` differs even if nothing happens.
    pub fn is_moving(&self, now: Instant) -> bool {
        if self.feel.reduce_motion {
            return (0..=MAX_SLOTS).any(|index| self.fade(index, now) != self.fade_goal(index));
        }
        self.since
            .is_some_and(|(since, time)| now.saturating_duration_since(since) < time)
    }

    /// What to draw at `now`.
    pub fn frame(&self, now: Instant) -> Frame {
        let mut shapes = [None; MAX_SLOTS + 1];
        if !self.feel.reduce_motion {
            shapes[0] = Some(self.shape(now));
            return Frame(shapes);
        }
        for (index, shape) in shapes.iter_mut().enumerate() {
            let fade = self.fade(index, now);
            if fade <= 0.0 {
                continue;
            }
            *shape = if index < MAX_SLOTS {
                (index < self.stage.slots).then(|| {
                    let tint = visible(self.stage.tints[index], fade);
                    Shape::tile(index, &self.stage, tint)
                })
            } else {
                let tint = if self.aim.is_blocked {
                    self.stage.blocked_tint
                } else {
                    self.stage.dot_tint
                };
                (self.aim.pointer).map(|at| Shape::dot(at, 0.0, &self.stage, visible(tint, fade)))
            };
        }
        Frame(shapes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEEL: Feel = Feel {
        shows_dot: true,
        reduce_motion: false,
    };
    const DOT: Tint = [0.0, 1.0, 0.0, 1.0];
    const BLOCKED: Tint = [0.0, 0.5, 0.0, 1.0];

    fn stage(slots: usize) -> Stage {
        Stage {
            slots,
            inner: 88.0,
            outer: 166.0,
            gap: 2.0,
            corner: 9.0,
            dot: 8.0,
            dot_tint: DOT,
            blocked_tint: BLOCKED,
            tints: [DOT; MAX_SLOTS],
        }
    }

    fn on(slots: usize, slot: usize) -> Aim {
        let angle = slot as f64 * TAU / slots as f64;
        Aim {
            slot: Some(slot),
            pointer: Some(Point::at_angle(angle, 100.0)),
            is_blocked: false,
        }
    }

    fn at(x: f64, y: f64) -> Aim {
        Aim {
            slot: None,
            pointer: Some(Point::new(x, y)),
            is_blocked: false,
        }
    }

    /// A cursor and a clock.
    struct Run {
        cursor: Cursor,
        stage: Stage,
        now: Instant,
    }

    impl Run {
        fn new(slots: usize, aim: Aim) -> Self {
            Self::with(slots, aim, FEEL)
        }

        fn with(slots: usize, aim: Aim, feel: Feel) -> Self {
            Self {
                cursor: Cursor::new(stage(slots), aim, feel),
                stage: stage(slots),
                now: Instant::now(),
            }
        }

        fn go(&mut self, aim: Aim) {
            let feel = self.cursor.feel;
            self.cursor.follow(self.stage, aim, feel, self.now);
        }

        fn wait(&mut self, ms: u64) {
            self.now += Duration::from_millis(ms);
        }

        fn shape(&self) -> Shape {
            let frame = self.cursor.frame(self.now);
            let mut shapes = frame.shapes();
            let shape = *shapes.next().expect("something is visible");
            assert!(shapes.next().is_none(), "there is one shape");
            shape
        }

        fn is_moving(&self) -> bool {
            self.cursor.is_moving(self.now)
        }
    }

    /// Many points of an outline.
    fn points(shape: &Shape) -> Vec<Point> {
        let mut points: Vec<Point> = Vec::new();
        shape.outline(|stroke| {
            let last = points.last().copied();
            match stroke {
                Stroke::Move(to) | Stroke::Line(to) => points.push(to),
                Stroke::Curve(a, b, to) => {
                    let from = last.unwrap();
                    for step in 1..=16 {
                        let t = f64::from(step) / 16.0;
                        let s = 1.0 - t;
                        points.push(
                            from * (s * s * s)
                                + a * (3.0 * s * s * t)
                                + b * (3.0 * s * t * t)
                                + to * (t * t * t),
                        );
                    }
                }
            }
        });
        points
    }

    fn area(shape: &Shape) -> f64 {
        let points = points(shape);
        let next = points.iter().cycle().skip(1);
        let twice: f64 = (points.iter().zip(next))
            .map(|(a, b)| a.x * b.y - b.x * a.y)
            .sum();
        twice / 2.0
    }

    /// Whether every corner turns the way of a clean outline: no loops, no spikes.
    fn is_clean(shape: &Shape) -> bool {
        let points = points(shape);
        let start = points.first().unwrap();
        let is_closed = (*points.last().unwrap() - *start).length() < 1e-6;
        is_closed && points.iter().all(|point| point.is_finite()) && area(shape) > 0.0
    }

    fn assert_near(a: &Shape, b: &Shape, most: f64) {
        let (one, two) = (points(a), points(b));
        // The number of pieces may differ, so each point is held against the other outline.
        for (these, those) in [(&one, &two), (&two, &one)] {
            for point in these {
                let nearest = (those.iter())
                    .map(|other| (*other - *point).length())
                    .fold(f64::MAX, f64::min);
                assert!(nearest <= most, "{nearest} apart\n{a:?}\n{b:?}");
            }
        }
    }

    #[test]
    fn the_cursor_is_a_circle_at_the_pointer() {
        let run = Run::new(8, at(10.0, -20.0));
        let shape = run.shape();
        for point in points(&shape) {
            let from = (point - Point::new(10.0, -20.0)).length();
            assert!((from - 8.0).abs() < 0.01, "{from}");
        }
        assert_eq!((shape.landed, shape.tint), (0.0, DOT));
        assert!(!run.is_moving());
    }

    #[test]
    fn the_circle_follows_at_once_and_stays_on_the_ring() {
        let mut run = Run::new(8, at(0.0, 0.0));
        for to in [Point::new(5.0, 7.0), Point::new(-30.0, 1.0)] {
            run.go(at(to.x, to.y));
            assert!((run.shape().center() - to).length() < 1e-9);
        }
        run.go(at(3000.0, 4000.0));
        let far = run.shape().center();
        assert!((far.length() - (166.0 - 8.0)).abs() < 1e-9);
        assert!((far.x / far.y - 0.75).abs() < 1e-9);
    }

    #[test]
    fn a_landed_shape_is_the_tile() {
        for slots in 1..=9 {
            for slot in 0..slots {
                let mut run = Run::new(slots, at(0.0, 0.0));
                run.go(on(slots, slot));
                run.wait(200);
                let shape = run.shape();
                assert!(!run.is_moving());
                assert_eq!(shape, Shape::tile(slot, &run.stage, DOT));
                assert!(is_clean(&shape), "{slots} {slot}");
                // Between the radii of the ring, and as large as the sector without its gaps.
                for point in points(&shape) {
                    let far = point.length();
                    assert!((87.9..166.1).contains(&far), "{slots} {far}");
                }
                let whole = PI * (166.0_f64.powi(2) - 88.0_f64.powi(2)) / slots as f64;
                let missing = whole - area(&shape);
                assert!((300.0..450.0).contains(&missing), "{slots} {missing}");
            }
        }
    }

    #[test]
    fn sides_are_parallel_to_those_of_the_neighbour() {
        let stage = stage(5);
        let step = TAU / 5.0;
        let tile = Shape::tile(1, &stage, DOT);
        // The border between the first and the second slot.
        let border = Point::at_angle(step / 2.0 + PI / 2.0, 1.0);
        let on_side = points(&tile).into_iter().filter(|point| {
            let away = dot(*point, border);
            (100.0..150.0).contains(&point.length()) && away < 20.0
        });
        let mut count = 0;
        for point in on_side {
            assert!((dot(point, border) - 2.0).abs() < 0.1, "{point:?}");
            count += 1;
        }
        // A straight line has only its ends, which are nearer to the corners.
        assert!(count <= 2);
    }

    #[test]
    fn the_circle_grows_into_the_tile() {
        let mut run = Run::new(8, at(0.0, -34.0));
        let circle = run.shape();
        run.go(Aim {
            slot: Some(0),
            ..at(0.0, -34.0)
        });
        // It starts as what was there.
        assert_near(&run.shape(), &circle, 1e-6);
        let tile = Shape::tile(0, &run.stage, DOT);
        let mut last = area(&circle);
        for step in 0..12 {
            let half = run.shape();
            assert!(is_clean(&half), "{step}");
            assert!((half.landed - ease(f64::from(step) / 12.0)).abs() < 1e-9);
            let size = area(&half);
            assert!(size >= last - 1e-6 && size <= area(&tile));
            last = size;
            run.wait(10);
        }
        assert!(!run.is_moving());
        assert_eq!(run.shape(), tile);

        // In the middle of the way it is as large as between the two, and bent like the tile.
        let middle = Point::new(0.0, -(34.0 + 127.0) / 2.0);
        let half = circle.between(tile, 0.5, (middle, 0.0), 0.0, &run.stage);
        assert_eq!(half.width, (circle.width + tile.width) / 2.0);
        assert_eq!(half.height, (circle.height + tile.height) / 2.0);
        assert!((half.center() - middle).length() < 1e-9);
        assert_eq!(half.bend, 1.0 / run.stage.inner);
        assert!(area(&half) > area(&circle) && area(&half) < area(&tile));
    }

    #[test]
    fn it_returns_to_where_the_pointer_is_by_then() {
        let mut run = Run::new(6, on(6, 2));
        run.go(at(10.0, 0.0));
        run.wait(50);
        assert!(run.shape().landed > 0.0);
        run.go(at(-12.0, 9.0));
        // Moving on is no new start.
        run.wait(50);
        assert!(!run.is_moving());
        let shape = run.shape();
        assert!((shape.center() - Point::new(-12.0, 9.0)).length() < 1e-9);
        assert_eq!((shape.landed, shape.width), (0.0, 8.0));
    }

    /// The angles it goes through, one per millisecond.
    fn glide(run: &mut Run, to: Aim) -> Vec<f64> {
        run.go(to);
        let mut angles = vec![run.shape().angle];
        while run.is_moving() {
            run.wait(1);
            let shape = run.shape();
            assert!(is_clean(&shape));
            assert!(shape.landed > 0.999 && shape.across.abs() < 1e-9);
            assert!((shape.along - 127.0).abs() < 1e-9);
            angles.push(shape.angle);
        }
        angles
    }

    #[test]
    fn it_glides_the_short_way() {
        for slots in 2..=9 {
            for from in 0..slots {
                for to in (0..slots).filter(|to| *to != from) {
                    let mut run = Run::new(slots, on(slots, from));
                    let angles = glide(&mut run, on(slots, to));
                    let step = TAU / slots as f64;
                    let apart = from.abs_diff(to);
                    let short = apart.min(slots - apart) as f64 * step;
                    let way: f64 = angles.windows(2).map(|two| (two[1] - two[0]).abs()).sum();
                    // The last frame starts over at the angle of the tile.
                    let jump = (angles[angles.len() - 1] - angles[angles.len() - 2]).abs();
                    let way = if jump > PI { way - TAU.max(jump) } else { way };
                    assert!(
                        (way.abs() - short).abs() < 0.05,
                        "{slots} {from} {to} {way}"
                    );
                    // Never past its end.
                    let time = angles.len() as u64 - 1;
                    assert!((80..=121).contains(&time), "{time}");
                }
            }
        }
    }

    #[test]
    fn half_a_turn_goes_the_way_of_the_pointer() {
        for (slots, to) in [(2, 1), (8, 4)] {
            for side in [-1.0, 1.0] {
                let mut run = Run::new(slots, on(slots, 0));
                let aim = Aim {
                    pointer: Some(Point::new(60.0 * side, 40.0)),
                    ..on(slots, to)
                };
                run.go(aim);
                run.wait(30);
                assert!(run.shape().center().x * side > 0.0);
            }
        }
    }

    #[test]
    fn a_glide_gets_longer_on_its_way_only() {
        let mut run = Run::new(9, on(9, 0));
        let tile = run.shape().width;
        run.go(on(9, 1));
        assert_eq!(run.shape().width, tile);
        run.wait(18);
        let longest = run.shape().width;
        assert!(longest > tile * 1.05 && longest < tile * 1.31);
        run.wait(200);
        assert_eq!(run.shape().width, tile);
        // Half of the ring cannot get longer than the whole.
        let mut run = Run::new(2, on(2, 0));
        run.go(on(2, 1));
        run.wait(25);
        let shape = run.shape();
        assert!(shape.width * shape.bend <= PI);
        assert!(is_clean(&shape));
    }

    fn blocked(degrees: f64, far: f64) -> Aim {
        Aim {
            slot: None,
            pointer: Some(Point::at_angle(degrees.to_radians(), far)),
            is_blocked: true,
        }
    }

    /// Whatever happens whenever, a millisecond changes no more than the change needs that runs,
    /// and the shape comes closer to where it is going.
    #[test]
    fn new_goals_never_make_it_jump() {
        let aims = [
            on(8, 0),
            on(8, 1),
            on(8, 2),
            at(0.0, -20.0),
            on(8, 7),
            on(8, 3),
            blocked(169.0, 102.0),
            on(8, 5),
            on(8, 4),
            blocked(315.0, 140.0),
            at(3.0, 3.0),
            on(8, 0),
            at(0.0, 0.0),
            on(8, 4),
        ];
        for pause in [1, 3, 7, 12, 20, 31, 45, 90] {
            let mut run = Run::new(8, at(0.0, 0.0));
            for aim in aims {
                let before = run.shape();
                run.go(aim);
                // The circle itself is as fast as the pointer.
                if before.landed > 0.0 {
                    let after = run.shape();
                    assert_near(&before, &after, 1e-6);
                    assert!((before.landed - after.landed).abs() < 1e-9);
                }
                let start = run.shape();
                let end = run.cursor.target(start.angle);
                let Some((since, time)) = run.cursor.since else {
                    continue;
                };
                let (goes_round, turned) = match run.cursor.way {
                    Way::There => (0.0, 0.0),
                    Way::Morph { around, turn, .. } => (
                        around.abs() * run.cursor.on_ring(start.center(), end.center()),
                        turn.abs(),
                    ),
                };
                let straight = (end.center() - start.center()).length();
                // The outer edge goes the longest way, and grows by the difference of the sizes. A
                // cubic ease-out is three times as fast at first as on average.
                let way = straight + 166.0 * goes_round + 60.0 * turned;
                let growth = (end.width - start.width).abs() + (end.height - start.height).abs();
                let longer = match run.cursor.way {
                    // By this much and back, twice as fast as in one direction.
                    Way::Morph { stretch, .. } => 4.0 / 3.0 * stretch,
                    Way::There => 0.0,
                };
                let most = 3.0 * (way + growth + longer + 5.0) / time.as_secs_f64() / 1000.0;
                let part = 3.1 / time.as_secs_f64() / 1000.0;
                let left = |shape: &Shape| {
                    if goes_round > 0.0 {
                        let to = direction(end.center());
                        shortest(to - direction(shape.center())).abs()
                    } else {
                        (end.center() - shape.center()).length()
                    }
                };
                for _ in 0..pause {
                    let last = run.shape();
                    run.wait(1);
                    // As for every frame.
                    run.go(aim);
                    let next = run.shape();
                    assert!(is_clean(&next));
                    assert_near(&last, &next, most);
                    assert!((last.landed - next.landed).abs() <= part);
                    for (one, two) in last.tint.into_iter().zip(next.tint) {
                        assert!((one - two).abs() <= part, "{last:?} {next:?}");
                    }
                    let is_full = run.cursor.on_ring(start.center(), end.center()) > 0.999;
                    if goes_round == 0.0 || is_full {
                        assert!(left(&next) <= left(&last) + 1e-6, "{last:?} {next:?}");
                    }
                }
                assert!(run.now >= since);
            }
        }
    }

    #[test]
    fn nothing_ever_leaves_the_ring() {
        for slots in 1..=9 {
            for degrees in (0..360).step_by(15) {
                let angle = f64::from(degrees).to_radians();
                for far in [0.0, 20.0, 35.0, 158.0] {
                    let pointer = Point::at_angle(angle, far);
                    let meant = (f64::from(degrees) / 360.0 * slots as f64).round() as usize;
                    // On the ring, the pointer is always on the slot that it means.
                    let is_meant = |slot: &usize| far < 100.0 || meant % slots == *slot;
                    for slot in (0..slots).filter(is_meant) {
                        let goal = Aim {
                            slot: Some(slot),
                            ..at(pointer.x, pointer.y)
                        };
                        let back = at(pointer.x, pointer.y);
                        let mut run = Run::new(slots, back);
                        for aim in [goal, back] {
                            run.go(aim);
                            for _ in 0..32 {
                                let shape = run.shape();
                                for point in points(&shape) {
                                    let out = point.length();
                                    // From the very edge, a bent corner may stick out by a little more.
                                    let most = if far > 100.0 { 168.0 } else { 166.5 };
                                    assert!(out <= most, "{slots} {slot} {out} {shape:?}");
                                }
                                assert!(is_clean(&shape));
                                run.wait(4);
                            }
                            assert!(!run.is_moving());
                        }
                    }
                }
            }
        }
    }

    /// From one tile through the middle to the opposite one, as fast as hands do that.
    #[test]
    fn it_crosses_the_middle_like_the_pointer() {
        for ms in [16, 24, 32, 60, 95] {
            for slots in [2, 4, 8] {
                let mut run = Run::new(slots, on(slots, 0));
                let mut last = f64::MAX;
                // Out of the tile at 30 above the middle, and into the other one 30 below it.
                for passed in 0..ms + 130 {
                    let y = -30.0 + 60.0 * f64::from(passed) / f64::from(ms);
                    let aim = if y < 30.0 {
                        at(0.0, y)
                    } else {
                        Aim {
                            slot: Some(slots / 2),
                            ..at(0.0, y.min(90.0))
                        }
                    };
                    run.go(aim);
                    let shape = run.shape();
                    let center = shape.center();
                    // A tile that is only just left behind may go a little around the middle.
                    assert!(center.x.abs() < 30.0, "{ms} {slots} {passed} {center:?}");
                    if aim.slot.is_some() {
                        let left = (Point::new(0.0, 127.0) - center).length();
                        assert!(left <= last + 1e-6, "{ms} {slots} {passed} {left} {last}");
                        last = left;
                    }
                    run.wait(1);
                }
                assert_eq!(run.shape(), Shape::tile(slots / 2, &run.stage, DOT));
            }
        }
    }

    #[test]
    fn on_the_ring_it_goes_around_the_middle_to_a_disabled_slot_too() {
        let mut run = Run::new(8, on(8, 0));
        run.go(blocked(225.0, 100.0));
        while run.is_moving() {
            let shape = run.shape();
            assert!(shape.center().length() > 88.0, "{shape:?}");
            // By the short way, which is on the left.
            assert!(shape.center().x < 1e-9);
            run.wait(1);
        }
        // And the pointer may move on meanwhile, even to where another way would be shorter.
        let mut run = Run::new(8, on(8, 0));
        let mut last = run.shape();
        for degrees in 175..215 {
            run.go(blocked(f64::from(degrees), 100.0));
            let next = run.shape();
            // Half a turn of the outer edge in 100 ms, at its fastest.
            assert_near(&last, &next, 17.0);
            last = next;
            run.wait(1);
        }
    }

    #[test]
    fn the_first_frame_already_moves() {
        let mut run = Run::new(9, at(0.0, 0.0));
        run.go(at(0.0, 0.0));
        run.wait(500);
        // A flick that is one event. The circle is there at once, and has begun to grow.
        let pointer = Point::at_angle(120.0_f64.to_radians(), 140.0);
        run.go(Aim {
            slot: Some(3),
            ..at(pointer.x, pointer.y)
        });
        let shape = run.shape();
        assert!(shape.landed > 0.1 && shape.landed < 0.3);
        assert!((shape.center() - pointer).length() < 5.0);
        // Something that already moves gets no such start.
        run.wait(8);
        let before = run.shape();
        run.go(on(9, 4));
        assert_near(&before, &run.shape(), 1e-6);
    }

    #[test]
    fn turning_back_takes_what_is_left() {
        let mut run = Run::new(8, on(8, 0));
        run.go(on(8, 1));
        run.wait(20);
        run.go(on(8, 0));
        run.wait(60);
        assert!(run.is_moving());
        run.wait(30);
        assert!(!run.is_moving());
        // A morph that has just begun is undone sooner than a whole one.
        let mut run = Run::new(8, at(0.0, -30.0));
        run.go(on(8, 0));
        run.wait(10);
        run.go(at(0.0, -30.0));
        run.wait(60);
        assert!(!run.is_moving());
    }

    #[test]
    fn empty_and_disabled_slots_are_passed() {
        let blocked = |degrees| blocked(degrees, 120.0);
        // Over the hole between two items in a few frames.
        let mut run = Run::new(8, on(8, 0));
        for degrees in [25.0, 40.0, 60.0] {
            run.go(blocked(degrees));
            run.wait(8);
            assert!(run.shape().landed > 0.2, "{degrees}");
        }
        run.go(on(8, 2));
        run.wait(130);
        assert_eq!(run.shape(), Shape::tile(2, &run.stage, DOT));
        // Resting there, it is the circle.
        run.go(blocked(135.0));
        run.wait(130);
        let shape = run.shape();
        assert_eq!((shape.landed, shape.tint), (0.0, BLOCKED));
        // Back in the middle it is bright again, without a delay of its place.
        run.go(at(1.0, 1.0));
        run.wait(10);
        let shape = run.shape();
        assert!(shape.tint[1] > BLOCKED[1] && shape.tint[1] < DOT[1]);
        assert!((shape.center() - Point::new(1.0, 1.0)).length() < 1e-9);
    }

    #[test]
    fn a_page_swaps_what_is_under_it() {
        let mut run = Run::new(8, on(8, 0));
        run.go(on(8, 0));
        assert!(!run.is_moving());
        // With fewer slots the same one is larger, and with another color it changes that.
        run.stage = stage(3);
        run.go(on(3, 0));
        assert!(run.is_moving());
        run.wait(200);
        assert_eq!(run.shape(), Shape::tile(0, &run.stage, DOT));
        let red = [1.0, 0.0, 0.0, 1.0];
        run.stage.tints[0] = red;
        run.go(on(3, 0));
        assert_ne!(run.shape().tint, red);
        run.wait(200);
        assert_eq!(run.shape().tint, red);
        // A ring that changes its size takes the shape along.
        run.stage.outer = 200.0;
        run.go(on(3, 0));
        assert_eq!(run.shape(), Shape::tile(0, &run.stage, red));
    }

    #[test]
    fn without_a_cursor_the_highlight_still_glides() {
        let feel = Feel {
            shows_dot: false,
            ..FEEL
        };
        let mut run = Run::with(8, at(0.0, 0.0), feel);
        assert_eq!(run.cursor.frame(run.now).shapes().count(), 0);
        run.go(on(8, 1));
        run.wait(50);
        // Fades in, in place.
        let shape = run.shape();
        assert_eq!(shape.angle, TAU / 8.0);
        assert!(shape.landed == 1.0 && shape.tint[3] > 0.0 && shape.tint[3] < 1.0);
        run.wait(100);
        run.go(on(8, 2));
        run.wait(20);
        let angle = run.shape().angle;
        assert!(angle > TAU / 8.0 && angle < TAU / 4.0);
        run.wait(100);
        run.go(at(0.0, 0.0));
        run.wait(50);
        let shape = run.shape();
        assert!(shape.landed == 1.0 && shape.tint[3] < 1.0);
        run.wait(100);
        assert_eq!(run.cursor.frame(run.now).shapes().count(), 0);
        assert!(!run.is_moving());
    }

    #[test]
    fn with_reduced_motion_nothing_travels() {
        let feel = Feel {
            reduce_motion: true,
            ..FEEL
        };
        let mut run = Run::with(8, at(0.0, -20.0), feel);
        let circle = Shape::dot(Point::new(0.0, -20.0), 0.0, &run.stage, DOT);
        assert_eq!(run.shape(), circle);
        let mut aims = [on(8, 0), on(8, 4), on(8, 1), at(5.0, 5.0), at(6.0, 5.0)].into_iter();
        let mut before = [0.0; MAX_SLOTS + 1];
        before[MAX_SLOTS] = 1.0;
        let mut unclear = 0;
        let mut aim = at(0.0, -20.0);
        for ms in 0..300 {
            if ms % 60 == 0 {
                aim = aims.next().unwrap_or(aim);
            }
            run.go(aim);
            for shape in run.cursor.frame(run.now).shapes() {
                // Only tiles in their places, and the circle.
                let slot = (shape.angle / (TAU / 8.0)).round() as usize;
                let there = Shape::tile(slot, &run.stage, shape.tint);
                assert!(*shape == there || shape.landed == 0.0);
            }
            let fades = std::array::from_fn(|index| run.cursor.fade(index, run.now));
            for (index, (old, new)) in before.into_iter().zip(fades).enumerate() {
                // The circle is gone at once when something is picked.
                let is_replaced = index == MAX_SLOTS && new == 0.0;
                let most = 3.1 / 60.0;
                assert!(is_replaced || (old - new).abs() < most, "{old} {new}");
            }
            // No two tiles look the same for longer than a frame.
            let mut most = fades;
            most.sort_by(|one, other| other.total_cmp(one));
            let is_unclear = most[0] - most[1] < 0.2 && ms > 0;
            unclear = if is_unclear { unclear + 1 } else { 0 };
            assert!(unclear < 9, "{ms} {fades:?}");
            before = fades;
            run.wait(1);
        }
        run.wait(100);
        assert!(!run.is_moving());
        assert_eq!(run.shape().center(), Point::new(6.0, 5.0));
    }

    #[test]
    fn nonsense_is_ignored() {
        let mut run = Run::new(4, at(f64::NAN, 0.0));
        run.go(at(f64::INFINITY, 0.0));
        run.go(Aim {
            slot: Some(12),
            ..Aim::default()
        });
        run.wait(200);
        assert_eq!(run.cursor.frame(run.now).shapes().count(), 0);
        run.go(on(4, 1));
        run.wait(200);
        assert!(is_clean(&run.shape()));
    }

    #[test]
    fn easing_only_slows_down() {
        assert_eq!((ease(0.0), ease(1.0), ease(7.0)), (0.0, 1.0, 1.0));
        let steps: Vec<f64> = (0..=100)
            .map(|step| ease(f64::from(step) / 100.0))
            .collect();
        let speeds: Vec<f64> = steps.windows(2).map(|two| two[1] - two[0]).collect();
        assert!(speeds.iter().all(|speed| *speed >= 0.0));
        assert!(speeds.windows(2).all(|two| two[1] <= two[0]));
    }
}
