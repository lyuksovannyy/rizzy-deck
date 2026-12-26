//! The recorder's part of the settings file.

use crate::encoder::{
    AUDIO_BITRATES, AudioCodec, AudioFileFormat, AudioSupport, BitDepth, EncoderPreference,
    Quality, SampleRate, VideoCodec,
};
use crate::pacing::FrameRate;
use deck_core::settings::{Section, SettingDescriptor, SettingKind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The file format of the program recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Container {
    /// Matroska, which can be played however a recording ended.
    #[default]
    Mkv,
    /// MP4. It is recorded as Matroska and converted, without loss, when the recording ends.
    Mp4,
}

/// Where the replay buffer is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplayStorage {
    /// In memory: about 20 MB for ten seconds of 1080p60.
    #[default]
    Memory,
    /// In the cache folder, for long replays.
    Disk,
}

/// How to record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecorderSettings {
    /// Where recordings go; empty for `rizzy-deck` in the user's folder for videos.
    pub output_dir: String,
    /// The folder of a recording; see [`expand_template`](crate::expand_template).
    pub name_template: String,
    /// The folder of a replay.
    pub replay_template: String,
    /// The video format.
    pub codec: VideoCodec,
    /// What encodes it.
    pub encoder: EncoderPreference,
    /// Picture quality.
    pub quality: Quality,
    /// The file format of the program.
    pub container: Container,
    /// How sound in video files is stored.
    pub audio_codec: AudioCodec,
    /// Kilobits per second of compressed sound.
    pub audio_bitrate: u32,
    /// The format of files with only sound.
    pub audio_files: AudioFileFormat,
    /// How exactly the sound in video files is stored, if that is without loss.
    pub audio_bits: BitDepth,
    /// The same for files with only sound.
    pub audio_file_bits: BitDepth,
    /// The sample rate of all files, except for Opus.
    pub audio_rate: SampleRate,
    /// Record the program, the picture of the active scene.
    pub record_program: bool,
    /// Record the selected sources, each into its own file.
    pub record_sources: bool,
    /// The frame rate of files with a single source; zero for that of the scene.
    pub source_fps: u32,
    /// Start the replay buffer together with the application.
    pub replay_on_start: bool,
    /// The length of a replay in seconds.
    pub replay_seconds: u32,
    /// Where the replay buffer is kept.
    pub replay_storage: ReplayStorage,
    /// Also keep the selected sources, each on its own, for the replay.
    pub replay_sources: bool,
    /// Stop recording when less than this many gigabytes are free.
    pub min_free_gb: f64,
    /// The length of the fade between scenes in milliseconds; zero for none.
    pub transition_ms: u32,
    /// The ffmpeg program; empty to look for it.
    pub ffmpeg_path: String,
}

impl Default for RecorderSettings {
    fn default() -> Self {
        Self {
            output_dir: String::new(),
            name_template: "{date} {time}".to_owned(),
            replay_template: "Replay {date} {time}".to_owned(),
            codec: VideoCodec::H264,
            encoder: EncoderPreference::Auto,
            quality: Quality::High,
            container: Container::Mkv,
            audio_codec: AudioCodec::Aac,
            audio_bitrate: 192,
            audio_files: AudioFileFormat::Flac,
            // Both as they were before there was a choice.
            audio_bits: BitDepth::Bits24,
            audio_file_bits: BitDepth::Bits16,
            audio_rate: SampleRate::Hz48000,
            record_program: true,
            record_sources: false,
            source_fps: 0,
            replay_on_start: false,
            replay_seconds: 30,
            replay_storage: ReplayStorage::Memory,
            replay_sources: false,
            min_free_gb: 2.0,
            transition_ms: 300,
            ffmpeg_path: String::new(),
        }
    }
}

impl RecorderSettings {
    /// The folder for recordings.
    pub fn output_folder(&self) -> PathBuf {
        if !self.output_dir.trim().is_empty() {
            return PathBuf::from(self.output_dir.trim());
        }
        dirs::video_dir()
            .or_else(|| dirs::home_dir().map(|home| home.join("Videos")))
            .unwrap_or_else(std::env::temp_dir)
            .join("rizzy-deck")
    }

    /// The program to use, if one is set.
    pub fn ffmpeg(&self) -> Option<&Path> {
        let path = self.ffmpeg_path.trim();
        (!path.is_empty()).then(|| Path::new(path))
    }

    /// The length of a replay, from 5 seconds to an hour.
    pub fn replay_length(&self) -> Duration {
        Duration::from_secs(self.replay_seconds.clamp(5, 3600).into())
    }

    /// The length of the fade between scenes.
    pub fn transition(&self) -> Duration {
        Duration::from_millis(self.transition_ms.min(10_000).into())
    }

