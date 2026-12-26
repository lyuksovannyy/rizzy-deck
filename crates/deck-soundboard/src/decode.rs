//! Reading sound files: probing, decoding to stereo, seeking and trimming.
//!
//! Everything here runs on ordinary threads. [`SoundReader`] is the one path every consumer uses:
//! short clips are collected from it, long ones are streamed from it, and waveforms are scanned
//! from it, so all of them hear the same samples.
//!
//! # Formats
//!
//! Symphonia decodes MP3, WAV (PCM, float, ADPCM, A-law and mu-law), AIFF, FLAC, Ogg Vorbis, ALAC and
//! AAC-LC (`.aac`, `.m4a`, `.mp4`), and audio tracks in Matroska and WebM. Symphonia has no Opus decoder
//! of its own; the pure-Rust `symphonia-opus` adds it, so `.opus` and Opus in Ogg or WebM work too.
//! Encoder padding is cut off where the file states it, so MP3, Vorbis and Opus files loop without a gap;
//! AAC keeps about 25 ms of silence at its start, because Symphonia does not read its edit list.
//! Not supported: WMA, AC-3, MIDI, and AAC with gain control or prediction. HE-AAC is decoded, if at
//! all, without its high band. Such files give [`DecodeError::Unsupported`].

use crate::resample::{RATES, ResampleError, STEREO, StreamResampler};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use symphonia::core::audio::{Channels, GenericAudioBufferRef, Position};
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::{FORMAT_ID_MKV, FORMAT_ID_OGG};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTag};
use symphonia::core::units::{TimeBase, Timestamp};

/// File extensions worth offering in a file dialog. The content decides what a file really is.
pub const EXTENSIONS: &[&str] = &[
    "mp3", "wav", "flac", "ogg", "oga", "opus", "m4a", "aac", "mp4", "aif", "aiff", "mka", "webm",
];

/// Why a sound file cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    /// The file cannot be read.
    #[error("cannot read {}: {source}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: std::io::Error,
    },
    /// The container or codec is not one this crate decodes.
    #[error(
        "{} is not a supported sound file ({reason}); use MP3, WAV, AIFF, FLAC, Ogg Vorbis, Opus, or \
         AAC-LC in M4A",
        path.display()
    )]
    Unsupported {
        /// The file.
        path: PathBuf,
        /// What the decoder said.
        reason: String,
    },
    /// The file has a known format but is damaged.
    #[error("{} is damaged: {reason}", path.display())]
    Damaged {
        /// The file.
        path: PathBuf,
        /// What the decoder said.
        reason: String,
    },
    /// The file decodes to no audio at all.
    #[error("{} contains no audio", .0.display())]
    Empty(PathBuf),
    /// The sample rate cannot be converted.
    #[error(transparent)]
    Resample(#[from] ResampleError),
}

/// What is known about a sound file without decoding all of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundInfo {
    /// The length, when the file states it. A [`Waveform`](crate::Waveform) knows it exactly.
    #[serde(with = "crate::model::optional_seconds")]
    pub duration: Option<Duration>,
    /// Frames per second.
    pub sample_rate: u32,
    /// Channels in the file. Playback is always stereo.
    pub channels: u16,
    /// The container, such as `ogg`.
    pub container: String,
    /// The codec, such as `vorbis`.
    pub codec: String,
    /// The title tag.
    pub title: Option<String>,
    /// The artist tag.
    pub artist: Option<String>,
}

/// Reads the format, length and tags of a file, and decodes its first packet to be sure it plays.
pub fn probe(path: impl AsRef<Path>) -> Result<SoundInfo, DecodeError> {
    let path = path.as_ref();
    guard(path, || Ok(FileDecoder::open(path)?.info()))
}

/// Runs a decoder on untrusted input, turning a panic inside it into an error.
pub(crate) fn guard<T>(
    path: &Path,
    work: impl FnOnce() -> Result<T, DecodeError>,
) -> Result<T, DecodeError> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| {
        Err(DecodeError::Damaged {
            path: path.to_owned(),
            reason: "the decoder failed on it".into(),
        })
    })
}

