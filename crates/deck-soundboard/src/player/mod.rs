//! Playing sounds: voices, their control, and the renderers that audio callbacks pull from.
//!
//! See the [crate documentation](crate#playback) for how the threads divide the work.

mod render;
mod stream;
mod voice;

pub use render::Renderer;

use crate::clip::{Clip, ClipCache, Load, Stamp};
use crate::decode::{DecodeError, duration_to_frames, frames_to_duration};
use crate::model::{Sound, SoundId, Target, Targets};
use crate::resample::RATES;
use deck_core::prelude::Bus;
use parking_lot::Mutex;
use render::{OutputShared, Ramps, RendererParts, Source, Tap};
use rtrb::{Consumer, Producer, RingBuffer};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use stream::StreamJob;
use voice::{AtomicF32, Control, Envelope, VoiceShared};

/// The most voices any setting allows.
pub const MAX_VOICES: usize = 128;

/// The loudest a sound, an output or the master can be set: +12 dB.
pub const MAX_VOLUME: f32 = 4.0;

/// The longest fade. Fading out takes memory for its whole length.
pub const MAX_FADE: Duration = Duration::from_secs(30);

// Too short to hear, long enough to hide a click.
const START_FADE: Duration = Duration::from_millis(1);
const END_FADE: Duration = Duration::from_millis(3);
const PAUSE_FADE: Duration = Duration::from_millis(10);
const VOLUME_TIME: f32 = 0.005;

/// What happens to a new sound when every voice is taken.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VoicePolicy {
    /// The oldest voice stops to make room.
    #[default]
    StealOldest,
    /// [`Player::play`] fails with [`PlayError::VoiceLimit`].
    Refuse,
}

/// How a [`Player`] works. Only the voice limit can change later.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerConfig {
    /// The rate everything is decoded to: use the rate of the mixer.
    pub sample_rate: u32,
    /// Voices that can play at once, 1 to [`MAX_VOICES`].
    pub max_voices: usize,
    /// What to do when they are all taken.
    pub voice_policy: VoicePolicy,
    /// Files up to this length are kept in memory; longer ones are read while they play.
    pub memory_limit: Duration,
    /// Bytes of decoded sounds to keep.
    pub cache_bytes: usize,
    /// How far ahead a streamed sound is decoded.
    pub stream_buffer: Duration,
    /// The fade when a sound is stopped.
    pub stop_fade: Duration,
    /// How often [`PlayerEvent::Progress`] is sent, and how soon the end of a sound is noticed.
    pub progress_interval: Duration,
    /// After this long without a render call, an output counts as not running: it gets no new voices
    /// until it is called again, and voices that only wait for it end with [`EndReason::NoOutput`].
    /// `None` waits forever.
    pub stall_timeout: Option<Duration>,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            max_voices: 32,
            voice_policy: VoicePolicy::StealOldest,
            memory_limit: Duration::from_secs(30),
            cache_bytes: 256 << 20,
            stream_buffer: Duration::from_secs(1),
            stop_fade: Duration::from_millis(15),
            progress_interval: Duration::from_millis(33),
            stall_timeout: Some(Duration::from_secs(3)),
        }
    }
}

/// One playing instance of a sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VoiceId(u64);

/// What to play and how.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayRequest {
    /// Groups voices, for [`Player::stop_sound`] and in events.
    pub sound: SoundId,
    /// The file to play.
    pub file: PathBuf,
    /// Linear gain, 0.0 to [`MAX_VOLUME`].
    pub volume: f32,
    /// Where in the file to start.
    pub trim_start: Duration,
    /// Where in the file to stop; `None` for its end.
    pub trim_end: Option<Duration>,
    /// Fade at the start, up to [`MAX_FADE`].
    pub fade_in: Duration,
    /// Fade before the end, up to [`MAX_FADE`]. A looped sound uses it when it is stopped.
    pub fade_out: Duration,
    /// Start over at the end, until stopped.
    pub looped: bool,
    /// Which outputs hear it.
    pub targets: Targets,
    /// How long the part between the trim points is, if that is known. Only for
    /// [`VoiceInfo::duration`]: a streamed file does not tell before it has been read to its end.
    pub duration: Option<Duration>,
}

