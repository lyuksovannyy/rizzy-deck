//! Which encoders there are and how to talk to them.
//!
//! `ffmpeg -encoders` lists what a build of ffmpeg knows, not what the computer can do: the usual
//! builds list NVENC, Quick Sync and AMF on every machine. So each candidate also encodes a few small
//! frames with exactly the arguments and the kind of input a recording uses, and only those that
//! succeed are offered. The first use of a codec takes about a second for that; the answer is kept.
//!
//! | Backend | Linux | Windows | macOS |
//! |---|---|---|---|
//! | NVENC | yes | yes | |
//! | VAAPI | yes, on every render node | | |
//! | Quick Sync | yes | yes | |
//! | AMF | with AMD's own driver | yes | |
//! | VideoToolbox | | | yes |
//! | Software | yes | yes | yes |
//!
//! NVENC and the software encoders have made recordings on the development machine, and VAAPI on AMD
//! passes the test encode there. Quick Sync, AMF and
//! VideoToolbox have not been run on real hardware yet; the test encode decides about them as well.

use crate::error::RecorderError;
use crate::ffmpeg::Ffmpeg;
use crate::mkv::{RawVideo, feed_block, feed_header};
use crate::pacing::FrameRate;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// A video format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    /// H.264, which plays everywhere.
    #[default]
    H264,
    /// HEVC or H.265: smaller files, but not every program plays it.
    Hevc,
    /// AV1: the smallest files, for recent hardware.
    Av1,
}

impl VideoCodec {
    /// Every codec.
    pub const ALL: [Self; 3] = [Self::H264, Self::Hevc, Self::Av1];

    /// Its usual name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }
}

impl fmt::Display for VideoCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

/// What does the encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// NVIDIA graphics cards.
    Nvenc,
    /// AMD and Intel graphics on Linux.
    Vaapi,
    /// Intel Quick Sync.
    Qsv,
    /// AMD graphics cards on Windows.
    Amf,
    /// Macs.
    VideoToolbox,
    /// The processor: x264, x265 or SVT-AV1.
    Software,
}

impl Backend {
    /// Its usual name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nvenc => "NVENC",
            Self::Vaapi => "VAAPI",
            Self::Qsv => "Quick Sync",
            Self::Amf => "AMF",
            Self::VideoToolbox => "VideoToolbox",
            Self::Software => "Software",
        }
    }

    /// The backends worth trying on this operating system, the best first.
    fn here() -> &'static [Self] {
        if cfg!(target_os = "macos") {
            &[Self::VideoToolbox, Self::Software]
        } else if cfg!(windows) {
            &[Self::Nvenc, Self::Amf, Self::Qsv, Self::Software]
        } else {
            &[
                Self::Nvenc,
                Self::Vaapi,
                Self::Qsv,
                Self::Amf,
                Self::Software,
            ]
        }
    }
}

/// Which encoder the user wants. One that does not work is replaced by the best one that does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EncoderPreference {
    /// The graphics card if it can, or else the processor.
    #[default]
    Auto,
    /// Always the processor.
    Software,
    /// [`Backend::Nvenc`].
    Nvenc,
    /// [`Backend::Vaapi`].
    Vaapi,
    /// [`Backend::Qsv`].
    Qsv,
    /// [`Backend::Amf`].
    Amf,
    /// [`Backend::VideoToolbox`].
    VideoToolbox,
}

impl EncoderPreference {
    const fn backend(self) -> Option<Backend> {
        match self {
            Self::Auto => None,
            Self::Software => Some(Backend::Software),
            Self::Nvenc => Some(Backend::Nvenc),
            Self::Vaapi => Some(Backend::Vaapi),
            Self::Qsv => Some(Backend::Qsv),
            Self::Amf => Some(Backend::Amf),
            Self::VideoToolbox => Some(Backend::VideoToolbox),
        }
    }
}

/// How good the picture is, against the size of the file. All of them aim at a constant quality, so
/// a still picture takes little space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    /// Visibly compressed; for long recordings.
    Small,
    /// Good for watching.
    Balanced,
    /// Hardly any visible loss.
    #[default]
    High,
    /// For editing.
    Best,
}

/// One way to encode one codec on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Encoder {
    /// What does the work.
    pub backend: Backend,
    /// What comes out.
    pub codec: VideoCodec,
    /// The device, for backends that have to be told.
    pub device: Option<PathBuf>,
}

impl fmt::Display for Encoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.backend.name(), self.codec)
    }
}

/// The seconds between two key frames. All files of a session have them at the same times.
pub(crate) const KEY_INTERVAL: u32 = 2;
/// The same at most in a file of which unchanged pictures are left out.
const LONGEST_KEY_INTERVAL: u32 = 10;

/// Which pictures an encoder gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Pace {
    /// One for every frame, whether or not it is new.
    #[default]
    Even,
    /// Those that differ from the one before, and some more; see `still.rs`. None may be kept back until
    /// others follow, as that can take long.
    Changes {
        /// Whether every multiple of [`KEY_INTERVAL`] has to have a key frame, as in a replay buffer.
        /// Otherwise it has one only if there was at least half as much to decode as there is between two of
        /// them in other files, or after [`LONGEST_KEY_INTERVAL`]. Then going to any time costs no more, and
        /// hardly anything is written while nothing happens.
        has_all_keys: bool,
    },
}