fn codecs() -> &'static CodecRegistry {
    static CODECS: OnceLock<CodecRegistry> = OnceLock::new();
    CODECS.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        // Preferred, because `FileDecoder` makes up for it not trimming the encoder's padding.
        registry.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Preferred);
        registry
    })
}

/// Decodes a file to interleaved stereo at the file's own rate.
struct FileDecoder {
    path: PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    time_base: Option<TimeBase>,
    // Added to a frame index to get the container's timestamp.
    start_ts: i64,
    rate: u32,
    channels: u16,
    duration: Option<Duration>,
    raw: Vec<f32>,
    stereo: Vec<f32>,
    // The file frame `stereo` starts at.
    block_start: u64,
    // `stereo` holds a block that has not been handed out.
    ready: bool,
    // The next block's position comes from its timestamp rather than from counting.
    resync: bool,
    // The decoder leaves it to us to cut off what the packet says is padding.
    trims: bool,
    // Encoder delay still to be dropped, for containers that do not mark it on the packets.
    lead_in: usize,
    next_frame: u64,
}

impl FileDecoder {
    /// Packets in a row that may fail before the file counts as damaged.
    const MAX_BAD_PACKETS: u32 = 100;

    fn open(path: &Path) -> Result<Self, DecodeError> {
        let file = File::open(path).map_err(|source| DecodeError::Io {
            path: path.to_owned(),
            source,
        })?;
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(&extension.to_ascii_lowercase());
        }
        let unsupported = |reason: String| DecodeError::Unsupported {
            path: path.to_owned(),
            reason,
        };
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|error| match error {
                // Running out of data while looking for a known header.
                SymphoniaError::IoError(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    unsupported("no known format found".into())
                }
                other => open_error(path, other),
            })?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| unsupported("it has no audio track".into()))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or_else(|| unsupported("its audio codec is unknown".into()))?;
        let decoder = codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|error| open_error(path, error))?;
        let time_base = track.time_base;
        let is_opus = params.codec == CODEC_ID_OPUS;
        // How many frames to drop from the start, as 16 bits after "OpusHead", the version and the
        // channel count. Symphonia has it on the track but not on the packets. In MP4 it has the bytes
        // the wrong way round (0.6.1), so there the 6 ms stay.
        let container = format.format_info().format;
        let lead_in = match params.extra_data.as_deref() {
            Some(
                [
                    b'O',
                    b'p',
                    b'u',
                    b's',
                    b'H',
                    b'e',
                    b'a',
                    b'd',
                    _,
                    _,
                    low,
                    high,
                    ..,
                ],
            ) if is_opus && [FORMAT_ID_MKV, FORMAT_ID_OGG].contains(&container) => {
                u16::from_le_bytes([*low, *high])
            }
            _ => 0,
        };
        // Ogg counts those frames in its timestamps, Matroska does not.
        let counted = if container == FORMAT_ID_OGG {
            lead_in
        } else {
            0
        };
        let media = format.media_info();
        let media_duration = media
            .duration
            .zip(media.time_base)
            .and_then(|(length, base)| to_duration(base, length));
        let stated_rate = params.sample_rate;
        let duration = match (track.duration, time_base, track.num_frames, stated_rate) {
            (Some(length), Some(base), _, _) => to_duration(base, length),
            (_, _, Some(frames), Some(rate)) if rate > 0 => Some(frames_to_duration(frames, rate)),
            _ => media_duration,
        };
        // Opus always counts at 48 kHz.
        let duration =
            duration.map(|d| d.saturating_sub(frames_to_duration(counted.into(), 48_000)));
        let mut this = Self {
            path: path.to_owned(),
            track: track.id,
            time_base,
            start_ts: track.start_ts.get().max(0) + i64::from(counted),
            rate: 0,
            channels: 0,
            duration,
            raw: Vec::new(),
            stereo: Vec::new(),
            block_start: 0,
            ready: false,
            resync: false,
            trims: is_opus,
            lead_in: lead_in.into(),
            next_frame: 0,
            format,
            decoder,
        };
        // The headers can be wrong or silent about the rate; decoded audio is not.
        if !this.decode_block()? {
            return Err(DecodeError::Empty(path.to_owned()));
        }
        this.ready = true;
        Ok(this)
    }

    fn info(&mut self) -> SoundInfo {
        let (mut title, mut artist) = (None, None);
        let mut metadata = self.format.metadata();
        if let Some(revision) = metadata.skip_to_latest() {
            read_tags(revision, &mut title, &mut artist);
        }
        SoundInfo {
            duration: self.duration,
            sample_rate: self.rate,
            channels: self.channels,
            container: self.format.format_info().short_name.to_owned(),
            codec: self.decoder.codec_info().short_name.to_owned(),
            title,
            artist,
        }
    }

    /// Makes the next block of audio current; `false` at the end of the file.
    fn next_block(&mut self) -> Result<bool, DecodeError> {
        if std::mem::take(&mut self.ready) {
            return Ok(true);
        }
        self.decode_block()
    }

    fn decode_block(&mut self) -> Result<bool, DecodeError> {
        let mut bad = 0;
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(false),
                // Symphonia reports a file cut off in the middle this way: play what there is.
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::ResetRequired) => {
                    log::warn!(
                        "{}: only the first of several chained streams is played",
                        self.path.display()
                    );
                    return Ok(false);
                }
                Err(error) => return Err(stream_error(&self.path, error)),
            };
            if packet.track_id != self.track {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => decoded,
                Err(SymphoniaError::DecodeError(reason)) => {
                    bad += 1;
                    if bad > Self::MAX_BAD_PACKETS {
                        return Err(DecodeError::Damaged {
                            path: self.path.clone(),
                            reason: reason.into(),
                        });
                    }
                    continue;
                }
                Err(error) => return Err(stream_error(&self.path, error)),
            };
            if decoded.frames() == 0 {
                continue;
            }
            let rate = decoded.spec().rate();
            let channels = decoded.spec().channels().count();
            if rate == 0 || channels == 0 {
                return Err(DecodeError::Damaged {
                    path: self.path.clone(),
                    reason: "it has no sample rate or no channels".into(),
                });
            }
            // Whatever comes later allocates by the rate, and the header can state anything.
            if !RATES.contains(&rate) {
                return Err(DecodeError::Unsupported {
                    path: self.path.clone(),
                    reason: format!("it has a sample rate of {rate} Hz"),
                });
            }
            if self.rate != 0 && self.rate != rate {
                return Err(DecodeError::Unsupported {
                    path: self.path.clone(),
                    reason: format!("its sample rate changes from {} to {rate} Hz", self.rate),
                });
            }
            self.rate = rate;
            self.channels = u16::try_from(channels).unwrap_or(u16::MAX);
            to_stereo(&decoded, &mut self.raw, &mut self.stereo);
            if self.trims {
                let trim = |ticks: symphonia::core::units::Duration| ticks.get() as usize * STEREO;
                let keep = self.stereo.len().saturating_sub(trim(packet.trim_end));
                self.stereo.truncate(keep);
                self.stereo.drain(..trim(packet.trim_start).min(keep));
            }
            let lead_in = self.lead_in.min(self.stereo.len() / STEREO);
            self.stereo.drain(..lead_in * STEREO);
            self.lead_in -= lead_in;
            if self.stereo.is_empty() {
                continue;
            }
            let frames = (self.stereo.len() / STEREO) as u64;
            if std::mem::take(&mut self.resync) {
                let ts = packet.pts.get() - self.start_ts;
                let ts = ts.saturating_add_unsigned(packet.trim_start.get());
                self.next_frame = u64::try_from(self.ts_to_frame(ts)).unwrap_or(0);
            }
            self.block_start = self.next_frame;
            self.next_frame += frames;
            return Ok(true);
        }
    }

    /// Positions the file at or before `frame`; the caller drops what comes before it.
    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        // Codecs need a run-up before their output is right again; 80 ms is what Opus asks for.
        let target = frame.saturating_sub(u64::from(self.rate) / 10);
        if target > 0 && self.has_exact_timestamps() && self.try_seek(target, frame) {
            return Ok(());
        }
        // Reopening gives exactly the samples of the first pass, which seeking to 0 may not.
        *self = Self::open(&self.path)?;
        Ok(())
    }

    /// Whether timestamps tell positions to within a few frames. Those of Matroska are rounded to
    /// milliseconds, so there the only way to be exact is to count from the start.
    fn has_exact_timestamps(&self) -> bool {
        self.time_base.is_none_or(|base| {
            u64::from(base.numer.get()) * u64::from(self.rate) <= 4 * u64::from(base.denom.get())
        })
    }

    /// Seeks to `target` and checks that what comes next is not already past `frame`: a demuxer can
    /// get it wrong, as that of Symphonia 0.6.1 does for ADPCM.
    fn try_seek(&mut self, target: u64, frame: u64) -> bool {
        let Some(ts) = self.frame_to_ts(target) else {
            return false;
        };
        let to = SeekTo::Timestamp {
            ts: Timestamp::new(ts.saturating_add(self.start_ts)),
            track_id: self.track,
        };
        if let Err(error) = self.format.seek(SeekMode::Accurate, to) {
            log::debug!("{}: cannot seek: {error}", self.path.display());
            return false;
        }
        self.decoder.reset();
        self.resync = true;
        self.ready = matches!(self.decode_block(), Ok(true)) && self.block_start <= frame;
        self.ready
    }

    fn ts_to_frame(&self, ts: i64) -> i64 {
        let Some(base) = self.time_base else {
            return ts;
        };
        let numerator = i128::from(ts) * i128::from(base.numer.get()) * i128::from(self.rate);
        let denominator = i128::from(base.denom.get());
        let rounded = (numerator + denominator / 2).div_euclid(denominator);
        i64::try_from(rounded).unwrap_or(0)
    }

    fn frame_to_ts(&self, frame: u64) -> Option<i64> {
        let Some(base) = self.time_base else {
            return i64::try_from(frame).ok();
        };
        let ts = u128::from(frame) * u128::from(base.denom.get())
            / (u128::from(base.numer.get()) * u128::from(self.rate));
        i64::try_from(ts).ok()
    }
}

