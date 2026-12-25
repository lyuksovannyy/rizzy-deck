//! The audio-callback side: mixes voices without allocating, locking or logging.

use super::stream::{Read, StreamSource};
use super::voice::{AtomicF32, Control, Envelope, VoiceShared};
use crate::clip::Clip;
use crate::model::Target;
use crate::resample::STEREO;
use parking_lot::Mutex;
use rtrb::{Consumer, Producer};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Frames mixed at a time.
const BLOCK: usize = 256;

/// Where a voice's samples come from.
pub(super) enum Source {
    Clip {
        clip: Arc<Clip>,
        /// The played part, in frames of the clip.
        start: u64,
        end: u64,
        envelope: Envelope,
        position: u64,
        pass: u64,
    },
    Stream(StreamSource),
}

impl Source {
    fn read(&mut self, out: &mut [f32]) -> Read {
        let (clip, start, end, envelope, position, pass) = match self {
            Self::Stream(stream) => return stream.read(out),
            Self::Clip {
                clip,
                start,
                end,
                envelope,
                position,
                pass,
            } => (clip, *start, *end, envelope, position, pass),
        };
        let length = end - start;
        let want = out.len() / STEREO;
        let mut done = 0;
        let mut ended = length == 0;
        while done < want && !ended {
            let frames = (want - done).min((length - *position) as usize);
            let from = (start + *position) as usize * STEREO;
            let part = &mut out[done * STEREO..(done + frames) * STEREO];
            part.copy_from_slice(&clip.samples[from..from + frames * STEREO]);
            envelope.apply(part, *position, Some(length), *pass);
            done += frames;
            *position += frames as u64;
            if *position == length {
                if envelope.looped {
                    *position = 0;
                    *pass += 1;
                } else {
                    ended = true;
                }
            }
        }
        Read {
            frames: done,
            ended,
            underrun: false,
        }
    }
}

/// How fast gains move, in units per frame.
#[derive(Clone, Copy)]
pub(super) struct Ramps {
    /// The step of the pause and resume fades.
    pub(super) pause: f32,
    /// The share of the remaining distance a volume change covers per frame.
    pub(super) volume: f32,
}

/// One voice as one renderer plays it.
pub(super) struct Tap {
    voice: Arc<VoiceShared>,
    bit: u8,
    /// Whether this tap reports the position.
    leads: bool,
    source: Source,
    volume: f32,
    /// The gain of starting, pausing and stopping, on top of the sound's own fades.
    fade: f32,
    started: bool,
    dead: bool,
}

impl Tap {
    pub(super) fn new(
        voice: Arc<VoiceShared>,
        target: Target,
        leads: bool,
        source: Source,
    ) -> Self {
        Self {
            volume: voice.volume.load(),
            voice,
            bit: target.bit(),
            leads,
            source,
            fade: 1.0,
            started: false,
            dead: false,
        }
    }

    pub(super) fn is_paused(&self) -> bool {
        self.voice.control() == Control::Pause
    }

    /// Whether time passes for it: it plays, or is still fading out.
    fn is_running(&self) -> bool {
        !self.dead && (!self.is_paused() || (self.started && self.fade > 0.0))
    }