impl Encoder {
    /// The name ffmpeg has for it.
    pub fn ffmpeg_name(&self) -> &'static str {
        use Backend::{Amf, Nvenc, Qsv, Software, Vaapi, VideoToolbox};
        use VideoCodec::{Av1, H264, Hevc};
        match (self.codec, self.backend) {
            (H264, Nvenc) => "h264_nvenc",
            (H264, Vaapi) => "h264_vaapi",
            (H264, Qsv) => "h264_qsv",
            (H264, Amf) => "h264_amf",
            (H264, VideoToolbox) => "h264_videotoolbox",
            (H264, Software) => "libx264",
            (Hevc, Nvenc) => "hevc_nvenc",
            (Hevc, Vaapi) => "hevc_vaapi",
            (Hevc, Qsv) => "hevc_qsv",
            (Hevc, Amf) => "hevc_amf",
            (Hevc, VideoToolbox) => "hevc_videotoolbox",
            (Hevc, Software) => "libx265",
            (Av1, Nvenc) => "av1_nvenc",
            (Av1, Vaapi) => "av1_vaapi",
            (Av1, Qsv) => "av1_qsv",
            (Av1, Amf) => "av1_amf",
            (Av1, VideoToolbox) => "av1_videotoolbox",
            (Av1, Software) => "libsvtav1",
        }
    }

    /// Whether pictures of this size can be encoded. Hardware refuses small ones, and H.264 hardware
    /// also large ones.
    fn takes(&self, width: u32, height: u32) -> bool {
        let (small, large) = (width.min(height), width.max(height));
        let max = match self.codec {
            VideoCodec::H264 if self.backend != Backend::Software => 4096,
            _ => 8192,
        };
        let min = match (self.backend, self.codec) {
            (Backend::Software, VideoCodec::H264) => 2,
            (Backend::Software, _) => 64,
            _ => 160,
        };
        small >= min && large <= max
    }

    /// Arguments that go before the input.
    pub(crate) fn device_args(&self) -> Vec<String> {
        match (self.backend, &self.device) {
            (Backend::Vaapi, Some(device)) => vec![
                "-init_hw_device".to_owned(),
                format!("vaapi=gpu:{}", device.display()),
                "-filter_hw_device".to_owned(),
                "gpu".to_owned(),
            ],
            _ => Vec::new(),
        }
    }

    /// Arguments for the video stream of the output, with a picture for every frame.
    pub(crate) fn output_args(
        &self,
        quality: Quality,
        size: (u32, u32),
        rate: FrameRate,
    ) -> Vec<String> {
        self.paced_args(quality, size, rate, Pace::Even)
    }

    /// Without this, encoders wait for pictures that come later: for B-frames, to look ahead, or
    /// because they work on several at once.
    const fn prompt_args(&self) -> &'static [&'static str] {
        match (self.backend, self.codec) {
            (Backend::Nvenc, _) => &["-bf", "0", "-delay", "0"],
            (Backend::Vaapi | Backend::Qsv, _) => &["-bf", "0", "-async_depth", "1"],
            (Backend::Amf | Backend::VideoToolbox, _) => &["-bf", "0"],
            (Backend::Software, VideoCodec::H264) => &[
                "-bf",
                "0",
                "-x264-params",
                "rc-lookahead=0:sync-lookahead=0:mbtree=0:sliced-threads=1",
            ],
            // The rest of it is among its parameters.
            (Backend::Software, VideoCodec::Hevc) => &["-bf", "0"],
            (Backend::Software, VideoCodec::Av1) => {
                &["-svtav1-params", "pred-struct=1:lookahead=0"]
            }
        }
    }

    /// Arguments for the video stream of the output.
    pub(crate) fn paced_args(
        &self,
        quality: Quality,
        size: (u32, u32),
        rate: FrameRate,
        pace: Pace,
    ) -> Vec<String> {
        use VideoCodec::{Av1, H264, Hevc};
        let pick = |values: [u32; 4]| {
            let value = match quality {
                Quality::Small => values[0],
                Quality::Balanced => values[1],
                Quality::High => values[2],
                Quality::Best => values[3],
            };
            value.to_string()
        };
        let mut args: Vec<String> = Vec::new();
        let mut add = |list: &[&str]| args.extend(list.iter().map(|arg| (*arg).to_owned()));
        add(&["-c:v", self.ffmpeg_name()]);
        match self.backend {
            Backend::Nvenc => {
                let cq = match self.codec {
                    H264 => pick([30, 25, 21, 17]),
                    Hevc => pick([32, 27, 23, 19]),
                    Av1 => pick([40, 33, 28, 22]),
                };
                let preset = match quality {
                    Quality::Best => "p5",
                    _ => "p4",
                };
                add(&["-preset", preset, "-tune", "hq", "-rc", "vbr", "-cq", &cq]);
                add(&["-b:v", "0", "-spatial-aq", "1", "-forced-idr", "1"]);
            }
            Backend::Vaapi => {
                add(&["-vf", "hwupload", "-rc_mode", "CQP"]);
                match self.codec {
                    Av1 => add(&["-global_quality", &pick([160, 120, 90, 60])]),
                    _ => add(&["-qp", &pick([30, 25, 21, 17])]),
                }
            }
            Backend::Qsv => {
                add(&["-preset", "medium", "-global_quality"]);
                add(&[&pick([32, 27, 23, 18]), "-forced_idr", "1"]);
            }
            Backend::Amf => {
                let qp = match self.codec {
                    Av1 => pick([160, 120, 90, 60]),
                    _ => pick([30, 25, 21, 17]),
                };
                add(&[
                    "-quality", "balanced", "-rc", "cqp", "-qp_i", &qp, "-qp_p", &qp,
                ]);
                add(&["-forced_idr", "1"]);
            }
            Backend::VideoToolbox => {
                add(&["-realtime", "1", "-allow_sw", "0"]);
                if cfg!(target_arch = "aarch64") {
                    add(&["-q:v", &pick([45, 58, 68, 80])]);
                } else {
                    // Intel Macs have no constant quality: hundredths of a bit per pixel instead.
                    let pixels = f64::from(size.0) * f64::from(size.1) * rate.as_f64();
                    let bits: f64 = pick([5, 9, 14, 24]).parse().unwrap_or(14.0) / 100.0;
                    add(&["-b:v", &format!("{:.0}", (pixels * bits).max(500_000.0))]);
                }
            }
            Backend::Software => match self.codec {
                H264 => {
                    let preset = match quality {
                        Quality::Small | Quality::Balanced => "veryfast",
                        Quality::High => "faster",
                        Quality::Best => "fast",
                    };
                    add(&["-preset", preset, "-crf", &pick([28, 23, 19, 15])]);
                }
                Hevc => {
                    add(&["-preset", "superfast", "-crf", &pick([30, 26, 22, 18])]);
                    add(&["-forced-idr", "1"]);
                    add(&[
                        "-x265-params",
                        match pace {
                            Pace::Even => "log-level=error:open-gop=0",
                            Pace::Changes { .. } => {
                                "log-level=error:open-gop=0:rc-lookahead=0:frame-threads=1:cutree=0"
                            }
                        },
                    ]);
                }
                Av1 => add(&[
                    "-preset",
                    &pick([11, 10, 9, 8]),
                    "-crf",
                    &pick([45, 36, 28, 20]),
                ]),
            },
        }
        if pace != Pace::Even {
            add(self.prompt_args());
        }
        let interval = (rate.as_f64() * f64::from(KEY_INTERVAL)).ceil().max(1.0);
        add(&["-g", &format!("{interval:.0}")]);
        // On the multiples of the interval, wherever the stream begins and whichever frames are
        // missing. The 2 ms make up for times that were rounded down.
        let is_past = |interval: u32| {
            format!("gte(t+0.002,(floor((prev_forced_t+0.002)/{interval})+1)*{interval})")
        };
        let is_due = match pace {
            Pace::Changes {
                has_all_keys: false,
            } => format!(
                "gt({}*gte(n-prev_forced_n,{:.0})+{},0)",
                is_past(KEY_INTERVAL),
                (interval / 2.0).ceil(),
                is_past(LONGEST_KEY_INTERVAL)
            ),
            _ => is_past(KEY_INTERVAL),
        };
        add(&[
            "-force_key_frames",
            &format!("expr:if(isnan(prev_forced_t),1,{is_due})"),
        ]);
        // Every frame keeps the time it was given.
        add(&["-fps_mode", "vfr"]);
        add(&["-colorspace", "bt709", "-color_primaries", "bt709"]);
        add(&["-color_trc", "bt709", "-color_range", "tv"]);
        args
    }
}