fn to_duration(base: TimeBase, length: symphonia::core::units::Duration) -> Option<Duration> {
    let time = base.calc_duration(length)?;
    Duration::try_from_secs_f64(time.as_secs_f64()).ok()
}

fn open_error(path: &Path, error: SymphoniaError) -> DecodeError {
    match error {
        SymphoniaError::Unsupported(reason) => DecodeError::Unsupported {
            path: path.to_owned(),
            reason: reason.into(),
        },
        other => stream_error(path, other),
    }
}

fn stream_error(path: &Path, error: SymphoniaError) -> DecodeError {
    let path = path.to_owned();
    match error {
        SymphoniaError::IoError(source) => DecodeError::Io { path, source },
        SymphoniaError::Unsupported(reason) => DecodeError::Unsupported {
            path,
            reason: reason.into(),
        },
        other => DecodeError::Damaged {
            path,
            reason: other.to_string(),
        },
    }
}

fn read_tags(revision: &MetadataRevision, title: &mut Option<String>, artist: &mut Option<String>) {
    let tags = revision
        .media
        .tags
        .iter()
        .chain(revision.per_track.iter().flat_map(|t| &t.metadata.tags));
    for tag in tags {
        let (slot, value) = match &tag.std {
            Some(StandardTag::TrackTitle(value)) => (&mut *title, value),
            Some(StandardTag::Artist(value)) => (&mut *artist, value),
            _ => continue,
        };
        let value = value.trim_matches(|c: char| c.is_whitespace() || c == '\0');
        if slot.is_none() && !value.is_empty() {
            *slot = Some(value.to_owned());
        }
    }
}