impl PlayRequest {
    /// A whole file, once, at full volume, on every output.
    pub fn new(sound: SoundId, file: impl Into<PathBuf>) -> Self {
        Self {
            sound,
            file: file.into(),
            volume: 1.0,
            trim_start: Duration::ZERO,
            trim_end: None,
            fade_in: Duration::ZERO,
            fade_out: Duration::ZERO,
            looped: false,
            targets: Targets::Both,
            duration: None,
        }
    }

    /// A library sound, whose file is at `file`.
    pub fn from_sound(sound: &Sound, file: impl Into<PathBuf>) -> Self {
        Self {
            volume: sound.volume,
            trim_start: sound.trim_start,
            trim_end: sound.trim_end,
            fade_in: sound.fade_in,
            fade_out: sound.fade_out,
            looped: sound.looped,
            targets: sound.targets,
            duration: sound.duration(),
            ..Self::new(sound.id.clone(), file)
        }
    }
}

/// Why a sound did not start.
#[derive(Debug, thiserror::Error)]
pub enum PlayError {
    /// The file is gone or cannot be read.
    #[error("cannot play {}: {source}", path.display())]
    File {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: std::io::Error,
    },
    /// No output the sound should go to has a renderer that is being called.
    #[error("no audio output is running for this sound")]
    NoOutput,
    /// All voices are taken and the policy is [`VoicePolicy::Refuse`].
    #[error("all {0} voices are playing")]
    VoiceLimit(usize),
    /// The trim leaves nothing to play.
    #[error("nothing is left of the sound between its trim points")]
    EmptyRange,
    /// More sounds were started than the output, the only one left for this sound, has taken.
    #[error("the {0:?} output is not taking more sounds")]
    OutputBusy(Target),
    /// The system refused another thread.
    #[error("cannot start a decoder thread: {0}")]
    Thread(std::io::Error),
}

/// How a voice ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    /// It played to its end.
    Completed,
    /// It was stopped.
    Stopped,
    /// It made room for another one.
    Stolen,
    /// The file could not be decoded; what went wrong.
    Failed(String),
    /// Its output went away or is not running.
    NoOutput,
}

/// What a voice is doing.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceInfo {
    /// The voice.
    pub voice: VoiceId,
    /// What it plays.
    pub sound: SoundId,
    /// The outputs it was started on.
    pub targets: Targets,
    /// How far into the trimmed sound it is.
    pub position: Duration,
    /// The length of the trimmed sound; `None` for a streamed file that has not been read to its end,
    /// unless [`PlayRequest::duration`] told.
    pub duration: Option<Duration>,
    /// Whether it starts over at the end.
    pub looped: bool,
    /// Whether it is paused.
    pub paused: bool,
}

impl VoiceInfo {
    /// The position as 0.0 to 1.0, if the length is known.
    pub fn progress(&self) -> Option<f32> {
        let duration = self.duration?.as_secs_f32();
        (duration > 0.0).then(|| (self.position.as_secs_f32() / duration).min(1.0))
    }
}

/// News for the UI.
///
/// A receiver that falls behind misses events; [`Player::voices`] has the whole state.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    /// A voice started.
    Started {
        /// The voice.
        voice: VoiceId,
        /// What it plays.
        sound: SoundId,
    },
    /// Where a playing voice is, every [`PlayerConfig::progress_interval`].
    Progress(VoiceInfo),
    /// A voice was paused.
    Paused(VoiceId),
    /// A voice continues.
    Resumed(VoiceId),
    /// A voice is over.
    Finished {
        /// The voice.
        voice: VoiceId,
        /// What it played.
        sound: SoundId,
        /// How it ended.
        reason: EndReason,
    },
}

struct Voice {
    id: VoiceId,
    sound: SoundId,
    shared: Arc<VoiceShared>,
    targets: Targets,
    looped: bool,
    /// The rate-independent fade when stopped.
    stop_fade: u32,
    /// Set by whoever ends it early.
    end: Option<EndReason>,
}

impl Voice {
    fn is_active(&self) -> bool {
        self.shared.control() < Control::Stop && self.shared.unfinished() != 0
    }

    fn info(&self, rate: u32) -> VoiceInfo {
        let played = self.shared.played.load(Ordering::Relaxed);
        let length = self.shared.length.load(Ordering::Relaxed);
        let position = match (length, self.looped) {
            (0, _) => played,
            (length, true) => played % length,
            (length, false) => played.min(length),
        };
        VoiceInfo {
            voice: self.id,
            sound: self.sound.clone(),
            targets: self.targets,
            position: frames_to_duration(position, rate),
            duration: (length > 0).then(|| frames_to_duration(length, rate)),
            looped: self.looped,
            paused: self.shared.control() == Control::Pause,
        }
    }

