//! How the bar in which a song is listened for becomes the card with the result, and back.
//!
//! Everything goes by one number, the share of the card: 0 is the bar and 1 the card. It can turn around at
//! any moment, and then goes on from where it is. Whoever wants less motion gets the end at once.

use super::{BAR, CARD};
use gpui_kit::base::animation::ease_out_cubic;
use gpui_kit::{Hsla, Instant};
use std::time::Duration;

/// How long it takes from one to the other.
pub(super) const LENGTH: Duration = Duration::from_millis(260);
/// How long the disk takes to turn once.
const TURN: Duration = Duration::from_millis(2400);
/// What is in the bar is gone at this share, and what is in the card begins to show.
const HAND_OVER: f32 = 0.35;

/// Between two lengths or places.
pub(super) fn mix(bar: f32, card: f32, share: f32) -> f32 {
    bar + (card - bar) * share
}

/// Between two colors that are close to each other.
pub(super) fn mix_color(bar: Hsla, card: Hsla, share: f32) -> Hsla {
    Hsla {
        h: mix(bar.h, card.h, share),
        s: mix(bar.s, card.s, share),
        l: mix(bar.l, card.l, share),
        a: mix(bar.a, card.a, share),
    }
}

/// The size of the window, in design pixels.
pub(super) fn size_at(share: f32) -> (f32, f32) {
    (mix(BAR.0, CARD.0, share), mix(BAR.1, CARD.1, share))
}

/// How much is to be seen of what is only in the bar.
pub(super) fn bar_opacity(share: f32) -> f32 {
    (1.0 - share / HAND_OVER).clamp(0.0, 1.0)
}

/// How much is to be seen of what is only in the card.
pub(super) fn card_opacity(share: f32) -> f32 {
    ((share - HAND_OVER) / (1.0 - HAND_OVER)).clamp(0.0, 1.0)
}

/// Where it is between the two.
#[derive(Debug, Clone, Copy)]
pub(super) struct Morph {
    from: f32,
    to: f32,
    begun: Option<Instant>,
}

impl Morph {
    pub fn at(share: f32) -> Self {
        Self {
            from: share,
            to: share,
            begun: None,
        }
    }

    /// Goes to the other end from where it is, or is there at once.
    pub fn go_to(&mut self, share: f32, now: Instant, is_animated: bool) {
        if !is_animated {
            *self = Self::at(share);
        } else if self.to != share {
            *self = Self {
                from: self.share(now),
                to: share,
                begun: Some(now),
            };
        }
    }

    pub fn share(&self, now: Instant) -> f32 {
        let Some(begun) = self.begun else {
            return self.to;
        };
        let time = now.saturating_duration_since(begun).as_secs_f32() / LENGTH.as_secs_f32();
        match time >= 1.0 {
            true => self.to,
            false => mix(self.from, self.to, ease_out_cubic(time)),
        }
    }

    /// Where it is or is going.
    pub fn end(&self) -> f32 {
        self.to
    }
}

/// How far the disk has turned.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Spin {
    begun: Option<Instant>,
    /// Where it stopped, in turns.
    stopped: f32,
}

impl Spin {
    pub fn start(&mut self, now: Instant) {
        self.begun = Some(now);
    }

    pub fn stop(&mut self, now: Instant) {
        self.stopped = self.turns(now, 0.0);
        self.begun = None;
    }

    /// In turns, from 0 to 1. A disk that was stopped comes to rest upright by the time that the card is there.
    /// It looks the same after half a turn.
    pub fn turns(&self, now: Instant, share: f32) -> f32 {
        match self.begun {
            Some(begun) => {
                let time = now.saturating_duration_since(begun).as_secs_f32();
                (time / TURN.as_secs_f32()).fract()
            }
            None => mix(self.stopped, (self.stopped * 2.0).ceil() / 2.0, share),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn it_turns_around_where_it_is() {
        let start = Instant::now();
        let mut morph = Morph::at(0.0);
        assert_eq!((morph.share(start), morph.end()), (0.0, 0.0));
        morph.go_to(1.0, start, true);
        assert_eq!(morph.share(start), 0.0);
        let middle = start + LENGTH / 3;
        let share = morph.share(middle);
        assert!(share > 0.3 && share < 1.0, "{share}");
        // The same again changes nothing.
        morph.go_to(1.0, middle, true);
        assert_eq!(morph.share(middle), share);
        morph.go_to(0.0, middle, true);
        assert_eq!(morph.share(middle), share);
        assert_eq!(morph.end(), 0.0);
        assert_eq!(morph.share(middle + LENGTH), 0.0);
    }

    #[test]
    fn without_motion_it_is_there_at_once() {
        let now = Instant::now();
        let mut morph = Morph::at(0.0);
        morph.go_to(1.0, now, false);
        assert_eq!((morph.share(now), morph.end()), (1.0, 1.0));
    }

    #[test]
    fn the_ends_are_the_bar_and_the_card() {
        assert_eq!((size_at(0.0), size_at(1.0)), (BAR, CARD));
        assert_eq!((bar_opacity(0.0), card_opacity(0.0)), (1.0, 0.0));
        assert_eq!((bar_opacity(1.0), card_opacity(1.0)), (0.0, 1.0));
    }

    #[test]
    fn the_disk_stops_upright() {
        let start = Instant::now();
        let mut spin = Spin::default();
        spin.start(start);
        let now = start + TURN.mul_f32(0.7);
        assert!((spin.turns(now, 0.0) - 0.7).abs() < 0.01);
        spin.stop(now);
        assert!((spin.turns(now, 0.0) - 0.7).abs() < 0.01);
        assert_eq!(spin.turns(now + TURN, 1.0), 1.0);
    }
}
