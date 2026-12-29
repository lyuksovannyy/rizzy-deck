//! Leaving out the pictures of a source that stands still.
//!
//! An experiment that is off unless the user switches it on for a source
//! ([`RecordingSetup::skip_unchanged`](crate::RecordingSetup::skip_unchanged)). It is for files of single
//! sources, never for the program.
//!
//! The thread that samples a source says of every picture whether it is the same as the one before: the
//! same frame of the source, or one with the same bytes. Nothing counts as "nearly the same". [`Skipper`]
//! then decides whether it gets to the encoder. The next one that differs has its own time, so the file
//! has an uneven frame rate and is still in step with every sound and with all other files.
//!
//! Some pictures are written although nothing has changed:
//!
//! - **One every [`LONGEST_GAP`]**, at the multiples of it since the start of the session. ffmpeg holds
//!   back the sound of a file until there is a later picture, so without it a crash would cost the sound of
//!   the whole still stretch. These are also the times at which a replay can begin, and all its files need a
//!   key frame there.
//! - **The last one**, so that the file ends when the recording does.
//! - **All of them while a replay is being saved**, as that waits for the present.
//! - **The first one of another encoder**, whose file has nothing yet.
//!
//! What a still picture costs in a file are its key frames; the pictures between them are nearly free. So
//! files get theirs further apart where little happens, see [`Pace::Changes`](crate::encoder::Pace).
//!
//! An encoder that keeps pictures back until more have come would keep them for minutes here. So the
//! arguments for a file that is made this way turn that off, and an encoder that refuses them gets every
//! picture as usual ([`EncoderCatalog::is_prompt`](crate::EncoderCatalog)).

use crate::encoder::KEY_INTERVAL;
use std::time::Duration;

/// The longest time without a picture in a file.
pub(crate) const LONGEST_GAP: Duration = Duration::from_secs(KEY_INTERVAL as u64);
/// Times of frames are rounded down.
const ROUNDED: Duration = Duration::from_millis(2);

/// How a picture compares to the one before.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Compared {
    /// It is the same picture.
    pub is_same: bool,
    /// Somebody waits for the present, so that nothing may be left out.
    pub is_awaited: bool,
}

/// Decides which pictures of a track are written.
#[derive(Debug)]
pub(crate) struct Skipper<P> {
    /// When the picture that is on was last written. `None` if it is not in the file.
    written: Option<Duration>,
    /// The latest one that was left out.
    waiting: Option<(Duration, P)>,
}

impl<P> Default for Skipper<P> {
    fn default() -> Self {
        Self {
            written: None,
            waiting: None,
        }
    }
}

impl<P: Clone> Skipper<P> {
    /// Whether to write this picture. Every picture has to come here, in the order of time, and
    /// [`Self::note`] has to hear what became of those that are written.
    pub fn wants(&mut self, at: Duration, picture: &P, compared: Compared) -> bool {
        let turn = |at: Duration| (at + ROUNDED).as_nanos() / LONGEST_GAP.as_nanos();
        let is_there = |written: Duration| turn(written) == turn(at);
        let can_skip =
            compared.is_same && !compared.is_awaited && self.written.is_some_and(is_there);
        self.waiting = can_skip.then(|| (at, picture.clone()));
        !can_skip
    }

    /// Whether there was room for the picture of this time.
    pub fn note(&mut self, at: Duration, is_written: bool) {
        self.written = is_written.then_some(at);
    }