    fn stop(&mut self, fade: u32, reason: EndReason) {
        if self.shared.stop(fade) {
            self.end = Some(reason);
        }
    }
}

/// The player's end of a renderer.
struct Output {
    taps: Producer<Tap>,
    garbage: Consumer<Tap>,
    shared: Arc<OutputShared>,
}

impl Output {
    /// Whether the renderer still exists.
    fn is_connected(&self) -> bool {
        !self.garbage.is_abandoned()
    }

    fn is_running(&self, stall_timeout: Option<Duration>) -> bool {
        let idle = self.shared.idle_time();
        self.is_connected() && stall_timeout.is_none_or(|max| idle <= max)
    }
}

#[derive(Default)]
struct State {
    voices: Vec<Voice>,
    outputs: [Option<Output>; Target::ALL.len()],
    last_id: u64,
}

struct Inner {
    config: PlayerConfig,
    max_voices: AtomicUsize,
    state: Mutex<State>,
    master: Arc<AtomicF32>,
    volumes: [AtomicF32; Target::ALL.len()],
    clips: ClipCache,
    events: Bus<PlayerEvent>,
    quit: AtomicBool,
    wake: flume::Sender<()>,
    /// Files that are queued in `clips`, or `None` to end the loader thread.
    loads: flume::Sender<Option<PathBuf>>,
}

/// Plays sounds. Clones control the same player.
///
/// Every method may be called from any ordinary thread; none waits for audio. Playback stops when the
/// last clone is dropped.
#[derive(Clone)]
pub struct Player {
    handle: Arc<Handle>,
}

struct Handle {
    inner: Arc<Inner>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        let inner = &self.inner;
        inner.quit.store(true, Ordering::Release);
        inner.clips.cancelled.store(true, Ordering::Relaxed);
        for voice in &inner.state.lock().voices {
            voice.shared.kill();
        }
        let _ = inner.wake.try_send(());
        let _ = inner.loads.send(None);
        for thread in self.threads.drain(..) {
            // The last clone may be dropped by a subscriber, but never by these threads.
            let _ = thread.join();
        }
    }
}

impl Player {
    /// Starts the threads that load sounds and send events. No audio device is opened: give each
    /// output's callback a [`Renderer`].
    pub fn new(mut config: PlayerConfig) -> std::io::Result<Self> {
        config.sample_rate = config.sample_rate.clamp(8_000, *RATES.end());
        config.max_voices = config.max_voices.clamp(1, MAX_VOICES);
        config.progress_interval = config.progress_interval.max(Duration::from_millis(5));
        let (wake, woken) = flume::bounded(1);
        let (loads, jobs) = flume::unbounded();
        let inner = Arc::new(Inner {
            max_voices: AtomicUsize::new(config.max_voices),
            state: Mutex::default(),
            master: Arc::new(AtomicF32::new(1.0)),
            volumes: [AtomicF32::new(1.0), AtomicF32::new(1.0)],
            clips: ClipCache::new(
                config.sample_rate,
                duration_to_frames(config.memory_limit, config.sample_rate),
                config.cache_bytes,
            ),
            events: Bus::with_capacity(1_024),
            quit: AtomicBool::new(false),
            wake,
            loads,
            config,
        });
        let mut handle = Handle {
            inner: inner.clone(),
            threads: Vec::new(),
        };
        // If the second thread cannot start, dropping `handle` ends the first.
        let watcher = inner.clone();
        handle.threads.push(
            thread::Builder::new()
                .name("soundboard-events".into())
                .spawn(move || watcher.watch(&woken))?,
        );
        handle.threads.push(
            thread::Builder::new()
                .name("soundboard-loader".into())
                .spawn(move || inner.load_all(&jobs))?,
        );
        Ok(Self {
            handle: Arc::new(handle),
        })
    }

    fn inner(&self) -> &Inner {
        &self.handle.inner
    }

    /// The configuration in effect.
    pub fn config(&self) -> &PlayerConfig {
        &self.inner().config
    }