    /// Adds up to `mix.len() / 2` frames to `mix`; `false` when the voice is over here.
    fn mix(&mut self, mix: &mut [f32], scratch: &mut [f32], ramps: Ramps) -> bool {
        // Read once: a second read could disagree with the first.
        let control = self.voice.control();
        let (goal, step) = match control {
            Control::Play => (1.0, ramps.pause),
            Control::Pause => (0.0, ramps.pause),
            Control::Stop => (0.0, 1.0 / self.voice.stop_fade() as f32),
            Control::Kill => return false,
        };
        let mut want = mix.len() / STEREO;
        if goal == 0.0 {
            if !self.started || self.fade <= 0.0 {
                return control == Control::Pause;
            }
            // Take no more than the fade needs, so that resuming continues where it stopped.
            want = want.min((self.fade / step).ceil() as usize).max(1);
        }
        let scratch = &mut scratch[..want * STEREO];
        let read = self.source.read(scratch);
        self.started |= read.frames > 0;
        let volume = self.voice.volume.load();
        for (out, sample) in mix
            .as_chunks_mut::<STEREO>()
            .0
            .iter_mut()
            .zip(scratch[..read.frames * STEREO].as_chunks::<STEREO>().0)
        {
            self.fade = if goal > self.fade {
                (self.fade + step).min(goal)
            } else {
                (self.fade - step).max(goal)
            };
            self.volume = approach(self.volume, volume, ramps.volume);
            let gain = self.fade * self.volume;
            out[0] += sample[0] * gain;
            out[1] += sample[1] * gain;
        }
        if self.leads && read.frames > 0 {
            self.voice
                .played
                .fetch_add(read.frames as u64, Ordering::Relaxed);
        }
        if read.underrun && self.started {
            self.voice.underruns.fetch_add(1, Ordering::Relaxed);
            // Come back gently when the decoder has caught up.
            self.fade = 0.0;
        }
        if read.ended {
            self.voice.completed.store(true, Ordering::Relaxed);
        }
        !read.ended
    }
}

impl Drop for Tap {
    // Whatever happens to a tap, its voice must not wait for it forever.
    fn drop(&mut self) {
        self.voice.finish_target(self.bit);
    }
}

fn approach(from: f32, to: f32, share: f32) -> f32 {
    let distance = to - from;
    if distance.abs() < 1e-5 {
        to
    } else {
        from + distance * share
    }
}

/// What the player and the renderer of one target share.
pub(super) struct OutputShared {
    created: Instant,
    /// When the last render call was, in microseconds after `created`.
    beat: AtomicU64,
    pub(super) volume: AtomicF32,
    /// Voices on their way to the renderer. Whoever finds this locked comes back later instead of
    /// waiting, so it never holds up the audio callback. The player's end is only used to take back
    /// what an output that is not running will not play.
    pub(super) incoming: Mutex<Consumer<Tap>>,
}

impl OutputShared {
    pub(super) fn new(volume: f32, incoming: Consumer<Tap>) -> Self {
        Self {
            created: Instant::now(),
            beat: AtomicU64::new(0),
            volume: AtomicF32::new(volume),
            incoming: Mutex::new(incoming),
        }
    }

    fn touch(&self) {
        let now = self.created.elapsed().as_micros();
        self.beat.store(now as u64, Ordering::Relaxed);
    }

    /// How long ago the last render call was, or the creation if there was none.
    pub(super) fn idle_time(&self) -> Duration {
        let beat = Duration::from_micros(self.beat.load(Ordering::Relaxed));
        self.created.elapsed().saturating_sub(beat)
    }

    /// Frees the voices that wait for the renderer, which ends them here. Paused ones may stay,
    /// because a paused voice can wait for as long as the user likes.
    pub(super) fn reclaim(&self, taps: &mut Producer<Tap>, keep_paused: bool) {
        let Some(mut incoming) = self.incoming.try_lock() else {
            return;
        };
        for _ in 0..incoming.slots() {
            let Ok(tap) = incoming.pop() else { break };
            if keep_paused && tap.is_paused() {
                // There is room: one was just taken out, and only this thread puts any in.
                let _ = taps.push(tap);
            }
        }
    }
}

/// Mixes the voices of one [`Target`]; owned by an audio callback.
///
/// Made by [`Player::renderer`](super::Player::renderer). [`Self::render`] never allocates, frees,
/// logs or waits. Keep calling it while nothing plays: an output that is silent for
/// [`PlayerConfig::stall_timeout`](super::PlayerConfig::stall_timeout) counts as not running, and gets
/// no new sounds until it is called again.
pub struct Renderer {
    target: Target,
    sample_rate: u32,
    garbage: Producer<Tap>,
    taps: Vec<Tap>,
    shared: Arc<OutputShared>,
    master: Arc<AtomicF32>,
    volume: f32,
    ramps: Ramps,
    mix: Box<[f32]>,
    scratch: Box<[f32]>,
    // Only used when the callback runs at another rate than the player.
    converter: Converter,
}