    /// The last picture of the file if it was left out.
    pub fn finish(&mut self) -> Option<(Duration, P)> {
        self.waiting.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pacing::FrameRate;
    use crate::timeline::Timeline;

    const RATE: FrameRate = FrameRate::FPS_60;

    /// An encoder with room for everything but some pictures. It has their numbers and what was on them.
    #[derive(Default)]
    struct FakeEncoder {
        skipper: Skipper<char>,
        before: Option<char>,
        is_awaited: bool,
        is_full: bool,
        got: Vec<(u64, char)>,
    }

    impl FakeEncoder {
        fn show(&mut self, index: u64, picture: char) {
            let at = RATE.time_of(index);
            let compared = Compared {
                is_same: self.before.replace(picture) == Some(picture),
                is_awaited: self.is_awaited,
            };
            if self.skipper.wants(at, &picture, compared) {
                self.skipper.note(at, !self.is_full);
                if !self.is_full {
                    self.got.push((index, picture));
                }
            }
        }

        fn end(&mut self) {
            if let Some((at, picture)) = self.skipper.finish() {
                self.got.push((RATE.nearest(at), picture));
            }
        }
    }

    #[test]
    fn only_changes_are_written_with_their_own_times() {
        let mut encoder = FakeEncoder::default();
        for (index, picture) in "aaabbbbca".chars().enumerate() {
            encoder.show(index as u64, picture);
        }
        encoder.end();
        assert_eq!(encoder.got, [(0, 'a'), (3, 'b'), (7, 'c'), (8, 'a')]);
    }

    #[test]
    fn a_still_picture_comes_every_two_seconds_and_at_the_end() {
        for rate in [
            RATE,
            FrameRate::FPS_30,
            FrameRate::new(30_000, 1001).unwrap(),
        ] {
            let mut skipper = Skipper::default();
            let mut times = Vec::new();
            let last = rate.index_at(Duration::from_secs(7));
            // It begins off the multiples, as a source that came late.
            for index in 7..=last {
                let at = rate.time_of(index);
                let compared = Compared {
                    is_same: index > 7,
                    is_awaited: false,
                };
                if skipper.wants(at, &(), compared) {
                    skipper.note(at, true);
                    times.push(at);
                }
            }
            times.extend(skipper.finish().map(|(at, ())| at));
            let first = |second| {
                // As the key frames are placed.
                let mut all = (7..).map(|index| rate.time_of(index));
                let from = Duration::from_secs(second);
                all.find(|at| *at + ROUNDED >= from).unwrap()
            };
            let wanted = [
                rate.time_of(7),
                first(2),
                first(4),
                first(6),
                rate.time_of(last),
            ];
            assert_eq!(times, wanted, "{rate}");
            assert_eq!(skipper.finish(), None, "only once");
        }
    }

    #[test]
    fn the_end_is_not_written_twice() {
        let mut encoder = FakeEncoder::default();
        encoder.show(0, 'a');
        encoder.show(1, 'a');
        encoder.show(2, 'b');
        encoder.end();
        assert_eq!(encoder.got, [(0, 'a'), (2, 'b')]);
    }

    #[test]
    fn a_picture_there_was_no_room_for_is_tried_again() {
        let mut encoder = FakeEncoder::default();
        encoder.show(0, 'a');
        encoder.is_full = true;
        encoder.show(1, 'b');
        encoder.show(2, 'b');
        encoder.is_full = false;
        encoder.show(3, 'b');
        encoder.show(4, 'b');
        // It would be the old picture until the next change otherwise.
        assert_eq!(encoder.got, [(0, 'a'), (3, 'b')]);
    }

    #[test]
    fn nothing_is_left_out_while_a_replay_is_saved() {
        let mut encoder = FakeEncoder::default();
        (0..10).for_each(|index| encoder.show(index, 'a'));
        encoder.is_awaited = true;
        (10..13).for_each(|index| encoder.show(index, 'a'));
        encoder.is_awaited = false;
        (13..20).for_each(|index| encoder.show(index, 'a'));
        encoder.end();
        assert_eq!(
            encoder.got.iter().map(|got| got.0).collect::<Vec<_>>(),
            [0, 10, 11, 12, 19]
        );
    }

    #[test]
    fn a_pause_takes_no_time() {
        let second = Duration::from_secs(1);
        let mut timeline = Timeline::new(10 * second);
        timeline.pause(11 * second);
        timeline.resume(61 * second);
        timeline.stop(62 * second);
        let mut encoder = FakeEncoder::default();
        // A minute of a clock that changes in the pause and half a second after it.
        for index in 0.. {
            let Some(media) = timeline.media_at(RATE.time_of(index)) else {
                break;
            };
            let picture = match media {
                media if media < 11 * second => 'a',
                media if media < 61 * second + second / 2 => 'b',
                _ => 'c',
            };
            encoder.show(index, picture);
        }
        encoder.end();
        assert_eq!(encoder.got, [(0, 'a'), (60, 'b'), (90, 'c'), (119, 'c')]);
    }
}