    /// Makes the renderer for one output, to be moved into its audio callback.
    ///
    /// Each target has one renderer. Asking again, for example after the audio device changed,
    /// disconnects the previous one: what it was playing ends.
    pub fn renderer(&self, target: Target) -> Renderer {
        let inner = self.inner();
        // Twice the voices, because those fading out still take a slot.
        let slots = MAX_VOICES * 2;
        let (taps, incoming) = RingBuffer::new(slots);
        let (garbage_tx, garbage) = RingBuffer::new(slots * 2);
        let volume = inner.volumes[target.index()].load();
        let shared = Arc::new(OutputShared::new(volume, incoming));
        let rate = inner.config.sample_rate as f32;
        let renderer = Renderer::new(RendererParts {
            target,
            sample_rate: inner.config.sample_rate,
            garbage: garbage_tx,
            slots,
            shared: shared.clone(),
            master: inner.master.clone(),
            ramps: Ramps {
                pause: 1.0 / (PAUSE_FADE.as_secs_f32() * rate),
                volume: 1.0 - (-1.0 / (VOLUME_TIME * rate)).exp(),
            },
        });
        let output = Output {
            taps,
            garbage,
            shared,
        };
        let mut state = inner.state.lock();
        state.detach(target);
        state.outputs[target.index()] = Some(output);
        drop(state);
        inner.wake();
        renderer
    }

    /// Disconnects the renderer of a target: it falls silent, and what only it played ends.
    pub fn disconnect(&self, target: Target) {
        self.inner().state.lock().detach(target);
        self.inner().wake();
    }

    /// Starts a sound. Returns at once: a file that is not in memory yet is streamed, and loaded in
    /// the background for the next time.
    ///
    /// Outputs that are not running are left out; see [`PlayerConfig::stall_timeout`].
    pub fn play(&self, request: &PlayRequest) -> Result<VoiceId, PlayError> {
        let inner = self.inner();
        let config = &inner.config;
        let rate = config.sample_rate;
        let file_error = |source| PlayError::File {
            path: request.file.clone(),
            source,
        };
        let stamp = Stamp::of(&request.file).map_err(file_error)?;
        if request
            .trim_end
            .is_some_and(|end| end <= request.trim_start)
        {
            return Err(PlayError::EmptyRange);
        }
        let clip = inner.clips.get(&request.file, stamp);
        let frames = |time: Duration| duration_to_frames(time.min(MAX_FADE), rate);
        let fade_out = frames(request.fade_out);
        let trimmed = request.trim_start > Duration::ZERO || request.trim_end.is_some();
        let envelope = Envelope {
            fade_in: frames(request.fade_in.max(START_FADE)),
            fade_out: fade_out.max(frames(END_FADE)),
            seam: if trimmed { frames(END_FADE) } else { 0 },
            looped: request.looped,
        };
        let mut length = request.duration.map_or(0, |d| duration_to_frames(d, rate));
        let mut range = (0, 0);
        if let Some(clip) = &clip {
            range = clip_range(clip, request, rate);
            length = range.1 - range.0;
            if length == 0 {
                return Err(PlayError::EmptyRange);
            }
        }

        let mut state = inner.state.lock();
        state.collect_garbage();
        let output = |target: &Target| state.outputs[target.index()].as_ref();
        let mut targets: Vec<_> = Target::ALL
            .into_iter()
            .filter(|target| request.targets.contains(*target))
            .filter(|t| output(t).is_some_and(|o| o.is_running(config.stall_timeout)))
            .collect();
        let first = targets.first().copied();
        // One that stopped just now may be full. That must not keep the others from playing.
        targets.retain(|target| output(target).is_some_and(|o| !o.taps.is_full()));
        if let (Some(busy), true) = (first, targets.is_empty()) {
            return Err(PlayError::OutputBusy(busy));
        }
        let bits = targets.iter().fold(0, |bits, target| bits | target.bit());
        let Some(targets_used) = Targets::from_bits(bits) else {
            return Err(PlayError::NoOutput);
        };
        let limit = inner.max_voices.load(Ordering::Relaxed);
        let active = state.voices.iter().filter(|v| v.is_active()).count();
        if active >= limit && config.voice_policy == VoicePolicy::Refuse {
            return Err(PlayError::VoiceLimit(limit));
        }

        let shared = Arc::new(VoiceShared::new(bits, clean_volume(request.volume), length));
        let mut taps = Vec::with_capacity(targets.len());
        for (index, &target) in targets.iter().enumerate() {
            let source = match &clip {
                Some(clip) => Source::Clip {
                    clip: clip.clone(),
                    start: range.0,
                    end: range.1,
                    envelope,
                    position: 0,
                    pass: 0,
                },
                None => {
                    let job = StreamJob {
                        file: request.file.clone(),
                        sample_rate: rate,
                        start: request.trim_start,
                        end: request.trim_end,
                        envelope,
                        voice: shared.clone(),
                        buffer: duration_to_frames(config.stream_buffer, rate) as usize,
                    };
                    // On failure, dropping the taps made so far ends their threads.
                    Source::Stream(stream::spawn(job).map_err(PlayError::Thread)?)
                }
            };
            taps.push((target, Tap::new(shared.clone(), target, index == 0, source)));
        }
        for (target, tap) in taps {
            if let Some(output) = &mut state.outputs[target.index()] {
                // There is room: it was checked above, and only the holder of `state` takes any.
                let _ = output.taps.push(tap);
            }
        }

        let excess = (active + 1).saturating_sub(limit);
        let fade = frames(config.stop_fade.min(END_FADE)) as u32;
        for voice in state
            .voices
            .iter_mut()
            .filter(|v| v.is_active())
            .take(excess)
        {
            voice.stop(fade, EndReason::Stolen);
        }
        state.last_id += 1;
        let id = VoiceId(state.last_id);
        let stop_fade = match request.looped {
            // The end of a loop is where it is stopped, so that is where it fades out.
            true => fade_out.max(frames(config.stop_fade)),
            false => frames(config.stop_fade),
        };
        state.voices.push(Voice {
            id,
            sound: request.sound.clone(),
            shared,
            targets: targets_used,
            looped: request.looped,
            stop_fade: stop_fade as u32,
            end: None,
        });
        inner.events.publish(PlayerEvent::Started {
            voice: id,
            sound: request.sound.clone(),
        });
        drop(state);
        inner.wake();
        if clip.is_none() {
            inner.queue(&request.file, Load::Wanted);
        }
        Ok(id)
    }

