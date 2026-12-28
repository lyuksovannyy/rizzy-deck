//! Texts that are cut in a narrow list: the whole of one is in a tooltip, and it moves sideways while its row is
//! the one that somebody looks at.
//!
//! [`ListRow`](super::ListRow::reveals) uses it for its title. Another row takes [`use_cut`] for what is known of
//! it, [`Cut::arrange`] for where its texts end, and [`Cut::offset`] for how far the title has moved.
//!
//! The text moves once for each time that its row is pointed at or selected: a pause at its beginning, at a
//! reading speed to its end, a pause, and back. Whoever wants less motion has the tooltip only.

use super::ICON_GAP;
use crate::theme::u;
use gpui_kit::*;
use std::time::Duration;

/// How long a text stays at its beginning, and at its end.
const REST: Duration = Duration::from_millis(700);
/// How fast it goes, in design pixels in a second.
const SPEED: f32 = 45.0;
/// How much faster it goes back.
const BACK: f32 = 4.0;
/// The most of a line that a quiet text keeps after a title that is too long for the line anyway.
const QUIET_SHARE: f32 = 0.45;
/// With less room than this a quiet text that is cut says nothing, in design pixels.
const LEAST_QUIET: f32 = 48.0;
/// Less than this is no cut, but rounding.
const ROUNDING: Pixels = px(1.0);

/// What is known of a row from the frames before.
#[derive(Default)]
pub struct Cut {
    /// How wide the line with the texts is.
    room: Option<Pixels>,
    is_hovered: bool,
    /// The text that moves, and since when.
    moving: Option<(SharedString, Instant)>,
}

/// Where the texts of a line end.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Arranged {
    /// How wide the title is drawn.
    pub title: Pixels,
    /// How wide the text after it is drawn.
    pub quiet: Pixels,
    /// How much of the title is not to be seen.
    pub hidden: Pixels,
    /// Whether some of the text after it is not.
    pub is_quiet_cut: bool,
}

/// The state of the row with this id.
pub fn use_cut(row: ElementId, window: &mut Window, cx: &mut App) -> Entity<Cut> {
    window.use_keyed_state((row, "cut-text"), cx, |_, _| Cut::default())
}

/// How wide a text is that nothing cuts. The runs are those it is drawn with.
pub fn natural_width(line: &SharedString, runs: &[TextRun], size: Rems, window: &Window) -> Pixels {
    let size = size.to_pixels(window.rem_size());
    let shaped = (window.text_system()).shape_line(line.clone(), size, runs, None);
    shaped.width
}

/// Shares a line between a title and the quiet text after it, by how wide they would like to be. A title that
/// fits is whole, and the quiet text has what is left, if that is at least `least`. Beside a title that has to
/// be cut, a short one is whole.
pub fn arrange(room: Pixels, gap: Pixels, least: Pixels, title: Pixels, quiet: Pixels) -> Arranged {
    let is_short = quiet <= room * QUIET_SHARE;
    let left = match title > room {
        true if is_short => quiet,
        true => px(0.0),
        false => (room - title - gap).max(px(0.0)),
    };
    let shown_quiet = match quiet <= left + ROUNDING || left >= least {
        true => quiet.min(left),
        false => px(0.0),
    };
    let shown = match shown_quiet > px(0.0) {
        true => title.min(room - gap - shown_quiet),
        false => title.min(room),
    };
    let hidden = title - shown;
    Arranged {
        title: shown,
        quiet: shown_quiet,
        hidden: if hidden > ROUNDING { hidden } else { px(0.0) },
        is_quiet_cut: quiet - shown_quiet > ROUNDING,
    }
}

/// How far a text has moved after this time, and whether it is back. Everything is in design pixels.
fn moved(time: Duration, hidden: f32) -> (f32, bool) {
    let there = Duration::from_secs_f32(hidden / SPEED);
    let back = Duration::from_secs_f32(hidden / SPEED / BACK);
    let at_end = REST + there;
    if time <= REST {
        (0.0, false)
    } else if time <= at_end {
        ((time - REST).as_secs_f32() * SPEED, false)
    } else if time <= at_end + REST {
        (hidden, false)
    } else if time < at_end + REST + back {
        let gone = (time - at_end - REST).as_secs_f32() * SPEED * BACK;
        ((hidden - gone).max(0.0), false)
    } else {
        (0.0, true)
    }
}

