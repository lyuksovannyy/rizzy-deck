//! The sound of a take: where it is played, and what is done to each before that.

use super::edit::{SoundEdit, gain};
use std::sync::Arc;
use std::time::Duration;

/// Samples per second of everything here.
pub const SOUND_RATE: u32 = 48_000;

/// Where a player sends its mix: interleaved left and right at [`SOUND_RATE`]. It is also the clock of
/// the player, so one without a device has to count time by itself.
pub trait SoundOut: Send {
    /// How many frames it takes now.
    fn free(&self) -> usize;

    /// Takes as many frames of `stereo` as fit, and returns how many.
    fn push(&mut self, stereo: &[f32]) -> usize;

    /// How many of the pushed frames have reached the ear since the last [`Self::restart`]. It never goes
    /// back, and stands still when there is nothing left to play.
    fn heard(&self) -> u64;

    /// Drops what was not heard yet, and counts from zero. A player does it when it pauses or seeks.
    fn restart(&mut self);

    /// Why nothing is heard, for the user, if that is so.
    fn problem(&self) -> Option<String>;
}

/// Opens a sound output, on the thread of the player. It always gives one: without a device, one that only
/// keeps time and has a [`SoundOut::problem`].
pub type SoundMaker = Arc<dyn Fn() -> Box<dyn SoundOut> + Send + Sync>;

/// Over how many frames a volume changes, so that it does not click: 10 ms.
const RAMP: u32 = SOUND_RATE / 100;

/// The frame that is heard at this time, counted from the start of the take.
pub(super) fn frame_at(time: Duration) -> u64 {
    // Times are rounded down to a nanosecond, so a frame seems to lie just before its true start.
    let frames = (time.as_nanos() + 1) * u128::from(SOUND_RATE) / 1_000_000_000;
    u64::try_from(frames).unwrap_or(u64::MAX)
}

/// When a frame is heard.
pub(super) fn time_of(frame: u64) -> Duration {
    let nanos = u128::from(frame) * 1_000_000_000 / u128::from(SOUND_RATE);
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// A factor that moves to another one over [`RAMP`].
#[derive(Debug, Clone, Copy)]
pub(super) struct Ramp {
    now: f32,
    target: f32,
    step: f32,
}

impl Ramp {
    pub fn new(gain: f32) -> Self {
        Self {
            now: gain,
            target: gain,
            step: 0.0,
        }
    }

    pub fn set(&mut self, gain: f32) {
        if gain != self.target {
            self.target = gain;
            self.step = (gain - self.now) / RAMP as f32;
        }
    }

    /// The factor for the next frame.
    pub fn next(&mut self) -> f32 {
        if self.now != self.target {
            self.now += self.step;
            // Past it, or as close as rounding allows.
            if (self.target - self.now) * self.step <= 0.0 {
                self.now = self.target;
            }
        }
        self.now
    }
}

/// Everything that is done to one sound, for the player and for saving alike.
///
/// To be written (package 7): [`SoundEdit::reduce_noise`] and [`SoundEdit::even_volume`], which have no
/// effect so far.
#[derive(Debug)]
pub struct SoundChain {
    volume: Ramp,
}

impl SoundChain {
    /// With these changes.
    pub fn new(edit: SoundEdit) -> Self {
        Self {
            volume: Ramp::new(gain(edit.volume_db)),
        }
    }

    /// Other changes from now on. The volume gets there within 10 ms.
    pub fn set(&mut self, edit: SoundEdit) {
        self.volume.set(gain(edit.volume_db));
    }

    /// How many frames later a sound comes out than it goes in.
    pub fn latency(&self) -> usize {
        0
    }

    /// Changes interleaved left and right samples at [`SOUND_RATE`]. It never allocates.
    pub fn process(&mut self, stereo: &mut [f32]) {
        for frame in stereo.chunks_mut(2) {
            let gain = self.volume.next();
            for sample in frame {
                *sample *= gain;
            }
        }
    }
}

/// Turns down what would be too loud, at once, and up again within a fifth of a second.
#[derive(Debug)]
pub(super) struct Limiter {
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { gain: 1.0 }
    }
}

impl Limiter {
    /// The loudest sample that comes out.
    pub const PEAK: f32 = 0.98;

    pub fn process(&mut self, stereo: &mut [f32]) {
        for frame in stereo.chunks_mut(2) {
            let peak = frame
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            self.gain = (self.gain + 5.0 / SOUND_RATE as f32).min(1.0);
            if peak * self.gain > Self::PEAK {
                self.gain = Self::PEAK / peak;
            }
            for sample in frame {
                *sample *= self.gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::takes::SILENT_DB;

    #[test]
    fn the_volume() {
        let mut samples = [0.5, -0.5];
        let mut chain = SoundChain::new(SoundEdit::default());
        chain.process(&mut samples);
        assert_eq!(samples, [0.5, -0.5]);
        chain.set(SoundEdit {
            volume_db: SILENT_DB,
            ..SoundEdit::default()
        });
        // It goes down over 10 ms, without a jump.
        let mut samples = vec![0.5; 2 * RAMP as usize + 2];
        chain.process(&mut samples);
        let jump = 0.5 / RAMP as f32 + 1e-4;
        assert!(samples[0] > 0.5 - jump);
        assert!(samples.chunks(2).all(|frame| frame[0] == frame[1]));
        assert!(samples.windows(3).all(|s| (s[0] - s[2]).abs() < jump));
        assert_eq!(samples[2 * RAMP as usize..], [0.0, 0.0]);
    }

    #[test]
    fn the_limiter_leaves_soft_sounds_alone() {
        let mut limiter = Limiter::default();
        let mut soft = [0.9, -0.5, 0.1, 0.0];
        limiter.process(&mut soft);
        assert_eq!(soft, [0.9, -0.5, 0.1, 0.0]);
        let mut loud = vec![3.0; 9600];
        limiter.process(&mut loud);
        assert!(loud.iter().all(|s| *s <= Limiter::PEAK + 1e-5 && *s > 0.9));
        let mut after = vec![0.5; 2 * SOUND_RATE as usize];
        limiter.process(&mut after);
        assert!(after[0] < 0.2 && after.ends_with(&[0.5, 0.5]));
    }

    #[test]
    fn frames_and_times() {
        for frame in [0, 1, 7, 799, 800, 47_999, 48_000, 172_800_001] {
            assert_eq!(frame_at(time_of(frame)), frame);
        }
        assert_eq!(frame_at(Duration::from_millis(10)), 480);
    }
}