/// Cubic interpolation between engine frames, for callbacks at another rate.
struct Converter {
    history: [[f32; STEREO]; 4],
    /// The position between `history[1]` and `history[2]`.
    phase: f64,
    /// The next unread frame of the mix buffer.
    next: usize,
    /// How many voices are in the mix buffer.
    voices: usize,
    active: bool,
}

impl Converter {
    fn new() -> Self {
        Self {
            history: [[0.0; STEREO]; 4],
            // Fills the history on the first frame.
            phase: 3.0,
            next: BLOCK,
            voices: 0,
            active: false,
        }
    }

    /// How many voices are in what was mixed but not yet written.
    fn pending(&self) -> usize {
        let in_history = self.history.iter().flatten().any(|&sample| sample != 0.0);
        let in_block = if self.next < BLOCK { self.voices } else { 0 };
        in_block.max(in_history.into())
    }

    fn interpolate(&self) -> [f32; STEREO] {
        let t = self.phase as f32;
        std::array::from_fn(|side| {
            let [a, b, c, d] = self.history.map(|frame| frame[side]);
            let slope = 0.5 * (c - a);
            let curve = a - 2.5 * b + 2.0 * c - 0.5 * d;
            let twist = 0.5 * (d - a) + 1.5 * (b - c);
            ((twist * t + curve) * t + slope) * t + b
        })
    }
}

pub(super) struct RendererParts {
    pub(super) target: Target,
    pub(super) sample_rate: u32,
    pub(super) garbage: Producer<Tap>,
    pub(super) slots: usize,
    pub(super) shared: Arc<OutputShared>,
    pub(super) master: Arc<AtomicF32>,
    pub(super) ramps: Ramps,
}

impl Renderer {
    pub(super) fn new(parts: RendererParts) -> Self {
        Self {
            target: parts.target,
            sample_rate: parts.sample_rate,
            garbage: parts.garbage,
            taps: Vec::with_capacity(parts.slots),
            volume: parts.master.load() * parts.shared.volume.load(),
            shared: parts.shared,
            master: parts.master,
            ramps: parts.ramps,
            mix: vec![0.0; BLOCK * STEREO].into_boxed_slice(),
            scratch: vec![0.0; BLOCK * STEREO].into_boxed_slice(),
            converter: Converter::new(),
        }
    }

    /// Which output this feeds.
    pub fn target(&self) -> Target {
        self.target
    }

    /// The rate voices are decoded at. Rendering at this rate is exact; any other rate is
    /// converted with cubic interpolation.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Whether a voice was playing after the last [`Self::render`], be it a silent part of its sound.
    /// Paused voices do not count. While this is false, calling [`Self::render`] less often than in
    /// real time slows nothing down.
    pub fn is_playing(&self) -> bool {
        self.taps.iter().any(Tap::is_running)
    }

    /// Fills `out` with the mix of every voice of this target and returns how many voices play.
    ///
    /// `out` is interleaved with `channels` channels and is overwritten. Mono gets both sides mixed
    /// down; channels after the second are silent. The sum is not limited, so it can exceed 1.0:
    /// leave that to the mixer, or clamp. When this returns 0, `out` is all silence, so a mixer can
    /// skip it.
    pub fn render(&mut self, out: &mut [f32], channels: u16, sample_rate: u32) -> usize {
        self.shared.touch();
        let channels = usize::from(channels);
        if channels == 0 || sample_rate == 0 {
            out.fill(0.0);
            return self.taps.len();
        }
        let whole = out.len() / channels * channels;
        let (out, rest) = out.split_at_mut(whole);
        rest.fill(0.0);
        if sample_rate == self.sample_rate {
            self.converter.active = false;
            self.render_direct(out, channels)
        } else {
            self.render_converted(out, channels, sample_rate)
        }
    }