/// How many samples of sound a file has per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub enum SampleRate {
    /// 44.1 kHz, as on music CDs.
    Hz44100,
    /// 48 kHz, as in videos. Everything inside the recorder has it.
    #[default]
    Hz48000,
}

impl SampleRate {
    /// Every rate, the usual one first.
    pub const ALL: [Self; 2] = [Self::Hz48000, Self::Hz44100];

    /// The number of samples.
    pub const fn hertz(self) -> u32 {
        match self {
            Self::Hz44100 => 44_100,
            Self::Hz48000 => 48_000,
        }
    }

    /// What goes after a filter whose sound has the rate of the recorder, to get this one. The
    /// timestamps are corrected before, in samples of the recorder.
    pub(crate) const fn filter(self) -> &'static str {
        match self {
            Self::Hz44100 => ",aresample=44100",
            Self::Hz48000 => "",
        }
    }
}

impl From<SampleRate> for u32 {
    fn from(rate: SampleRate) -> Self {
        rate.hertz()
    }
}

impl TryFrom<u32> for SampleRate {
    type Error = String;

    fn try_from(hertz: u32) -> Result<Self, String> {
        let mut all = Self::ALL.into_iter();
        all.find(|rate| rate.hertz() == hertz)
            .ok_or_else(|| format!("{hertz} is not a sample rate of the recorder"))
    }
}

/// How exactly sound without loss is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub enum BitDepth {
    /// 16 bit, as on music CDs.
    Bits16,
    /// 24 bit, with room for making quiet sound louder.
    Bits24,
}

impl BitDepth {
    /// Every depth.
    pub const ALL: [Self; 2] = [Self::Bits16, Self::Bits24];

    /// The bits of a sample.
    pub const fn bits(self) -> u32 {
        match self {
            Self::Bits16 => 16,
            Self::Bits24 => 24,
        }
    }

    const fn flac_args(self) -> &'static [&'static str] {
        match self {
            Self::Bits16 => &["-c:a", "flac", "-sample_fmt", "s16"],
            // ffmpeg has no samples of 24 bit, but the file has.
            Self::Bits24 => &[
                "-c:a",
                "flac",
                "-sample_fmt",
                "s32",
                "-bits_per_raw_sample",
                "24",
            ],
        }
    }
}

impl From<BitDepth> for u32 {
    fn from(depth: BitDepth) -> Self {
        depth.bits()
    }
}

impl TryFrom<u32> for BitDepth {
    type Error = String;

    fn try_from(bits: u32) -> Result<Self, String> {
        let mut all = Self::ALL.into_iter();
        all.find(|depth| depth.bits() == bits)
            .ok_or_else(|| format!("{bits} is not a bit depth of the recorder"))
    }
}

fn own(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// How the sound in video files is stored. MKV and MP4 both hold all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioCodec {
    /// AAC, which plays everywhere.
    #[default]
    Aac,
    /// Opus: better at the same size, not in every editor.
    Opus,
    /// FLAC, without any loss.
    Flac,
}

impl AudioCodec {
    /// Every codec.
    pub const ALL: [Self; 3] = [Self::Aac, Self::Opus, Self::Flac];

    /// Its usual name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Aac => "AAC",
            Self::Opus => "Opus",
            Self::Flac => "FLAC",
        }
    }

    /// Whether the sound stays as it is, so that there is no bitrate.
    pub const fn is_lossless(self) -> bool {
        matches!(self, Self::Flac)
    }

    /// The rate its files have when this one is wanted: Opus knows only 48 kHz of the two.
    pub const fn rate(self, wanted: SampleRate) -> SampleRate {
        match self {
            Self::Opus => SampleRate::Hz48000,
            Self::Aac | Self::Flac => wanted,
        }
    }

    /// The name ffmpeg has for its encoder.
    const fn encoder(self) -> &'static str {
        match self {
            Self::Aac => "aac",
            Self::Opus => "libopus",
            Self::Flac => "flac",
        }
    }

    pub(crate) fn args(self, kbps: u32, depth: BitDepth) -> Vec<String> {
        match self {
            Self::Flac => own(depth.flac_args()),
            Self::Aac | Self::Opus => {
                let rate = format!("{}k", kbps.clamp(32, 512));
                own(&["-c:a", self.encoder(), "-b:a", &rate])
            }
        }
    }
}