/// How much of a channel goes to the left and right.
fn channel_gains(position: Position) -> [f32; 2] {
    const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let left = Position::FRONT_LEFT | Position::FRONT_LEFT_CENTER | Position::FRONT_LEFT_WIDE;
    let right = Position::FRONT_RIGHT | Position::FRONT_RIGHT_CENTER | Position::FRONT_RIGHT_WIDE;
    let low = Position::LFE1 | Position::LFE2;
    let side_left = Position::REAR_LEFT
        | Position::SIDE_LEFT
        | Position::TOP_FRONT_LEFT
        | Position::TOP_REAR_LEFT
        | Position::TOP_SIDE_LEFT
        | Position::BOTTOM_FRONT_LEFT;
    let side_right = Position::REAR_RIGHT
        | Position::SIDE_RIGHT
        | Position::TOP_FRONT_RIGHT
        | Position::TOP_REAR_RIGHT
        | Position::TOP_SIDE_RIGHT
        | Position::BOTTOM_FRONT_RIGHT;
    if left.contains(position) {
        [1.0, 0.0]
    } else if right.contains(position) {
        [0.0, 1.0]
    } else if low.contains(position) {
        [0.0, 0.0]
    } else if side_left.contains(position) {
        [HALF_POWER, 0.0]
    } else if side_right.contains(position) {
        [0.0, HALF_POWER]
    } else {
        [HALF_POWER, HALF_POWER]
    }
}

