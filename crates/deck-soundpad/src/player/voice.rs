//! What the control side, the renderers and the decoder threads know about one voice.

use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

/// An `f32` shared between threads.
pub(super) struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub(super) fn new(value: f32) -> Self {
        Self(AtomicU32::new(value.to_bits()))
    }

    pub(super) fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    pub(super) fn store(&self, value: f32) {
        self.0.store(value.to_bits(), Ordering::Relaxed);
    }
}

/// What a voice should be doing. Ordered: a voice that is stopping never goes back.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[repr(u8)]
pub(super) enum Control {
    Play = 0,
    Pause = 1,
    /// Fade out over `stop_fade` frames, then end.
    Stop = 2,
    /// End now.
    Kill = 3,
}

/// Shared by every party to a voice. The renderers only touch the atomics.
pub(super) struct VoiceShared {
    control: AtomicU8,
    stop_fade: AtomicU32,
    pub(super) volume: AtomicF32,
    /// One bit per target that still plays it.
    unfinished: AtomicU8,
    /// Frames played on the target that reports progress, over all passes of a loop.
    pub(super) played: AtomicU64,
    /// Frames in one pass; 0 while a streamed file has not been read to its end.
    pub(super) length: AtomicU64,
    /// Whether any target has played it to its end.
    pub(super) completed: AtomicBool,
    pub(super) underruns: AtomicU32,
    /// Why the decoder thread gave up. Never locked by a renderer.
    pub(super) error: Mutex<Option<String>>,
}

impl VoiceShared {
    pub(super) fn new(targets: u8, volume: f32, length: u64) -> Self {
        Self {
            control: AtomicU8::new(Control::Play as u8),
            stop_fade: AtomicU32::new(1),
            volume: AtomicF32::new(volume),
            unfinished: AtomicU8::new(targets),
            played: AtomicU64::new(0),
            length: AtomicU64::new(length),
            completed: AtomicBool::new(false),
            underruns: AtomicU32::new(0),
            error: Mutex::new(None),
        }
    }

    pub(super) fn control(&self) -> Control {
        match self.control.load(Ordering::Acquire) {
            0 => Control::Play,
            1 => Control::Pause,
            2 => Control::Stop,
            _ => Control::Kill,
        }
    }

    /// Starts ending the voice. Returns whether it was not ending yet.
    pub(super) fn stop(&self, fade_frames: u32) -> bool {
        if self.control() >= Control::Stop {
            return false;
        }
        self.stop_fade.store(fade_frames.max(1), Ordering::Relaxed);
        self.control
            .fetch_max(Control::Stop as u8, Ordering::AcqRel)
            < Control::Stop as u8
    }

    pub(super) fn stop_fade(&self) -> u32 {
        self.stop_fade.load(Ordering::Relaxed)
    }

    pub(super) fn kill(&self) {
        self.control
            .fetch_max(Control::Kill as u8, Ordering::AcqRel);
    }

    pub(super) fn set_paused(&self, paused: bool) -> bool {
        let (from, to) = if paused {
            (Control::Play, Control::Pause)
        } else {
            (Control::Pause, Control::Play)
        };
        self.control
            .compare_exchange(from as u8, to as u8, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(super) fn finish_target(&self, bit: u8) {
        self.unfinished.fetch_and(!bit, Ordering::AcqRel);
    }

    pub(super) fn unfinished(&self) -> u8 {
        self.unfinished.load(Ordering::Acquire)
    }
}

/// The gain of a sound along its length: its own fades, and the short ones that hide clicks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Envelope {
    pub(super) fade_in: u64,
    pub(super) fade_out: u64,
    /// The dip where a loop jumps from its end to its start; 0 when the file itself is the loop,
    /// because such files are made to join.
    pub(super) seam: u64,
    pub(super) looped: bool,
}

impl Envelope {
    /// How many frames before the end the gain starts to depend on the length.
    pub(super) fn tail(&self) -> u64 {
        if self.looped {
            self.seam
        } else {
            self.fade_out
        }
    }

    /// The gain of frame `position` in pass `pass` of a sound of `length` frames. The length may be
    /// left out for frames more than [`Self::tail`] before the end.
    pub(super) fn gain(&self, position: u64, length: Option<u64>, pass: u64) -> f32 {
        let ramp = |distance: u64, over: u64| {
            if distance >= over {
                1.0
            } else {
                distance as f32 / over as f32
            }
        };
        let rise = if pass == 0 { self.fade_in } else { self.seam };
        let end = length.map_or(1.0, |length| {
            ramp(length.saturating_sub(position + 1), self.tail())
        });
        ramp(position, rise) * end
    }

    /// Applies the gain to interleaved stereo that starts at frame `position`.
    pub(super) fn apply(&self, samples: &mut [f32], position: u64, length: Option<u64>, pass: u64) {
        for (frame, position) in samples.as_chunks_mut::<2>().0.iter_mut().zip(position..) {
            let gain = self.gain(position, length, pass);
            frame[0] *= gain;
            frame[1] *= gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_only_moves_towards_the_end() {
        let voice = VoiceShared::new(0b11, 1.0, 0);
        assert!(voice.set_paused(true) && !voice.set_paused(true));
        assert!(voice.set_paused(false));
        assert!(voice.stop(10) && !voice.stop(99));
        assert_eq!(voice.stop_fade(), 10);
        assert!(!voice.set_paused(true) && !voice.set_paused(false));
        voice.kill();
        assert!(!voice.stop(1));
        assert_eq!(voice.control(), Control::Kill);
        voice.finish_target(1);
        voice.finish_target(1);
        assert_eq!(voice.unfinished(), 0b10);
    }

    #[test]
    fn fades_are_linear_and_reach_silence() {
        let envelope = Envelope {
            fade_in: 10,
            fade_out: 20,
            seam: 4,
            looped: false,
        };
        let gain = |i| envelope.gain(i, Some(100), 0);
        assert_eq!((gain(0), gain(5), gain(10), gain(79)), (0.0, 0.5, 1.0, 1.0));
        assert_eq!((gain(89), gain(99)), (0.5, 0.0));
        // Overlapping fades multiply, so there is no step.
        assert_eq!(envelope.gain(5, Some(16), 0), 0.25);
    }

    #[test]
    fn a_loop_dips_at_the_seam_and_fades_in_once() {
        let envelope = Envelope {
            fade_in: 10,
            fade_out: 20,
            seam: 4,
            looped: true,
        };
        let gain = |i, pass| envelope.gain(i, Some(100), pass);
        assert_eq!((gain(5, 0), gain(5, 1)), (0.5, 1.0));
        assert_eq!((gain(90, 0), gain(99, 0), gain(0, 1)), (1.0, 0.0, 0.0));
        let whole_file = Envelope {
            seam: 0,
            ..envelope
        };
        assert_eq!(whole_file.gain(99, Some(100), 3), 1.0);
        assert_eq!(whole_file.gain(0, Some(100), 3), 1.0);
    }
}