/// The bitrates to offer, in kbit/s. Every format has all of them.
pub const AUDIO_BITRATES: [u32; 8] = [64, 96, 128, 160, 192, 224, 256, 320];

/// What there is in MP3 files with the sample rates of the recorder.
const MP3_BITRATES: [u32; 14] = [
    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];

/// The format of files with only sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioFileFormat {
    /// Without loss, at about half the size of WAV.
    #[default]
    Flac,
    /// Without loss, uncompressed.
    Wav,
    /// MP3.
    Mp3,
    /// AAC in an MP4 file. Unlike the others, it cannot be read before it is complete.
    M4a,
    /// Opus in an Ogg file.
    Ogg,
    /// The same with the extension that is meant for Opus.
    Opus,
}

impl AudioFileFormat {
    /// Every format.
    pub const ALL: [Self; 6] = [
        Self::Flac,
        Self::Wav,
        Self::Mp3,
        Self::M4a,
        Self::Ogg,
        Self::Opus,
    ];

    /// Its usual name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Flac => "FLAC",
            Self::Wav => "WAV",
            Self::Mp3 => "MP3",
            Self::M4a => "M4A (AAC)",
            Self::Ogg => "Ogg Opus",
            Self::Opus => "Opus",
        }
    }

    /// The file name extension.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Ogg => "ogg",
            Self::Opus => "opus",
        }
    }

    /// Whether the sound stays as it is, so that there is no bitrate.
    pub const fn is_lossless(self) -> bool {
        matches!(self, Self::Flac | Self::Wav)
    }

    /// The rate its files have when this one is wanted: Opus knows only 48 kHz of the two.
    pub const fn rate(self, wanted: SampleRate) -> SampleRate {
        match self {
            Self::Ogg | Self::Opus => SampleRate::Hz48000,
            Self::Flac | Self::Wav | Self::Mp3 | Self::M4a => wanted,
        }
    }

    /// The bitrate its files have when this one is wanted: MP3 has only some, and the nearest of them
    /// is used.
    pub fn bitrate(self, wanted: u32) -> u32 {
        let wanted = wanted.clamp(32, 320);
        let near = MP3_BITRATES
            .into_iter()
            .min_by_key(|rate| rate.abs_diff(wanted));
        near.filter(|_| self == Self::Mp3).unwrap_or(wanted)
    }

    /// The name ffmpeg has for its encoder; `None` for WAV, which every build can write.
    const fn encoder(self) -> Option<&'static str> {
        match self {
            Self::Flac => Some("flac"),
            Self::Wav => None,
            Self::Mp3 => Some("libmp3lame"),
            Self::M4a => Some("aac"),
            Self::Ogg | Self::Opus => Some("libopus"),
        }
    }

    pub(crate) fn codec_args(self, kbps: u32, depth: BitDepth) -> Vec<String> {
        let rate = format!("{}k", self.bitrate(kbps));
        match (self, depth) {
            (Self::Flac, _) => own(depth.flac_args()),
            (Self::Wav, BitDepth::Bits16) => own(&["-c:a", "pcm_s16le"]),
            (Self::Wav, BitDepth::Bits24) => own(&["-c:a", "pcm_s24le"]),
            (Self::Mp3, _) => own(&["-c:a", "libmp3lame", "-b:a", &rate]),
            (Self::M4a, _) => own(&["-c:a", "aac", "-b:a", &rate]),
            (Self::Ogg | Self::Opus, _) => own(&["-c:a", "libopus", "-b:a", &rate]),
        }
    }

    pub(crate) const fn container_args(self) -> &'static [&'static str] {
        match self {
            Self::Flac => &["-f", "flac"],
            // Beyond 4 GB it needs another kind of header.
            Self::Wav => &["-rf64", "auto", "-f", "wav"],
            Self::Mp3 => &["-f", "mp3"],
            // The MP4 that calls itself M4A, whatever the strange name.
            Self::M4a => &["-f", "ipod"],
            Self::Ogg => &["-f", "ogg"],
            Self::Opus => &["-f", "opus"],
        }
    }
}

/// Which kinds of sound the ffmpeg in use can make. Unlike those for pictures, its encoders for sound
/// need nothing but themselves, so being in its list is enough. The default can make everything.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioSupport {
    missing: Vec<&'static str>,
}

impl AudioSupport {
    /// The encoders ffmpeg may have been built without.
    const ENCODERS: [&'static str; 4] = ["aac", "flac", "libopus", "libmp3lame"];

    /// What a build with these encoders can do.
    pub fn with_encoders(has: impl Fn(&str) -> bool) -> Self {
        let missing = Self::ENCODERS.into_iter().filter(|name| !has(name));
        Self {
            missing: missing.collect(),
        }
    }

    fn lacks(&self, encoder: &'static str) -> Option<&'static str> {
        self.missing.contains(&encoder).then_some(encoder)
    }

    /// The encoder that this needs and ffmpeg does not have.
    pub fn codec_lacks(&self, codec: AudioCodec) -> Option<&'static str> {
        self.lacks(codec.encoder())
    }

    /// The same for files with only sound.
    pub fn format_lacks(&self, format: AudioFileFormat) -> Option<&'static str> {
        self.lacks(format.encoder()?)
    }

    /// What is recorded when this is set: itself, or the first that works.
    pub fn codec(&self, wanted: AudioCodec) -> AudioCodec {
        let mut tried = [wanted].into_iter().chain(AudioCodec::ALL);
        tried
            .find(|codec| self.codec_lacks(*codec).is_none())
            .unwrap_or(wanted)
    }

    /// The same for files with only sound. One without loss takes the place of what is missing.
    pub fn format(&self, wanted: AudioFileFormat) -> AudioFileFormat {
        let mut tried = [wanted, AudioFileFormat::Flac].into_iter();
        tried
            .find(|format| self.format_lacks(*format).is_none())
            .unwrap_or(AudioFileFormat::Wav)
    }

    /// The format for sound that is encoded once more later.
    pub(crate) fn lossless(&self) -> AudioFileFormat {
        self.format(AudioFileFormat::Flac)
    }
}