    /// Decodes a file into memory in the background, if it is short enough and there is room, so that
    /// it starts without delay.
    pub fn preload(&self, file: impl Into<PathBuf>) {
        self.inner().queue(&file.into(), Load::Ahead);
    }

    /// Like [`Self::preload`], but waits for it and makes room by dropping other sounds. Returns
    /// whether the file is in memory; `false` means that it is too long and will be streamed.
    pub fn load(&self, file: impl AsRef<Path>) -> Result<bool, DecodeError> {
        let file = file.as_ref();
        let clips = &self.inner().clips;
        let stamp = Stamp::of(file).map_err(|source| DecodeError::Io {
            path: file.to_owned(),
            source,
        })?;
        if clips.get(file, stamp).is_some() {
            return Ok(true);
        }
        clips.begin(file, stamp);
        clips.load(file, stamp)
    }

    /// Drops a file from memory, or keeps it out if it is being loaded. Voices playing it are not
    /// affected.
    pub fn forget(&self, file: impl AsRef<Path>) {
        self.inner().clips.forget(file.as_ref());
    }

    /// Bytes of decoded sounds in memory.
    pub fn cached_bytes(&self) -> usize {
        self.inner().clips.bytes()
    }

    /// Stops one voice with a short fade. Returns whether it was playing.
    pub fn stop(&self, voice: VoiceId) -> bool {
        self.stop_where(|v| v.id == voice, None) > 0
    }

    /// Stops every voice of a sound and returns how many there were.
    pub fn stop_sound(&self, sound: &SoundId) -> usize {
        self.stop_where(|v| v.sound == *sound, None)
    }

    /// Stops everything, always with the short fade, and returns how many voices there were.
    pub fn stop_all(&self) -> usize {
        let config = &self.inner().config;
        let fade = duration_to_frames(config.stop_fade.min(MAX_FADE), config.sample_rate);
        self.stop_where(|_| true, Some(fade as u32))
    }

    fn stop_where(&self, matches: impl Fn(&Voice) -> bool, fade: Option<u32>) -> usize {
        let mut state = self.inner().state.lock();
        let mut stopped = 0;
        for voice in state
            .voices
            .iter_mut()
            .filter(|v| v.is_active() && matches(v))
        {
            voice.stop(fade.unwrap_or(voice.stop_fade), EndReason::Stopped);
            stopped += 1;
        }
        stopped
    }

