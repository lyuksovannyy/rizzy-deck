//! The sound of a take: where it is played, and what is done to each before that.

use super::edit::{SoundEdit, gain};
use std::sync::Arc;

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

/// Everything that is done to one sound, for the player and for saving alike.
///
/// To be written: a volume that changes over 10 ms instead of at once (package 2), and
/// [`SoundEdit::reduce_noise`] and [`SoundEdit::even_volume`], which have no effect so far (package 7).
#[derive(Debug)]
pub struct SoundChain {
    edit: SoundEdit,
}

impl SoundChain {
    /// With these changes.
    pub fn new(edit: SoundEdit) -> Self {
        Self { edit }
    }

    /// Other changes from now on.
    pub fn set(&mut self, edit: SoundEdit) {
        self.edit = edit;
    }

    /// How many frames later a sound comes out than it goes in.
    pub fn latency(&self) -> usize {
        0
    }

    /// Changes interleaved left and right samples at [`SOUND_RATE`]. It never allocates.
    pub fn process(&mut self, stereo: &mut [f32]) {
        let gain = gain(self.edit.volume_db);
        for sample in stereo {
            *sample *= gain;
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
        chain.process(&mut samples);
        assert_eq!(samples, [0.0, 0.0]);
    }
}