    /// The bytes that have to stay free.
    pub fn min_free(&self) -> u64 {
        (self.min_free_gb.clamp(0.1, 10_000.0) * f64::from(1 << 30)) as u64
    }

    /// About how many bytes a replay buffer of this length takes, for a picture of so many pixels
    /// at so many frames per second. The encoders keep the quality and not the size, so it is only
    /// a guess for a game or a film; a desktop takes less.
    pub fn replay_estimate(&self, pixels: u64, fps: f64) -> u64 {
        // Measured with 1080p60 in H.264.
        let megabits = match self.quality {
            Quality::Small => 6.0,
            Quality::Balanced => 10.0,
            Quality::High => 16.0,
            Quality::Best => 40.0,
        };
        let codec = match self.codec {
            VideoCodec::H264 => 1.0,
            VideoCodec::Hevc => 0.7,
            VideoCodec::Av1 => 0.6,
        };
        let part = pixels as f64 / f64::from(1920 * 1080) * (fps / 60.0);
        let seconds = self.replay_length().as_secs_f64();
        (megabits * codec * part * 125_000.0 * seconds) as u64
    }

    /// The same with other kinds of sound in place of those that ffmpeg cannot make.
    pub(crate) fn adapted_to(&self, support: &AudioSupport) -> Self {
        let codec = support.codec(self.audio_codec);
        let format = support.format(self.audio_files);
        if codec != self.audio_codec {
            let set = self.audio_codec.name();
            log::warn!("ffmpeg cannot make {set}: videos have {}", codec.name());
        }
        if format != self.audio_files {
            let set = self.audio_files.name();
            log::warn!(
                "ffmpeg cannot make {set}: sound files are {}",
                format.name()
            );
        }
        Self {
            audio_codec: codec,
            audio_files: format,
            ..self.clone()
        }
    }

    /// How the sound of video files is encoded, and the sample rate it has to have before.
    pub(crate) fn video_sound(&self) -> (Vec<String>, SampleRate) {
        let args = self.audio_codec.args(self.audio_bitrate, self.audio_bits);
        (args, self.audio_codec.rate(self.audio_rate))
    }

    /// The same for files with only sound.
    pub(crate) fn file_sound(&self) -> (Vec<String>, SampleRate) {
        let format = self.audio_files;
        let args = format.codec_args(self.audio_bitrate, self.audio_file_bits);
        (args, format.rate(self.audio_rate))
    }

    pub(crate) fn source_rate(&self, scene: FrameRate) -> FrameRate {
        match self.source_fps {
            0 => scene,
            fps => FrameRate::whole(fps),
        }
    }
}