    /// Pauses a voice. Returns whether it was playing.
    pub fn pause(&self, voice: VoiceId) -> bool {
        self.set_paused(|v| v.id == voice, true) > 0
    }

    /// Continues a paused voice. Returns whether it was paused.
    pub fn resume(&self, voice: VoiceId) -> bool {
        self.set_paused(|v| v.id == voice, false) > 0
    }

    /// Pauses everything and returns how many voices that changed.
    pub fn pause_all(&self) -> usize {
        self.set_paused(|_| true, true)
    }

    /// Continues everything and returns how many voices that changed.
    pub fn resume_all(&self) -> usize {
        self.set_paused(|_| true, false)
    }

    fn set_paused(&self, matches: impl Fn(&Voice) -> bool, paused: bool) -> usize {
        let inner = self.inner();
        let state = inner.state.lock();
        let mut changed = 0;
        for voice in state.voices.iter().filter(|v| matches(v)) {
            if voice.shared.set_paused(paused) {
                changed += 1;
                inner.events.publish(if paused {
                    PlayerEvent::Paused(voice.id)
                } else {
                    PlayerEvent::Resumed(voice.id)
                });
            }
        }
        changed
    }

    /// Changes the volume of a voice while it plays. Returns whether it exists.
    pub fn set_volume(&self, voice: VoiceId, volume: f32) -> bool {
        self.set_volume_where(|v| v.id == voice, volume) > 0
    }

    /// Changes the volume of every voice of a sound and returns how many there are.
    pub fn set_sound_volume(&self, sound: &SoundId, volume: f32) -> usize {
        self.set_volume_where(|v| v.sound == *sound, volume)
    }

    fn set_volume_where(&self, matches: impl Fn(&Voice) -> bool, volume: f32) -> usize {
        let state = self.inner().state.lock();
        let voices = state.voices.iter().filter(|v| matches(v));
        voices
            .map(|voice| voice.shared.volume.store(clean_volume(volume)))
            .count()
    }

    /// Sets the volume of everything, 0.0 to [`MAX_VOLUME`].
    pub fn set_master_volume(&self, volume: f32) {
        self.inner().master.store(clean_volume(volume));
    }

    /// The volume of everything.
    pub fn master_volume(&self) -> f32 {
        self.inner().master.load()
    }

    /// Sets the volume of one output, 0.0 to [`MAX_VOLUME`]. Kept when its renderer is replaced.
    pub fn set_output_volume(&self, target: Target, volume: f32) {
        let inner = self.inner();
        let volume = clean_volume(volume);
        let state = inner.state.lock();
        inner.volumes[target.index()].store(volume);
        if let Some(output) = &state.outputs[target.index()] {
            output.shared.volume.store(volume);
        }
    }

    /// Changes how many voices can play at once. Voices over the limit keep playing.
    pub fn set_max_voices(&self, voices: usize) {
        self.inner()
            .max_voices
            .store(voices.clamp(1, MAX_VOICES), Ordering::Relaxed);
    }

    /// The voices that are playing or paused, oldest first. Those fading out are not listed.
    pub fn voices(&self) -> Vec<VoiceInfo> {
        let inner = self.inner();
        let state = inner.state.lock();
        let active = state.voices.iter().filter(|v| v.is_active());
        active.map(|v| v.info(inner.config.sample_rate)).collect()
    }

    /// Whether any voice of a sound is playing or paused.
    pub fn is_playing(&self, sound: &SoundId) -> bool {
        let state = self.inner().state.lock();
        state
            .voices
            .iter()
            .any(|v| v.sound == *sound && v.is_active())
    }

    /// Whether a voice is playing or paused.
    pub fn is_voice_active(&self, voice: VoiceId) -> bool {
        let state = self.inner().state.lock();
        state.voices.iter().any(|v| v.id == voice && v.is_active())
    }

    /// Receives every [`PlayerEvent`] from now on.
    pub fn subscribe(&self) -> flume::Receiver<PlayerEvent> {
        self.inner().events.subscribe()
    }
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player")
            .field("config", self.config())
            .field("voices", &self.voices().len())
            .finish_non_exhaustive()
    }
}