/// The names in the output of `ffmpeg -encoders`.
fn parse_encoders(text: &str) -> HashSet<&str> {
    text.lines()
        // The legend above the list has the same shape.
        .skip_while(|line| !line.trim().starts_with("------"))
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let flags = words.next()?;
            flags.starts_with(['V', 'A', 'S']).then(|| words.next())?
        })
        .collect()
}

/// The largest number up to `wanted` that works, if every smaller one does, too.
fn most(wanted: usize, mut works: impl FnMut(usize) -> bool) -> usize {
    // Nearly always all of them.
    if wanted == 0 || works(wanted) {
        return wanted;
    }
    let (mut good, mut bad) = (0, wanted);
    while good + 1 < bad {
        let middle = good.midpoint(bad);
        match works(middle) {
            true => good = middle,
            false => bad = middle,
        }
    }
    good
}

/// How many encoders of the graphics card a session may start.
#[derive(Debug, Default)]
pub(crate) struct Room {
    /// So many were tried together.
    proven: usize,
    used: usize,
}

impl Room {
    /// That there is room for so many was tried, or is taken for granted.
    pub fn prove(&mut self, count: usize) {
        self.proven = self.used + count;
    }

    /// Whether one more can be started; `probe` tries it if that is not known yet.
    pub fn take(&mut self, probe: impl FnOnce() -> bool) -> bool {
        if self.used >= self.proven && !probe() {
            return false;
        }
        self.used += 1;
        true
    }
}

/// What the test encodes for a codec showed.
#[derive(Debug, Clone)]
struct Tested {
    working: Arc<[Encoder]>,
    /// What does not work, and why.
    failed: Arc<[(Encoder, String)]>,
}

/// Finds and remembers the encoders that work. Clones share what they know.
#[derive(Debug, Clone)]
pub struct EncoderCatalog {
    ffmpeg: Ffmpeg,
    /// One lock per codec, so that two askers do not test the same thing.
    found: Arc<HashMap<VideoCodec, Mutex<Option<Tested>>>>,
    /// Whether an encoder takes the arguments of [`Pace::Changes`].
    prompt: Arc<Mutex<HashMap<Encoder, bool>>>,
    listed: Arc<Mutex<Option<Arc<HashSet<String>>>>>,
}

impl EncoderCatalog {
    /// A catalog that knows nothing yet.
    pub fn new(ffmpeg: Ffmpeg) -> Self {
        let empty = VideoCodec::ALL.map(|codec| (codec, Mutex::new(None)));
        Self {
            ffmpeg,
            found: Arc::new(HashMap::from(empty)),
            prompt: Arc::default(),
            listed: Arc::default(),
        }
    }

    /// The ffmpeg it asks.
    pub fn ffmpeg(&self) -> &Ffmpeg {
        &self.ffmpeg
    }

    fn listed(&self) -> Result<Arc<HashSet<String>>, RecorderError> {
        let mut listed = self.listed.lock();
        if let Some(listed) = &*listed {
            return Ok(listed.clone());
        }
        let limit = Duration::from_secs(15);
        let output = self
            .ffmpeg
            .run("listing the encoders", ["-encoders"], &[], limit)?;
        let names = parse_encoders(&output.stdout);
        let names = Arc::new(names.into_iter().map(str::to_owned).collect());
        Ok(listed.insert(names).clone())
    }

    /// Which kinds of sound it can make. The list it is read from is asked for once, for the video
    /// encoders as well.
    pub fn audio(&self) -> Result<AudioSupport, RecorderError> {
        let listed = self.listed()?;
        Ok(AudioSupport::with_encoders(|name| listed.contains(name)))
    }

    /// The working encoders for a codec, the best first. Blocks for up to a few seconds when a
    /// codec is asked for the first time.
    pub fn working(&self, codec: VideoCodec) -> Result<Arc<[Encoder]>, RecorderError> {
        Ok(self.tested(codec)?.working)
    }

    fn tested(&self, codec: VideoCodec) -> Result<Tested, RecorderError> {
        // Every codec was put in by `new`.
        let mut found = self.found[&codec].lock();
        if let Some(found) = &*found {
            return Ok(found.clone());
        }
        let listed = self.listed()?;
        let candidates: Vec<Encoder> = Backend::here()
            .iter()
            .flat_map(|backend| {
                let devices = match backend {
                    Backend::Vaapi => render_nodes().into_iter().map(Some).collect(),
                    _ => vec![None],
                };
                devices.into_iter().map(|device| Encoder {
                    backend: *backend,
                    codec,
                    device,
                })
            })
            .filter(|encoder| listed.contains(encoder.ffmpeg_name()))
            .collect();
        let results = thread::scope(|scope| {
            let tests: Vec<_> = candidates
                .iter()
                .map(|encoder| scope.spawn(|| self.test(encoder)))
                .collect();
            let joined = tests.into_iter().map(|test| {
                test.join()
                    .unwrap_or_else(|_| Err("the test crashed".to_owned()))
            });
            joined.collect::<Vec<_>>()
        });
        let (mut working, mut failed) = (Vec::new(), Vec::new());
        for (encoder, result) in candidates.into_iter().zip(results) {
            match result {
                Ok(()) => working.push(encoder),
                Err(reason) => failed.push((encoder, reason)),
            }
        }
        let tested = Tested {
            working: working.into(),
            failed: failed.into(),
        };
        Ok(found.insert(tested).clone())
    }

    /// Encodes a few frames. The error is what ffmpeg says.
    fn test(&self, encoder: &Encoder) -> Result<(), String> {
        self.test_encode(encoder, 1, Pace::Even).map_err(|error| {
            log::info!("{encoder} is not usable: {error}");
            match error {
                RecorderError::Ffmpeg { message, .. } => message,
                other => other.to_string(),
            }
        })
    }