impl Section for RecorderSettings {
    const NAME: &'static str = "recorder";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        let choice =
            |options: &[(&'static str, &'static str)]| SettingKind::choice(options.iter().copied());
        let bits = || SettingKind::choice([(16, "16 bit"), (24, "24 bit")]);
        vec![
            new(
                "output_dir",
                "Recordings folder",
                SettingKind::Path { directory: true },
            )
            .with_description("Empty for the folder \"rizzy-deck\" in your folder for videos.")
            .with_keywords(["output", "location", "directory"]),
            new("name_template", "Name of a recording", SettingKind::Text)
                .with_description(
                    "{date} {time} {year} {month} {day} {hour} {minute} {second} {scene} {title}; \
                     / makes a folder.",
                )
                .with_keywords(["file name", "template"]),
            new("replay_template", "Name of a replay", SettingKind::Text)
                .with_description("The same placeholders as for recordings.")
                .with_keywords(["file name", "template"]),
            new(
                "codec",
                "Video format",
                choice(&[
                    ("h264", "H.264 (plays everywhere)"),
                    ("hevc", "HEVC (smaller)"),
                    ("av1", "AV1 (smallest)"),
                ]),
            )
            .with_keywords(["codec", "h265"]),
            new(
                "encoder",
                "Encoder",
                choice(&[
                    ("auto", "Automatic"),
                    ("nvenc", "NVIDIA NVENC"),
                    ("vaapi", "VAAPI (AMD, Intel)"),
                    ("qsv", "Intel Quick Sync"),
                    ("amf", "AMD AMF"),
                    ("videotoolbox", "Apple VideoToolbox"),
                    ("software", "Processor"),
                ]),
            )
            .with_description("One that does not work here is replaced by the best that does.")
            .with_keywords(["gpu", "hardware", "cpu"]),
            new(
                "quality",
                "Video quality",
                choice(&[
                    ("small", "Small files"),
                    ("balanced", "Balanced"),
                    ("high", "High"),
                    ("best", "For editing"),
                ]),
            )
            .with_keywords(["bitrate", "preset"]),
            new(
                "container",
                "File format",
                choice(&[("mkv", "MKV"), ("mp4", "MP4")]),
            )
            .with_description("MP4 is converted from MKV when the recording ends.")
            .with_keywords(["container", "mkv", "mp4"]),
            new(
                "audio_codec",
                "Sound in videos",
                choice(&[
                    ("aac", "AAC (plays everywhere)"),
                    ("opus", "Opus (better at the same size)"),
                    ("flac", "FLAC (no loss)"),
                ]),
            )
            .with_description("Not every player reads Opus and FLAC, in MP4 fewer than in MKV.")
            .with_keywords(["audio", "codec", "format", "lossless"]),
            new(
                "audio_files",
                "Sound files",
                choice(&[
                    ("flac", "FLAC (no loss)"),
                    ("wav", "WAV (no loss, large)"),
                    ("mp3", "MP3"),
                    ("m4a", "M4A (AAC)"),
                    ("ogg", "Ogg Opus"),
                    ("opus", "Opus"),
                ]),
            )
            .with_description(
                "The format of files with a single source of sound. M4A is only complete at the end: \
                 if the computer crashes while recording, the file is lost.",
            )
            .with_keywords(["audio", "save", "format", "lossless", "aac"]),
            new(
                "audio_bitrate",
                "Bitrate of sound",
                SettingKind::choice(AUDIO_BITRATES.map(|rate| (rate, format!("{rate} kbit/s")))),
            )
            .with_description("For AAC, Opus, MP3 and M4A. More is better and larger.")
            .with_keywords(["audio", "quality", "kbps"]),
            new("audio_bits", "Bit depth in videos", bits())
                .with_description("For FLAC. 24 bit leaves room for editing, 16 bit is smaller.")
                .with_keywords(["audio", "sound", "quality"]),
            new("audio_file_bits", "Bit depth of sound files", bits())
                .with_description(
                    "For FLAC and WAV. 24 bit leaves room for editing, 16 bit is smaller.",
                )
                .with_keywords(["audio", "quality"]),
            new(
                "audio_rate",
                "Sample rate",
                SettingKind::choice([(48_000, "48 kHz"), (44_100, "44.1 kHz")]),
            )
            .with_description("48 kHz is usual for videos, 44.1 kHz for music. Opus always has 48 kHz.")
            .with_keywords(["audio", "sound", "hz"]),
            new("record_program", "Record the scene", SettingKind::Toggle)
                .with_description("The picture of the active scene with the mixed sound."),
            new(
                "record_sources",
                "Record sources separately",
                SettingKind::Toggle,
            )
            .with_description("Every selected source also gets a file of its own.")
            .with_keywords(["iso", "tracks", "multitrack"]),
            new(
                "source_fps",
                "Frame rate of single sources",
                SettingKind::number_in(0.0, 240.0, 1.0, "fps"),
            )
            .with_description("0 for that of the scene."),
            new(
                "replay_on_start",
                "Start instant replay with the app",
                SettingKind::Toggle,
            ),
            new(
                "replay_seconds",
                "Length of a replay",
                SettingKind::number_in(5.0, 3600.0, 5.0, "s"),
            )
            .with_description("A minute of 1080p60 takes about 120 MB."),
            new(
                "replay_storage",
                "Keep the replay buffer",
                choice(&[("memory", "In memory"), ("disk", "On disk")]),
            )
            .with_description(
                "Use the disk for more than a few minutes. In memory it takes at most a quarter of \
                 what this computer has, and gets shorter when that is reached.",
            )
            .with_keywords(["ram", "memory limit"]),
            new(
                "replay_sources",
                "Replay sources separately",
                SettingKind::Toggle,
            )
            .with_description("A saved replay also has a file for every selected source."),
            new(
                "min_free_gb",
                "Keep free",
                SettingKind::number_in(0.5, 500.0, 0.5, "GB"),
            )
            .with_description("Recording stops when less than this is free.")
            .with_keywords(["disk space", "storage"]),
            new(
                "transition_ms",
                "Fade between scenes",
                SettingKind::number_in(0.0, 5000.0, 50.0, "ms"),
            )
            .with_keywords(["transition", "cross-fade"]),
            new(
                "ffmpeg_path",
                "ffmpeg program",
                SettingKind::Path { directory: false },
            )
            .with_description("Empty to look for it."),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::settings::SettingsStore;

    #[test]
    fn every_setting_is_described_and_takes_its_choices() {
        let store = SettingsStore::in_memory();
        store.register::<RecorderSettings>();
        let fields = match serde_json::to_value(RecorderSettings::default()).unwrap() {
            serde_json::Value::Object(fields) => fields,
            other => panic!("{other}"),
        };
        let descriptors = RecorderSettings::descriptors();
        assert_eq!(descriptors.len(), fields.len());
        for descriptor in descriptors {
            assert!(fields.contains_key(&descriptor.key), "{}", descriptor.key);
            if let SettingKind::Choice { options } = descriptor.kind {
                for (value, _) in options {
                    store.set_value(&descriptor.id, value.clone()).unwrap();
                    assert_eq!(store.get_value(&descriptor.id), Some(value));
                }
            }
        }
    }

    fn read(text: &str) -> SettingsStore {
        let dir = tempfile::tempdir().unwrap();
        let paths = deck_core::paths::Paths::with_root(dir.path());
        paths.create_all().unwrap();
        std::fs::write(paths.settings_file(), text).unwrap();
        let store = SettingsStore::open(&paths).unwrap();
        store.register::<RecorderSettings>();
        store
    }

    #[test]
    fn an_old_file_loads_as_it_was() {
        // All there was of sound before the sample rate and the bit depth.
        let old = "[recorder]\ncodec = \"hevc\"\naudio_codec = \"flac\"\naudio_bitrate = 224\n\
                   audio_files = \"ogg\"\nreplay_seconds = 60\n";
        let settings: RecorderSettings = read(old).get();
        let wanted = RecorderSettings {
            codec: VideoCodec::Hevc,
            audio_codec: AudioCodec::Flac,
            audio_bitrate: 224,
            audio_files: AudioFileFormat::Ogg,
            replay_seconds: 60,
            ..RecorderSettings::default()
        };
        assert_eq!(settings, wanted);
        // FLAC in videos had 24 bit and sound files 16, all with 48 kHz.
        assert_eq!(settings.audio_bits, BitDepth::Bits24);
        assert_eq!(settings.audio_file_bits, BitDepth::Bits16);
        assert_eq!(settings.audio_rate, SampleRate::Hz48000);
    }

    #[test]
    fn what_nobody_knows_costs_only_itself() {
        let strange = "[recorder]\naudio_codec = \"vorbis\"\naudio_files = \"aiff\"\n\
                       audio_bits = 20\naudio_file_bits = 24\naudio_rate = 96000\n\
                       audio_bitrate = 128\nquality = \"best\"\n";
        let store = read(strange);
        let wanted = RecorderSettings {
            audio_file_bits: BitDepth::Bits24,
            audio_bitrate: 128,
            quality: Quality::Best,
            ..RecorderSettings::default()
        };
        assert_eq!(store.get::<RecorderSettings>(), wanted);
        // And it can still be changed.
        store.set_value("recorder.audio_rate", 44_100).unwrap();
        let settings: RecorderSettings = store.get();
        assert_eq!(settings.audio_rate, SampleRate::Hz44100);
        assert_eq!(settings.audio_bitrate, 128);
        assert!(store.set_value("recorder.audio_rate", 96_000).is_err());
        // MP3 has no 288, which older versions offered. What was set then stays.
        assert!(store.set_value("recorder.audio_bitrate", 288).is_err());
        let settings: RecorderSettings = read("[recorder]\naudio_bitrate = 288\n").get();
        assert_eq!(settings.audio_bitrate, 288);
    }

    #[test]
    fn sound_that_ffmpeg_cannot_make_is_replaced() {
        let settings = RecorderSettings {
            audio_codec: AudioCodec::Opus,
            audio_files: AudioFileFormat::Mp3,
            audio_rate: SampleRate::Hz44100,
            ..RecorderSettings::default()
        };
        assert_eq!(settings.adapted_to(&AudioSupport::default()), settings);
        let (args, rate) = settings.video_sound();
        assert_eq!((&*args[1], rate), ("libopus", SampleRate::Hz48000));
        let support = AudioSupport::with_encoders(|name| !name.starts_with("lib"));
        let settings = settings.adapted_to(&support);
        let (args, rate) = settings.video_sound();
        assert_eq!((&*args[1], rate), ("aac", SampleRate::Hz44100));
        let (args, rate) = settings.file_sound();
        assert_eq!((&*args[1], rate), ("flac", SampleRate::Hz44100));
    }

    #[test]
    fn limits() {
        let settings = RecorderSettings {
            replay_seconds: 0,
            min_free_gb: f64::NAN,
            output_dir: " /x ".into(),
            ..RecorderSettings::default()
        };
        assert_eq!(settings.replay_length(), Duration::from_secs(5));
        assert_eq!(settings.output_folder(), Path::new("/x"));
        assert_eq!(settings.min_free(), 0);
        assert!(
            RecorderSettings::default()
                .output_folder()
                .ends_with("rizzy-deck")
        );
    }
}