impl Cut {
    /// The same as [`arrange`] for the line as it was in the last frame. `None` in the first one.
    pub fn arrange(&self, title: Pixels, quiet: Pixels, window: &Window) -> Option<Arranged> {
        let of = |length| u(length).to_pixels(window.rem_size());
        let (gap, least) = (of(ICON_GAP), of(LEAST_QUIET));
        Some(arrange(self.room?, gap, least, title, quiet))
    }

    /// Takes the width of the line, which is only known once it is laid out.
    pub fn measured(&mut self, room: Pixels, cx: &mut Context<Self>) {
        if self.room.is_none_or(|last| (last - room).abs() > px(0.1)) {
            self.room = Some(room);
            cx.notify();
        }
    }

    /// Hears whether the pointer is on the row.
    pub fn hovered(&mut self, is_hovered: bool, cx: &mut Context<Self>) {
        if self.is_hovered != is_hovered {
            self.is_hovered = is_hovered;
            cx.notify();
        }
    }

    /// How far the title is moved to the left now, and sees to the next frame while that changes. It moves
    /// while the pointer is on the row, or if it is the selected one.
    pub fn offset(
        &mut self,
        title: &SharedString,
        hidden: Pixels,
        is_selected: bool,
        window: &Window,
        cx: &App,
    ) -> Pixels {
        if hidden <= px(0.0) || !(self.is_hovered || is_selected) || cx.reduce_motion() {
            self.moving = None;
            return px(0.0);
        }
        let now = cx.background_executor().now();
        let begun = match &self.moving {
            Some((moving, begun)) if moving == title => *begun,
            _ => {
                self.moving = Some((title.clone(), now));
                now
            }
        };
        let design = u(1.0).to_pixels(window.rem_size());
        let (moved, is_over) = moved(now.saturating_duration_since(begun), hidden / design);
        if !is_over {
            window.request_animation_frame();
        }
        design * moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_title_that_fits_is_whole_and_a_short_quiet_text_stays() {
        let of = |title: f32, quiet: f32| {
            let it = arrange(px(200.0), px(10.0), px(48.0), px(title), px(quiet));
            let widths = [it.title, it.quiet, it.hidden].map(f32::from);
            (widths, it.is_quiet_cut)
        };
        assert_eq!(of(80.0, 60.0), ([80.0, 60.0, 0.0], false));
        // The quiet one gives way, until there is nothing to read of it.
        assert_eq!(of(80.0, 300.0), ([80.0, 110.0, 0.0], true));
        assert_eq!(of(150.0, 60.0), ([150.0, 0.0, 0.0], true));
        assert_eq!(of(150.0, 30.0), ([150.0, 30.0, 0.0], false));
        // The title cannot be whole, so it moves beside a short one.
        assert_eq!(of(300.0, 50.0), ([140.0, 50.0, 160.0], false));
        assert_eq!(of(300.0, 300.0), ([200.0, 0.0, 100.0], true));
        assert_eq!(of(200.0, 0.0), ([200.0, 0.0, 0.0], false));
        assert_eq!(of(250.0, 0.0), ([200.0, 0.0, 50.0], false));
    }

    #[test]
    fn a_text_goes_to_its_end_and_back_once() {
        let at = |ms: u64| moved(Duration::from_millis(ms), 90.0);
        assert_eq!((at(0), at(700)), ((0.0, false), (0.0, false)));
        let half = at(1_700).0;
        assert!((half - 45.0).abs() < 0.1, "{half}");
        // The end is there two seconds after the pause, and stays for a moment.
        assert_eq!((at(2_710), at(3_390)), ((90.0, false), (90.0, false)));
        assert!(at(3_600).0 < 90.0 && !at(3_600).1);
        assert_eq!(at(4_000), (0.0, true));
    }
}