    /// Encodes a few frames, as often as this at once.
    fn test_encode(
        &self,
        encoder: &Encoder,
        times: usize,
        pace: Pace,
    ) -> Result<(), RecorderError> {
        let video = RawVideo {
            width: 320,
            height: 240,
            rate: FrameRate::FPS_30,
        };
        let mut input = feed_header(Some(video), 0);
        let picture = vec![128; 320 * 240 * 3 / 2];
        for n in 0..5 {
            // Writing to memory does not fail.
            let _ = feed_block(&mut input, 1, video.rate.time_of(n), &picture);
        }
        let mut args = encoder.device_args();
        args.extend(INPUT_ARGS.map(str::to_owned));
        for _ in 0..times {
            args.extend(["-map", "0:v"].map(str::to_owned));
            args.extend(encoder.paced_args(Quality::High, (320, 240), video.rate, pace));
            args.extend(["-f", "null", "-"].map(str::to_owned));
        }
        let limit = Duration::from_secs(20);
        self.ffmpeg.run("test encode", args, &input, limit)?;
        Ok(())
    }

    /// Whether an encoder can be used for [`Pace::Changes`]: some of what that needs is not in every
    /// version of ffmpeg and of the drivers. Tries it for a moment when it is asked for the first time.
    pub(crate) fn is_prompt(&self, encoder: &Encoder) -> bool {
        let mut known = self.prompt.lock();
        if let Some(known) = known.get(encoder) {
            return *known;
        }
        let pace = Pace::Changes {
            has_all_keys: false,
        };
        let result = self.test_encode(encoder, 1, pace);
        if let Err(error) = &result {
            log::warn!("{encoder} keeps pictures back: {error}");
        }
        known.insert(encoder.clone(), result.is_ok());
        result.is_ok()
    }

    /// How many of `wanted` more encoders like this one can run at the same time, by trying it.
    /// Graphics drivers have a limit for all programs together: three to twelve on NVIDIA's cards for
    /// players, depending on the version.
    pub(crate) fn room(&self, encoder: &Encoder, wanted: usize) -> usize {
        if encoder.backend == Backend::Software {
            return wanted;
        }
        most(wanted, |count| {
            let result = self.test_encode(encoder, count, Pace::Even);
            result.is_ok()
        })
    }

    /// Why there is nothing for pictures of this size.
    fn no_encoder(&self, codec: VideoCodec, size: (u32, u32)) -> RecorderError {
        let failed = match self.tested(codec) {
            Ok(tested) if tested.working.is_empty() => tested.failed,
            // Those that work do not take this size.
            _ => Arc::default(),
        };
        // The processor's is the one that should work everywhere, and the last in the list.
        let reason = match failed.last() {
            Some((encoder, reason)) => format!(
                "ffmpeg {} has {}, but its test failed: {reason}",
                self.ffmpeg.version(),
                encoder.ffmpeg_name()
            ),
            None => format!(
                "ffmpeg {} has none that can encode {}x{}; a build with libx264 can",
                self.ffmpeg.version(),
                size.0,
                size.1
            ),
        };
        RecorderError::NoEncoder {
            codec: codec.name().to_owned(),
            reason,
        }
    }

    /// The encoders to use for pictures of this size, in the order they should be tried.
    pub fn pick(
        &self,
        codec: VideoCodec,
        preference: EncoderPreference,
        size: (u32, u32),
    ) -> Result<Vec<Encoder>, RecorderError> {
        let fitting = |codec| -> Result<Vec<Encoder>, RecorderError> {
            let mut list: Vec<Encoder> = self
                .working(codec)?
                .iter()
                .filter(|encoder| encoder.takes(size.0, size.1))
                .cloned()
                .collect();
            if let Some(wanted) = preference.backend() {
                // Stable, so the others keep their order as a fallback.
                list.sort_by_key(|encoder| encoder.backend != wanted);
            }
            Ok(list)
        };
        let mut list = fitting(codec)?;
        if list.is_empty() && codec != VideoCodec::H264 {
            log::warn!("no {codec} encoder for {}x{}, using H.264", size.0, size.1);
            list = fitting(VideoCodec::H264)?;
        }
        if list.is_empty() {
            return Err(self.no_encoder(codec, size));
        }
        Ok(list)
    }
}

/// How ffmpeg reads the stream of [`feed_header`]: with its times as they are, and without waiting
/// for more than the header.
pub(crate) const INPUT_ARGS: [&str; 9] = [
    "-copyts",
    "-probesize",
    "32",
    "-analyzeduration",
    "0",
    "-f",
    "matroska",
    "-i",
    "pipe:0",
];

/// The graphics devices VAAPI can use.
#[cfg(target_os = "linux")]
fn render_nodes() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut nodes: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
        .map(|entry| entry.path())
        .collect();
    nodes.sort();
    nodes
}

