//! Level meters. Each is an entity of its own, so that a level that moves draws its meter again and
//! nothing else.

use super::level::TRACK_OPACITY;
use crate::theme::{ActiveTokens as _, u};
use deck_audio::Meter;
use deck_audio::gain::gain_to_db;
use gpui_kit::*;
use std::time::{Duration, Instant};

/// The level at the empty end, in decibels.
const FLOOR: f32 = -60.0;
/// How fast a level falls, in decibels per second.
const FALL: f32 = 26.0;
/// How long the highest level stays, and after that falls like the rest.
const HOLD: Duration = Duration::from_millis(1500);
/// How long the sign for clipping stays.
const CLIP: Duration = Duration::from_secs(2);
/// Smaller changes of the picture are not worth drawing: about half a pixel of a long meter.
const VISIBLE: f32 = 1.0 / 400.0;
/// How thick the meter is, in design pixels.
pub const THICKNESS: f32 = 10.0;

/// The part of the meter that a level in decibels fills.
pub fn share(db: f32) -> f32 {
    ((db - FLOOR) / -FLOOR).clamp(0.0, 1.0)
}

/// How a level moves on the screen: up at once, down slowly.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Side {
    level: f32,
    peak: f32,
    peak_at: Option<Instant>,
}

impl Default for Side {
    fn default() -> Self {
        Self {
            level: FLOOR,
            peak: FLOOR,
            peak_at: None,
        }
    }
}

impl Side {
    fn follow(&mut self, db: f32, now: Instant, elapsed: Duration) {
        let fallen = FALL * elapsed.as_secs_f32();
        self.level = db.max(self.level - fallen).max(FLOOR);
        let holds = self.peak_at.is_some_and(|at| now - at < HOLD);
        if self.level >= self.peak {
            self.peak = self.level;
            self.peak_at = Some(now);
        } else if !holds {
            self.peak = (self.peak - fallen).max(self.level);
        }
    }
}

/// What is on the screen: the levels, the peaks, and whether it clipped.
type Picture = ([f32; 2], [f32; 2], bool);

/// The sign for clipping beyond the loud end, along the meter, and the space before it, in design
/// pixels.
const SIGN: (f32, f32) = (5.0, 2.0);