    fn render_direct(&mut self, out: &mut [f32], channels: usize) -> usize {
        let mut voices = 0;
        for part in out.chunks_mut(BLOCK * channels) {
            let frames = part.len() / channels;
            voices = voices.max(self.mix_block(frames));
            for (out, frame) in part
                .chunks_exact_mut(channels)
                .zip(self.mix.as_chunks::<STEREO>().0)
            {
                write_frame(out, *frame);
            }
        }
        voices
    }

    fn render_converted(&mut self, out: &mut [f32], channels: usize, rate: u32) -> usize {
        if !self.converter.active {
            self.converter = Converter::new();
            self.converter.active = true;
        }
        let step = f64::from(self.sample_rate) / f64::from(rate);
        let mut voices = self.taps.len().max(self.converter.pending());
        for out in out.chunks_exact_mut(channels) {
            while self.converter.phase >= 1.0 {
                if self.converter.next == BLOCK {
                    self.converter.voices = self.mix_block(BLOCK);
                    voices = voices.max(self.converter.voices);
                    self.converter.next = 0;
                }
                let at = self.converter.next * STEREO;
                self.converter.history.rotate_left(1);
                self.converter.history[3] = [self.mix[at], self.mix[at + 1]];
                self.converter.next += 1;
                self.converter.phase -= 1.0;
            }
            write_frame(out, self.converter.interpolate());
            self.converter.phase += step;
        }
        voices
    }

    /// Mixes `frames` frames into the start of `self.mix` and returns the number of voices in it.
    fn mix_block(&mut self, frames: usize) -> usize {
        // Only taken by the player for an output that did not run; then the next block gets them.
        if let Some(mut incoming) = self.shared.incoming.try_lock() {
            while self.taps.len() < self.taps.capacity() {
                let Ok(tap) = incoming.pop() else {
                    break;
                };
                self.taps.push(tap);
            }
        }
        // The player has let go of this renderer, or is gone.
        let disconnected = self.garbage.is_abandoned();
        let mix = &mut self.mix[..frames * STEREO];
        mix.fill(0.0);
        let voices = self.taps.len();
        let mut index = 0;
        while let Some(tap) = self.taps.get_mut(index) {
            if !tap.dead && !disconnected && tap.mix(mix, &mut self.scratch, self.ramps) {
                index += 1;
                continue;
            }
            if !tap.dead {
                tap.dead = true;
                tap.voice.finish_target(tap.bit);
            }
            // Freeing memory is left to the player's thread. Without room there, try again later.
            if self.garbage.is_full() {
                index += 1;
            } else {
                let tap = self.taps.swap_remove(index);
                if let Err(rtrb::PushError::Full(tap)) = self.garbage.push(tap) {
                    // Cannot happen: only this thread pushes, and there was room.
                    self.taps.push(tap);
                    index += 1;
                }
            }
        }
        let volume = self.master.load() * self.shared.volume.load();
        if voices == 0 {
            // Nothing to hear, so nothing to smooth.
            self.volume = volume;
        }
        for frame in mix.as_chunks_mut::<STEREO>().0 {
            self.volume = approach(self.volume, volume, self.ramps.volume);
            frame[0] *= self.volume;
            frame[1] *= self.volume;
        }
        voices
    }
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field("target", &self.target)
            .field("sample_rate", &self.sample_rate)
            .field("voices", &self.taps.len())
            .finish_non_exhaustive()
    }
}

fn write_frame(out: &mut [f32], [left, right]: [f32; STEREO]) {
    match out {
        [mono] => *mono = (left + right) * 0.5,
        [out_left, out_right, rest @ ..] => {
            *out_left = left;
            *out_right = right;
            rest.fill(0.0);
        }
        [] => {}
    }
}