/// The frames of a clip between the trim points.
fn clip_range(clip: &Clip, request: &PlayRequest, rate: u32) -> (u64, u64) {
    let end = request.trim_end.map_or(clip.frames(), |end| {
        duration_to_frames(end, rate).min(clip.frames())
    });
    (duration_to_frames(request.trim_start, rate).min(end), end)
}

fn clean_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, MAX_VOLUME)
    } else {
        0.0
    }
}

impl State {
    /// Lets go of a renderer. It notices, and stops playing what it has.
    fn detach(&mut self, target: Target) {
        let Some(mut output) = self.outputs[target.index()].take() else {
            return;
        };
        output.shared.reclaim(&mut output.taps, false);
        for voice in &mut self.voices {
            if voice.shared.unfinished() == target.bit() {
                voice.end.get_or_insert(EndReason::NoOutput);
            }
            voice.shared.finish_target(target.bit());
        }
    }

    /// Frees what the renderers are done with.
    fn collect_garbage(&mut self) {
        for output in self.outputs.iter_mut().flatten() {
            while let Ok(tap) = output.garbage.pop() {
                drop(tap);
            }
        }
    }
}

impl Inner {
    fn queue(&self, file: &Path, why: Load) {
        if self.clips.queue(file, why) {
            let _ = self.loads.send(Some(file.to_owned()));
        }
    }

    fn wake(&self) {
        // A full queue means that it is about to wake up anyway.
        let _ = self.wake.try_send(());
    }

    /// The event thread: sleeps while nothing plays.
    fn watch(&self, woken: &flume::Receiver<()>) {
        while !self.quit.load(Ordering::Acquire) {
            if self.tick() {
                let _ = woken.recv_timeout(self.config.progress_interval);
            } else {
                let _ = woken.recv();
            }
        }
        self.state.lock().collect_garbage();
    }

    /// Notices what the renderers did. Returns whether there is more to watch.
    fn tick(&self) -> bool {
        let mut state = self.state.lock();
        state.collect_garbage();
        let mut stalled = 0u8;
        for target in Target::ALL {
            let slot = &mut state.outputs[target.index()];
            let Some(output) = slot else {
                stalled |= target.bit();
                continue;
            };
            if output.is_running(self.config.stall_timeout) {
                continue;
            }
            stalled |= target.bit();
            if output.is_connected() {
                output.shared.reclaim(&mut output.taps, true);
            } else {
                // The renderer is gone. Dropping this end drops the taps it never took.
                *slot = None;
            }
        }
        let rate = self.config.sample_rate;
        state.voices.retain_mut(|voice| {
            let unfinished = voice.shared.unfinished();
            if unfinished != 0 {
                let paused = voice.shared.control() == Control::Pause;
                if unfinished & !stalled != 0 || paused {
                    if voice.is_active() && !paused {
                        self.events.publish(PlayerEvent::Progress(voice.info(rate)));
                    }
                    return true;
                }
                voice.shared.kill();
                // If it was heard to the end elsewhere, that is how it ended.
                if unfinished == voice.targets.bits() {
                    voice.end.get_or_insert(EndReason::NoOutput);
                }
            }
            let failure = voice.shared.error.lock().take();
            let reason = match (failure, voice.end.take()) {
                (Some(error), _) => EndReason::Failed(error),
                (None, Some(reason)) => reason,
                (None, None) if voice.shared.completed.load(Ordering::Relaxed) => {
                    EndReason::Completed
                }
                (None, None) => EndReason::NoOutput,
            };
            let underruns = voice.shared.underruns.load(Ordering::Relaxed);
            if underruns > 0 {
                log::warn!(
                    "{}: the decoder was late {underruns} times",
                    voice.sound.as_str()
                );
            }
            self.events.publish(PlayerEvent::Finished {
                voice: voice.id,
                sound: voice.sound.clone(),
                reason,
            });
            false
        });
        !state.voices.is_empty()
    }

    /// The loader thread.
    fn load_all(&self, jobs: &flume::Receiver<Option<PathBuf>>) {
        // `None` is the end; the senders live as long as `self`.
        while let Ok(Some(path)) = jobs.recv() {
            if self.quit.load(Ordering::Acquire) {
                return;
            }
            let stamp = Stamp::of(&path).ok();
            if self.clips.begin_queued(&path, stamp)
                && let Some(stamp) = stamp
                && let Err(error) = self.clips.load(&path, stamp)
            {
                log::warn!("cannot load a sound: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests;