/// Shows the level of a channel or a mix in both its sides.
pub struct MeterView {
    axis: Axis,
    sides: [Side; 2],
    last: Option<Instant>,
    clipped_at: Option<Instant>,
    /// How often it had clipped when the last level came.
    clips: Option<u64>,
    /// Nobody hears it.
    dimmed: bool,
    drawn: Picture,
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl MeterView {
    /// A silent meter.
    pub fn new(axis: Axis) -> Self {
        Self {
            axis,
            sides: Default::default(),
            last: None,
            clipped_at: None,
            clips: None,
            dimmed: false,
            drawn: Default::default(),
            renders: 0,
        }
    }

    /// Lays the meter out the other way.
    pub fn set_axis(&mut self, axis: Axis, cx: &mut Context<Self>) {
        if self.axis != axis {
            self.axis = axis;
            cx.notify();
        }
    }

    /// Shows the level without color, because nobody hears it.
    pub fn set_dimmed(&mut self, dimmed: bool, cx: &mut Context<Self>) {
        if self.dimmed != dimmed {
            self.dimmed = dimmed;
            cx.notify();
        }
    }

    /// Whether it says that the sound was too loud.
    pub fn is_clipped(&self) -> bool {
        self.clipped_at.is_some()
    }

    /// The next level.
    pub fn follow(&mut self, meter: Meter, now: Instant, cx: &mut Context<Self>) {
        let elapsed = self.last.map_or(Duration::ZERO, |last| now - last);
        self.last = Some(now);
        for (side, peak) in self.sides.iter_mut().zip(meter.peak) {
            side.follow(gain_to_db(peak), now, elapsed);
        }
        let clips = self.clips.replace(meter.clipped);
        if clips.is_some_and(|clips| meter.clipped > clips) {
            self.clipped_at = Some(now);
        } else if self.clipped_at.is_some_and(|at| now - at > CLIP) {
            self.clipped_at = None;
        }
        let picture = self.picture();
        let differs = |a: [f32; 2], b: [f32; 2]| {
            a.iter()
                .zip(b)
                .any(|(a, b)| (a - b).abs() > VISIBLE || (*a == 0.0) != (b == 0.0))
        };
        if differs(picture.0, self.drawn.0)
            || differs(picture.1, self.drawn.1)
            || picture.2 != self.drawn.2
        {
            cx.notify();
        }
    }

    /// Shows silence, because no levels come any more.
    pub fn rest(&mut self, cx: &mut Context<Self>) {
        self.sides = Default::default();
        self.last = None;
        self.clipped_at = None;
        self.clips = None;
        if self.drawn != self.picture() {
            cx.notify();
        }
    }

    fn picture(&self) -> Picture {
        (
            self.sides.map(|side| share(side.level)),
            self.sides.map(|side| share(side.peak)),
            self.clipped_at.is_some(),
        )
    }
}

impl Render for MeterView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.drawn = self.picture();
        let (levels, peaks, clipped) = self.drawn;
        let tokens = cx.tokens();
        let (rest, lit, loud, line) = (
            tokens.control_off.opacity(TRACK_OPACITY),
            match self.dimmed {
                true => tokens.text_tertiary,
                false => tokens.accent,
            },
            tokens.danger,
            tokens.text_secondary,
        );
        let axis = self.axis;
        let picture = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let vertical = axis == Axis::Vertical;
                let (length, thickness) = match vertical {
                    true => (bounds.size.height, bounds.size.width),
                    false => (bounds.size.width, bounds.size.height),
                };
                let sign = u(SIGN.0).to_pixels(window.rem_size());
                let whole = length;
                let length = whole - sign - u(SIGN.1).to_pixels(window.rem_size());
                let gap = px(2.0);
                let width = (thickness - gap) / 2.0;
                // A part of one of the bars, from the silent end on.
                let part = |side: usize, from: Pixels, to: Pixels| {
                    let across = (width + gap) * side as f32;
                    match vertical {
                        true => Bounds::from_corners(
                            point(bounds.left() + across, bounds.bottom() - to),
                            point(bounds.left() + across + width, bounds.bottom() - from),
                        ),
                        false => Bounds::from_corners(
                            point(bounds.left() + from, bounds.top() + across),
                            point(bounds.left() + to, bounds.top() + across + width),
                        ),
                    }
                };
                let round = width / 2.0;
                for side in 0..2 {
                    window.paint_quad(fill(part(side, px(0.0), length), rest).corner_radii(round));
                    let level = length * levels[side];
                    if level > px(0.0) {
                        window
                            .paint_quad(fill(part(side, px(0.0), level), lit).corner_radii(round));
                    }
                    let peak = length * peaks[side];
                    if peak > px(2.0) {
                        window.paint_quad(fill(part(side, peak - px(2.0), peak), line));
                    }
                    // Apart from the bar, so that it shows with an accent of the same color, too.
                    let color = if clipped { loud } else { rest };
                    window.paint_quad(
                        fill(part(side, whole - sign, whole), color).corner_radii(px(1.0)),
                    );
                }
            },
        );
        match axis {
            Axis::Vertical => picture.w(u(THICKNESS)).h_full(),
            Axis::Horizontal => picture.h(u(THICKNESS)).w_full(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn levels_jump_up_and_sink() {
        let start = Instant::now();
        let mut side = Side::default();
        side.follow(-6.0, start, Duration::ZERO);
        assert_eq!((side.level, side.peak), (-6.0, -6.0));
        let half = Duration::from_millis(500);
        side.follow(FLOOR, start + half, half);
        assert_eq!((side.level, side.peak), (-19.0, -6.0));
        // The peak starts to fall once it was held long enough.
        side.follow(FLOOR, start + half * 4, half);
        assert_eq!((side.level, side.peak), (-32.0, -19.0));
        side.follow(FLOOR, start + half * 40, half * 36);
        assert_eq!((side.level, side.peak), (FLOOR, FLOOR));
    }

    #[test]
    fn the_scale_ends_at_full_scale() {
        assert_eq!(share(0.0), 1.0);
        assert_eq!(share(6.0), 1.0);
        assert_eq!(share(FLOOR), 0.0);
        assert_eq!(share(-30.0), 0.5);
    }
}