fn to_stereo(decoded: &GenericAudioBufferRef<'_>, raw: &mut Vec<f32>, stereo: &mut Vec<f32>) {
    decoded.copy_to_vec_interleaved(raw);
    // Float files can hold anything, and one NaN would silence the whole mix.
    for sample in raw.iter_mut() {
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
    mix_to_stereo(raw, decoded.spec().channels(), stereo);
}

fn mix_to_stereo(raw: &[f32], channels: &Channels, stereo: &mut Vec<f32>) {
    stereo.clear();
    match channels.count() {
        0 => {}
        1 => stereo.extend(raw.iter().flat_map(|&s| [s, s])),
        2 => stereo.extend_from_slice(raw),
        count => {
            let mut gains = vec![[0.0f32; 2]; count];
            match channels {
                Channels::Positioned(positions) => {
                    for (slot, position) in gains.iter_mut().zip(positions.iter()) {
                        *slot = channel_gains(position);
                    }
                }
                // Unnamed channels: the first two are the usual pair.
                _ => {
                    gains[0] = [1.0, 0.0];
                    gains[1] = [0.0, 1.0];
                }
            }
            // Scaled so that full-scale channels cannot clip.
            let sum = |side: usize| gains.iter().map(|g| g[side]).sum::<f32>();
            let scale = 1.0 / sum(0).max(sum(1)).max(1.0);
            stereo.extend(raw.chunks_exact(count).flat_map(|frame| {
                let mut out = [0.0f32; 2];
                for (sample, gain) in frame.iter().zip(&gains) {
                    out[0] += sample * gain[0];
                    out[1] += sample * gain[1];
                }
                [out[0] * scale, out[1] * scale]
            }));
        }
    }
}

/// `frames` at `rate` as a time.
pub(crate) fn frames_to_duration(frames: u64, rate: u32) -> Duration {
    let rate = u64::from(rate.max(1));
    Duration::from_secs(frames / rate)
        + Duration::from_nanos((frames % rate) * 1_000_000_000 / rate)
}

/// The nearest whole number of frames in `duration` at `rate`.
pub(crate) fn duration_to_frames(duration: Duration, rate: u32) -> u64 {
    let frames = (duration.as_nanos() * u128::from(rate) + 500_000_000) / 1_000_000_000;
    u64::try_from(frames).unwrap_or(u64::MAX)
}

/// Decodes part of a sound file to interleaved stereo `f32` at a chosen rate.
///
/// ```no_run
/// use deck_soundboard::SoundReader;
/// # fn main() -> Result<(), deck_soundboard::DecodeError> {
/// let mut reader = SoundReader::open("airhorn.mp3", 48_000)?;
/// while let Some(samples) = reader.next_block()? {
///     println!("{} frames", samples.len() / 2);
/// }
/// # Ok(())
/// # }
/// ```
pub struct SoundReader {
    decoder: FileDecoder,
    resampler: StreamResampler,
    start: u64,
    end: Option<u64>,
    out: Vec<f32>,
    finished: bool,
}

impl SoundReader {
    /// Opens a whole file.
    pub fn open(path: impl AsRef<Path>, sample_rate: u32) -> Result<Self, DecodeError> {
        Self::open_range(path, sample_rate, Duration::ZERO, None)
    }

    /// Opens the part of a file from `start` to `end`, both measured from the start of the file.
    pub fn open_range(
        path: impl AsRef<Path>,
        sample_rate: u32,
        start: Duration,
        end: Option<Duration>,
    ) -> Result<Self, DecodeError> {
        let mut decoder = FileDecoder::open(path.as_ref())?;
        let resampler = StreamResampler::new(decoder.rate, sample_rate)?;
        let start = duration_to_frames(start, decoder.rate);
        let end = end.map(|end| duration_to_frames(end, decoder.rate));
        if start > 0 {
            decoder.seek(start)?;
        }
        Ok(Self {
            decoder,
            resampler,
            start,
            end,
            out: Vec::new(),
            finished: false,
        })
    }

    /// What the file says about itself.
    pub fn info(&mut self) -> SoundInfo {
        self.decoder.info()
    }

    /// The next piece of audio, never empty, or `None` at the end.
    pub fn next_block(&mut self) -> Result<Option<&[f32]>, DecodeError> {
        self.out.clear();
        while self.out.is_empty() {
            if self.finished {
                return Ok(None);
            }
            let past_end =
                self.end.is_some_and(|end| self.decoder.next_frame >= end) && !self.decoder.ready;
            if past_end || !self.decoder.next_block()? {
                self.resampler.finish(&mut self.out)?;
                self.finished = true;
                continue;
            }
            let block = &self.decoder.stereo;
            let first = self.decoder.block_start;
            let frames = (block.len() / STEREO) as u64;
            let from = self.start.saturating_sub(first).min(frames);
            let to = self
                .end
                .map_or(frames, |end| end.saturating_sub(first).min(frames));
            if from < to {
                let part = &block[from as usize * STEREO..to as usize * STEREO];
                self.resampler.push(part, &mut self.out)?;
            }
        }
        Ok(Some(&self.out))
    }

    /// Goes back to the start of the range.
    pub fn rewind(&mut self) -> Result<(), DecodeError> {
        self.decoder.seek(self.start)?;
        self.resampler.reset();
        self.finished = false;
        Ok(())
    }

    /// Reads the rest of the range into memory, or `None` if it is longer than `max_frames`.
    pub fn read_to_end(&mut self, max_frames: u64) -> Result<Option<Vec<f32>>, DecodeError> {
        let mut samples = Vec::new();
        while let Some(block) = self.next_block()? {
            if ((samples.len() + block.len()) / STEREO) as u64 > max_frames {
                return Ok(None);
            }
            samples.extend_from_slice(block);
        }
        Ok(Some(samples))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{WavFixture, ramp_wav};

    fn read(path: &Path, rate: u32, start: Duration, end: Option<Duration>) -> Vec<f32> {
        SoundReader::open_range(path, rate, start, end)
            .unwrap()
            .read_to_end(u64::MAX)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn a_wav_decodes_to_its_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), "ramp.wav", 48_000, 2, 5_000);
        let samples = read(&path, 48_000, Duration::ZERO, None);
        assert_eq!(samples.len(), 10_000);
        for (i, frame) in samples.chunks(2).enumerate() {
            let expected = WavFixture::ramp_value(i) as f32 / 32768.0;
            assert_eq!(frame, [expected, -expected], "frame {i}");
        }
        let info = probe(&path).unwrap();
        assert_eq!((info.sample_rate, info.channels), (48_000, 2));
        assert_eq!(info.duration, Some(frames_to_duration(5_000, 48_000)));
        assert_eq!(info.container, "wave");
    }

    #[test]
    fn mono_fills_both_sides_and_is_resampled() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), "mono.wav", 24_000, 1, 2_400);
        let samples = read(&path, 48_000, Duration::ZERO, None);
        assert_eq!(samples.len() / 2, 4_800);
        assert!(samples.chunks(2).all(|f| f[0] == f[1]));
    }

    #[test]
    fn trimming_is_frame_exact_and_rewinds() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), "ramp.wav", 48_000, 2, 48_000);
        let whole = read(&path, 48_000, Duration::ZERO, None);
        for (start_ms, end_ms) in [(0, 10), (5, 200), (500, 750), (999, 2_000)] {
            let start = Duration::from_millis(start_ms);
            let end = Duration::from_millis(end_ms);
            let mut reader = SoundReader::open_range(&path, 48_000, start, Some(end)).unwrap();
            let to = (end_ms as usize * 48).min(48_000) * 2;
            let expected = &whole[start_ms as usize * 48 * 2..to];
            for _ in 0..2 {
                let part = reader.read_to_end(u64::MAX).unwrap().unwrap();
                assert!(part == expected, "{start_ms}..{end_ms}");
                reader.rewind().unwrap();
            }
        }
        // A range past the end is empty, not an error.
        let beyond = Duration::from_secs(9);
        assert!(read(&path, 48_000, beyond, None).is_empty());
    }

    #[test]
    fn long_files_are_refused_when_a_limit_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), "ramp.wav", 48_000, 2, 1_000);
        let mut reader = SoundReader::open(&path, 48_000).unwrap();
        assert!(reader.read_to_end(999).unwrap().is_none());
        reader.rewind().unwrap();
        assert!(reader.read_to_end(1_000).unwrap().is_some());
    }

    #[test]
    fn bad_files_say_what_is_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("notes.mp3");
        std::fs::write(&text, "this is not audio at all").unwrap();
        let error = probe(&text).unwrap_err();
        assert!(matches!(error, DecodeError::Unsupported { .. }), "{error}");
        assert!(error.to_string().contains("MP3"));
        let missing = probe(dir.path().join("missing.wav")).unwrap_err();
        assert!(matches!(missing, DecodeError::Io { .. }));
        let empty = ramp_wav(dir.path(), "empty.wav", 48_000, 2, 0);
        assert!(matches!(probe(&empty), Err(DecodeError::Empty(_))));
    }

    #[test]
    fn an_absurd_sample_rate_is_refused_and_an_odd_one_is_converted() {
        let dir = tempfile::tempdir().unwrap();
        for rate in [1, 999, 768_001, 199_999_991] {
            let path = ramp_wav(dir.path(), "absurd.wav", rate, 2, 4_800);
            let error = probe(&path).unwrap_err();
            assert!(matches!(error, DecodeError::Unsupported { .. }), "{error}");
            assert!(error.to_string().contains(&format!("{rate} Hz")), "{error}");
            assert!(SoundReader::open(&path, 48_000).is_err());
            assert!(crate::Waveform::compute(&path).is_err());
        }
        let path = ramp_wav(dir.path(), "odd.wav", 48_001, 2, 4_800);
        let samples = read(&path, 48_000, Duration::ZERO, None);
        assert_eq!(samples.len() / 2, 4_800);
    }

    #[test]
    fn non_finite_samples_become_silence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nan.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for sample in [0.5, f32::NAN, f32::INFINITY, -0.5] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        let samples = read(&path, 48_000, Duration::ZERO, None);
        assert_eq!(samples, [0.5, 0.5, 0.0, 0.0, 0.0, 0.0, -0.5, -0.5]);
    }

    #[test]
    fn surround_is_folded_without_clipping() {
        let positions = Position::FRONT_LEFT
            | Position::FRONT_RIGHT
            | Position::FRONT_CENTER
            | Position::LFE1
            | Position::REAR_LEFT
            | Position::REAR_RIGHT;
        let channels = Channels::Positioned(positions);
        let mut out = Vec::new();
        mix_to_stereo(&[1.0; 6], &channels, &mut out);
        assert!((out[0] - 1.0).abs() < 1e-6 && (out[1] - 1.0).abs() < 1e-6);
        mix_to_stereo(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], &channels, &mut out);
        assert!(out[0] > 0.3 && out[1] == 0.0);
    }

    #[test]
    fn times_convert_to_frames_and_back() {
        for frames in [0, 1, 47_999, 48_001, 10_000_000_007] {
            assert_eq!(
                duration_to_frames(frames_to_duration(frames, 44_100), 44_100),
                frames
            );
        }
    }
}