/// The graphics devices VAAPI can use: there is no VAAPI here.
#[cfg(not(target_os = "linux"))]
fn render_nodes() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoder(backend: Backend, codec: VideoCodec) -> Encoder {
        Encoder {
            backend,
            codec,
            device: (backend == Backend::Vaapi).then(|| "/dev/dri/renderD128".into()),
        }
    }

    #[test]
    fn reads_the_encoder_list() {
        let text = "Encoders:\n V..... = Video\n A..... = Audio\n ------\n \
                    V....D libx264              libx264 H.264\n V..... h264_qsv   Intel\n \
                    A....D aac                  AAC\n";
        let got = parse_encoders(text);
        assert_eq!(got, HashSet::from(["libx264", "h264_qsv", "aac"]));
    }

    #[test]
    fn arguments_for_every_kind_of_sound() {
        use BitDepth::{Bits16, Bits24};
        let codec = |codec: AudioCodec, depth| codec.args(160, depth).join(" ");
        let flac16 = "-c:a flac -sample_fmt s16";
        let flac24 = "-c:a flac -sample_fmt s32 -bits_per_raw_sample 24";
        for (depth, flac) in [(Bits16, flac16), (Bits24, flac24)] {
            assert_eq!(codec(AudioCodec::Aac, depth), "-c:a aac -b:a 160k");
            assert_eq!(codec(AudioCodec::Opus, depth), "-c:a libopus -b:a 160k");
            assert_eq!(codec(AudioCodec::Flac, depth), flac);
        }
        let file = |format: AudioFileFormat, depth| {
            let mut args = format.codec_args(160, depth);
            args.extend(own(format.container_args()));
            args.join(" ")
        };
        for (depth, flac, pcm) in [(Bits16, flac16, "s16le"), (Bits24, flac24, "s24le")] {
            let wanted = [
                format!("{flac} -f flac"),
                format!("-c:a pcm_{pcm} -rf64 auto -f wav"),
                "-c:a libmp3lame -b:a 160k -f mp3".to_owned(),
                "-c:a aac -b:a 160k -f ipod".to_owned(),
                "-c:a libopus -b:a 160k -f ogg".to_owned(),
                "-c:a libopus -b:a 160k -f opus".to_owned(),
            ];
            assert_eq!(
                AudioFileFormat::ALL.map(|format| file(format, depth)),
                wanted
            );
        }
        // Whatever somebody writes into the settings file.
        assert!(AudioCodec::Aac.args(9999, Bits16).contains(&"512k".into()));
        let mp3 = AudioFileFormat::Mp3;
        assert!(mp3.codec_args(9999, Bits16).contains(&"320k".into()));
        assert!(mp3.codec_args(0, Bits16).contains(&"32k".into()));
        // MP3 has no 288, which could be set once.
        assert!(mp3.codec_args(288, Bits16).contains(&"256k".into()));
        assert_eq!(AudioFileFormat::M4a.bitrate(288), 288);
        for (rate, format) in AUDIO_BITRATES
            .into_iter()
            .flat_map(|rate| AudioFileFormat::ALL.map(|format| (rate, format)))
        {
            assert_eq!(format.bitrate(rate), rate, "{format:?}");
        }
        // libopus refuses anything else.
        let cd = SampleRate::Hz44100;
        assert_eq!(AudioCodec::Opus.rate(cd), SampleRate::Hz48000);
        assert_eq!(AudioFileFormat::Ogg.rate(cd), SampleRate::Hz48000);
        assert_eq!(AudioFileFormat::Opus.rate(cd), SampleRate::Hz48000);
        assert_eq!((AudioCodec::Aac.rate(cd), mp3.rate(cd)), (cd, cd));
    }

    #[test]
    fn what_ffmpeg_lacks_is_replaced() {
        let all = AudioSupport::default();
        assert_eq!(all, AudioSupport::with_encoders(|_| true));
        for codec in AudioCodec::ALL {
            assert_eq!((all.codec_lacks(codec), all.codec(codec)), (None, codec));
        }
        for format in AudioFileFormat::ALL {
            let got = (all.format_lacks(format), all.format(format));
            assert_eq!(got, (None, format));
        }
        let some = AudioSupport::with_encoders(|name| ["aac", "flac"].contains(&name));
        assert_eq!(some.codec_lacks(AudioCodec::Opus), Some("libopus"));
        assert_eq!(some.codec(AudioCodec::Opus), AudioCodec::Aac);
        assert_eq!(some.codec(AudioCodec::Flac), AudioCodec::Flac);
        assert_eq!(some.format_lacks(AudioFileFormat::Mp3), Some("libmp3lame"));
        for format in [
            AudioFileFormat::Mp3,
            AudioFileFormat::Ogg,
            AudioFileFormat::Opus,
        ] {
            assert_eq!(some.format(format), AudioFileFormat::Flac);
        }
        assert_eq!(some.format(AudioFileFormat::M4a), AudioFileFormat::M4a);
        let none = AudioSupport::with_encoders(|_| false);
        assert_eq!(none.format(AudioFileFormat::Flac), AudioFileFormat::Wav);
        assert_eq!(none.lossless(), AudioFileFormat::Wav);
        assert_eq!(some.lossless(), AudioFileFormat::Flac);
    }

    /// A program that answers like an ffmpeg without libopus and libmp3lame, and counts how often it
    /// is asked for its encoders.
    #[cfg(unix)]
    #[test]
    fn asks_ffmpeg_once_what_it_can_do() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ffmpeg");
        let asked = dir.path().join("asked");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in\n*-version*) echo 'ffmpeg version 6.1 x' ;;\n\
             *-encoders*) echo x >> '{}'; printf 'Encoders:\\n A..... = Audio\\n ------\\n \
             A....D aac AAC\\n A....D flac FLAC\\n A..X.D opus Opus\\n' ;;\nesac\n",
            asked.display()
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        // Another test may be starting a program and still hold the file open for writing.
        let ffmpeg = (0..50)
            .find_map(|_| {
                let found = Ffmpeg::locate(Some(&path)).ok();
                if found.is_none() {
                    thread::sleep(Duration::from_millis(20));
                }
                found
            })
            .unwrap();
        let catalog = EncoderCatalog::new(ffmpeg);
        for _ in 0..3 {
            let support = catalog.clone().audio().unwrap();
            // Its own encoder for Opus is an experiment and does not count.
            assert_eq!(support.codec_lacks(AudioCodec::Opus), Some("libopus"));
            assert_eq!(
                support.format_lacks(AudioFileFormat::Mp3),
                Some("libmp3lame")
            );
            assert_eq!(support.codec_lacks(AudioCodec::Aac), None);
            assert_eq!(support.format_lacks(AudioFileFormat::M4a), None);
        }
        assert_eq!(std::fs::read_to_string(asked).unwrap(), "x\n");
    }

    #[test]
    fn arguments_come_in_pairs_with_the_right_quality() {
        const ALL: [Backend; 6] = [
            Backend::Nvenc,
            Backend::Vaapi,
            Backend::Qsv,
            Backend::Amf,
            Backend::VideoToolbox,
            Backend::Software,
        ];
        for backend in ALL {
            for codec in VideoCodec::ALL {
                let qualities = [
                    Quality::Small,
                    Quality::Balanced,
                    Quality::High,
                    Quality::Best,
                ];
                let paces = [false, true].map(|has_all_keys| Pace::Changes { has_all_keys });
                let paces = [Pace::Even].into_iter().chain(paces);
                for (quality, pace) in
                    paces.flat_map(|pace| qualities.map(|quality| (quality, pace)))
                {
                    let args = encoder(backend, codec).paced_args(
                        quality,
                        (1920, 1080),
                        FrameRate::FPS_60,
                        pace,
                    );
                    for pair in args.chunks(2) {
                        assert!(
                            pair[0].starts_with('-') && !pair[1].starts_with('-'),
                            "{pair:?}"
                        );
                    }
                    let mut names: Vec<_> = args.iter().step_by(2).collect();
                    names.sort();
                    names.dedup();
                    assert_eq!(names.len(), args.len() / 2, "an option twice: {args:?}");
                }
            }
        }
        let line = |backend, codec, quality| {
            encoder(backend, codec)
                .output_args(quality, (1920, 1080), FrameRate::FPS_60)
                .join(" ")
        };
        let x264 = line(Backend::Software, VideoCodec::H264, Quality::High);
        assert!(
            x264.starts_with("-c:v libx264 -preset faster -crf 19 -g 120 "),
            "{x264}"
        );
        let nvenc = line(Backend::Nvenc, VideoCodec::Av1, Quality::Small);
        assert!(
            nvenc.contains("av1_nvenc") && nvenc.contains("-cq 40"),
            "{nvenc}"
        );
        let vaapi = encoder(Backend::Vaapi, VideoCodec::Hevc);
        assert_eq!(vaapi.device_args()[1], "vaapi=gpu:/dev/dri/renderD128");
        assert!(line(Backend::Vaapi, VideoCodec::Hevc, Quality::Best).contains("-qp 17"));
    }

    #[test]
    fn only_leaving_out_frames_changes_the_arguments() {
        let line = |backend, codec, pace| {
            encoder(backend, codec)
                .paced_args(Quality::High, (1920, 1080), FrameRate::FPS_60, pace)
                .join(" ")
        };
        // Exactly as it was before there was a choice.
        assert_eq!(
            line(Backend::Software, VideoCodec::H264, Pace::Even),
            "-c:v libx264 -preset faster -crf 19 -g 120 -force_key_frames \
             expr:if(isnan(prev_forced_t),1,gte(t+0.002,(floor((prev_forced_t+0.002)/2)+1)*2)) \
             -fps_mode vfr -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv"
        );
        let replay = Pace::Changes { has_all_keys: true };
        let file = Pace::Changes {
            has_all_keys: false,
        };
        let keys = |line: &str| line.split_once("-force_key_frames ").unwrap().1.to_owned();
        for codec in VideoCodec::ALL {
            let (even, replay) = (
                line(Backend::Nvenc, codec, Pace::Even),
                line(Backend::Nvenc, codec, replay),
            );
            assert!(!even.contains("-bf") && replay.contains(" -bf 0 -delay 0 "));
            assert_eq!(keys(&even), keys(&replay), "a replay begins at any of them");
            let file = keys(&line(Backend::Nvenc, codec, file));
            assert!(file.contains("gte(n-prev_forced_n,60)"), "{file}");
            assert!(file.contains("/10)+1)*10)"), "{file}");
        }
        let x265 = line(Backend::Software, VideoCodec::Hevc, file);
        assert!(x265.contains("open-gop=0:rc-lookahead=0"), "{x265}");
    }

    #[test]
    fn sizes_decide_who_can() {
        let hardware = encoder(Backend::Nvenc, VideoCodec::H264);
        assert!(hardware.takes(1920, 1080) && !hardware.takes(5120, 1440));
        assert!(!hardware.takes(320, 90));
        assert!(encoder(Backend::Software, VideoCodec::H264).takes(5120, 32));
        assert!(!encoder(Backend::Software, VideoCodec::Av1).takes(640, 32));
    }

    #[test]
    fn a_failed_test_is_the_reason() {
        let catalog = EncoderCatalog::new(Ffmpeg::fake("5.1"));
        let software = encoder(Backend::Software, VideoCodec::H264);
        let say = |working: Vec<Encoder>, failed: Vec<(Encoder, String)>| {
            *catalog.found[&VideoCodec::H264].lock() = Some(Tested {
                working: working.into(),
                failed: failed.into(),
            });
            let picked = catalog.pick(VideoCodec::H264, EncoderPreference::Auto, (320, 100));
            picked.unwrap_err().to_string()
        };
        let failed = vec![
            (encoder(Backend::Nvenc, VideoCodec::H264), "no card".into()),
            (software, "Unrecognized option 'x'".into()),
        ];
        let text = say(Vec::new(), failed.clone());
        assert!(
            text.contains("libx264") && text.contains("Unrecognized option 'x'"),
            "{text}"
        );
        assert!(!text.contains("a build with"), "{text}");
        let text = say(Vec::new(), Vec::new());
        assert!(text.contains("a build with libx264"), "{text}");
        // One that works, but not at this size.
        let text = say(vec![encoder(Backend::Nvenc, VideoCodec::H264)], failed);
        assert!(text.contains("320x100"), "{text}");
    }

    #[test]
    #[ignore = "needs ffmpeg"]
    fn finds_working_encoders() {
        let catalog = EncoderCatalog::new(Ffmpeg::locate(None).unwrap());
        for codec in VideoCodec::ALL {
            let working = catalog.working(codec).unwrap();
            for encoder in working.iter() {
                println!("{encoder} {:?}", encoder.device);
            }
            assert!(working.iter().any(|e| e.backend == Backend::Software));
        }
        let picked = catalog
            .pick(VideoCodec::Hevc, EncoderPreference::Software, (32, 32))
            .unwrap();
        assert_eq!(picked[0].ffmpeg_name(), "libx264");
    }

    #[test]
    fn a_driver_with_a_limit() {
        for limit in 0..=12 {
            let mut tries = 0;
            let works = |count| {
                tries += 1;
                count <= limit
            };
            assert_eq!(most(9, works), limit.min(9));
            assert!(tries <= 5, "{tries}");
        }
        let mut room = Room::default();
        room.prove(2);
        assert!(room.take(|| false) && room.take(|| false));
        assert!(!room.take(|| false));
        // Another program has ended meanwhile.
        assert!(room.take(|| true));
        assert!(!room.take(|| false));
    }
}
