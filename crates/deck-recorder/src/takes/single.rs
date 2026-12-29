//! Saving a single file of somebody else with changes to it: a film, a song or a GIF.
//!
//! It becomes one file again, with all sounds that are not left out. What the file says about itself is kept, and the
//! cover of a song where the new format can have one. Subtitles and chapters are not.

use super::edit::{Edit, EditedVideo};
use super::gif;
use super::media::{About, Halt, Media, Probe};
use super::take::{FILE, Take, sound_id};
use super::write::{
    FileSettings, FileWriter, Foreign, KeptSound, Way, WriteAsk, Written, write_file,
};
use crate::encoder::{AudioCodec, AudioFileFormat};
use crate::error::RecorderError;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// What a film or a song can be saved as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipFormat {
    /// A film that every program can play.
    Mp4,
    /// A film with sounds in any format.
    Mkv,
    /// Pictures that move, without a sound.
    Gif,
    /// Only sound.
    #[serde(untagged)]
    Sound(AudioFileFormat),
}

impl ClipFormat {
    /// Those for a film.
    pub const FILMS: [Self; 2] = [Self::Mp4, Self::Mkv];
    /// Those for a GIF.
    pub const GIFS: [Self; 2] = [Self::Gif, Self::Mp4];
    /// Those for a file with only sound.
    pub const SOUNDS: [Self; 5] = [
        Self::Sound(AudioFileFormat::Mp3),
        Self::Sound(AudioFileFormat::M4a),
        Self::Sound(AudioFileFormat::Opus),
        Self::Sound(AudioFileFormat::Flac),
        Self::Sound(AudioFileFormat::Wav),
    ];

    /// The format that a file with this name has, or the one nearest to it that can be written.
    pub fn nearest(file: &Path, has_pictures: bool) -> Self {
        let ending = file.extension().unwrap_or_default().to_string_lossy();
        let ending = ending.to_ascii_lowercase();
        if has_pictures {
            return Self::by_name(file).unwrap_or(Self::Mkv);
        }
        Self::Sound(match ending.as_str() {
            "mp3" => AudioFileFormat::Mp3,
            // What has lost something already is not made ten times as large.
            "m4a" | "m4b" | "m4r" | "mp4" | "aac" | "wma" => AudioFileFormat::M4a,
            "ogg" | "oga" => AudioFileFormat::Ogg,
            "opus" | "weba" | "webm" => AudioFileFormat::Opus,
            "wav" => AudioFileFormat::Wav,
            _ => AudioFileFormat::Flac,
        })
    }

    /// The format of a film with this name, if it can be written with this very ending.
    fn by_name(file: &Path) -> Option<Self> {
        let ending = file.extension()?.to_str()?.to_ascii_lowercase();
        match ending.as_str() {
            "mp4" | "m4v" => Some(Self::Mp4),
            "mkv" => Some(Self::Mkv),
            "gif" => Some(Self::Gif),
            _ => None,
        }
    }

    /// Whether a file with this name can have this format, so that it need not have another name.
    pub fn is_of(self, file: &Path) -> bool {
        let ending = file.extension().unwrap_or_default().to_string_lossy();
        let ending = ending.to_ascii_lowercase();
        match self {
            Self::Mp4 | Self::Mkv | Self::Gif => Self::by_name(file) == Some(self),
            Self::Sound(AudioFileFormat::M4a) => matches!(&*ending, "m4a" | "m4b" | "m4r"),
            Self::Sound(AudioFileFormat::Ogg) => matches!(&*ending, "ogg" | "oga"),
            Self::Sound(format) => ending == format.extension(),
        }
    }

    /// Its usual name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Mkv => "MKV",
            Self::Gif => "GIF",
            Self::Sound(AudioFileFormat::M4a) => "M4A",
            Self::Sound(AudioFileFormat::Ogg) => "Ogg",
            Self::Sound(format) => format.name(),
        }
    }

    /// The ending of its files.
    pub const fn ending(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Gif => "gif",
            Self::Sound(format) => format.extension(),
        }
    }

    /// Whether a file of it can have the cover of an album.
    pub const fn has_cover(self) -> bool {
        matches!(
            self,
            Self::Sound(AudioFileFormat::Mp3 | AudioFileFormat::M4a | AudioFileFormat::Flac)
        )
    }
}

/// A file to save with changes.
#[derive(Debug, Clone)]
pub struct FileSave {
    /// The file that is read. It is never written.
    pub file: PathBuf,
    /// The changes, on the clock of [`Take::of_file`].
    pub edit: Arc<Edit>,
    /// What it becomes.
    pub format: ClipFormat,
    /// How good it becomes. A song keeps about the size that it had for every second.
    pub settings: FileSettings,
    /// Leave out where it was made, and whatever else nobody knows the meaning of.
    pub is_for_others: bool,
}

impl FileSave {
    /// What is to be done.
    fn ask(&self, probe: &Probe) -> Result<WriteAsk, RecorderError> {
        let take = Take::of_file(&self.file, probe)?;
        if self.edit.range(take.length).is_empty() {
            return Err(RecorderError::NothingToSave);
        }
        let has_pictures = probe.picture.is_some();
        let kept = |stream: usize| {
            let id = sound_id(FILE, stream);
            (!self.edit.track(&id).is_left_out).then_some(KeptSound { stream, id })
        };
        let sounds: Vec<_> = (0..probe.sounds).filter_map(kept).collect();
        if !has_pictures && sounds.is_empty() {
            return Err(RecorderError::NothingToSave);
        }
        let mut settings = self.settings.clone();
        // Most programs play no other sound in it.
        if self.format == ClipFormat::Mp4 {
            settings.sound.codec = AudioCodec::Aac;
        }
        let track = self.edit.track(FILE);
        if let Some(picture) = probe.picture.filter(|_| track.size.is_some()) {
            let video = EditedVideo { id: FILE, picture };
            settings.video.size = Some(gif::resized(video.canvas(&self.edit), &track));
        }
        if !has_pictures {
            settings.sound.bitrate = bitrate(&self.file, take.length, &settings);
        }
        let is_same = match self.format {
            // A film for Apple's programs is an MP4 but for its name.
            ClipFormat::Mp4 => self.format.is_of(&self.file) || has_ending(&self.file, "mov"),
            ClipFormat::Mkv => self.format.is_of(&self.file) || has_ending(&self.file, "webm"),
            ClipFormat::Gif | ClipFormat::Sound(_) => self.format.is_of(&self.file),
        };
        Ok(WriteAsk {
            file: self.file.clone(),
            file_start: Duration::ZERO,
            file_end: Some(take.length),
            picture: probe.picture,
            has_all_sounds: sounds.len() == probe.sounds,
            sounds,
            edit: self.edit.clone(),
            video: if has_pictures {
                FILE.to_owned()
            } else {
                String::new()
            },
            length: take.length,
            chapters: None,
            settings,
            foreign: Foreign {
                origin: probe.start,
                is_rough: probe.about.is_rough,
                is_converted: !is_same,
                keeps_cover: probe.about.has_cover && self.format.has_cover(),
                // Songs do not say where they are from.
                is_for_others: self.is_for_others && has_pictures,
            },
        })
    }
}

fn has_ending(file: &Path, ending: &str) -> bool {
    file.extension()
        .is_some_and(|own| own.eq_ignore_ascii_case(ending))
}

/// Kilobits per second of a song that has lost something already: as many as it had, or those of the settings if that
/// is more.
fn bitrate(file: &Path, length: Duration, settings: &FileSettings) -> u32 {
    const MOST: f64 = 320.0;
    let bytes = file.metadata().map_or(0, |data| data.len());
    let own = bytes as f64 * 8.0 / 1000.0 / length.as_secs_f64().max(0.001);
    (settings.sound.bitrate).max(own.ceil().min(MOST) as u32)
}

/// What becomes of a file with these changes that the user may not expect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileLoss {
    /// The cover of its album.
    pub cover: bool,
    /// Its subtitles.
    pub subtitles: bool,
    /// Its chapters.
    pub chapters: bool,
    /// The colors that only a brighter screen shows, as every new picture has the usual ones.
    pub hdr: bool,
}

impl FileLoss {
    /// What a file that says this about itself loses in this format.
    pub const fn of(about: &About, format: ClipFormat) -> Self {
        Self {
            cover: about.has_cover && !format.has_cover(),
            subtitles: about.has_subtitles,
            chapters: about.has_chapters,
            hdr: about.is_hdr,
        }
    }
}

/// Writes a file with its changes to `to`, which should have the ending of the format, and may only be a file that nobody
/// needs. As with [`write_file`] it is there when it is complete, or as it was. Blocks.
pub fn save_file(
    media: &dyn Media,
    writer: &dyn FileWriter,
    job: &FileSave,
    to: &Path,
    halt: &Halt,
    progress: &mut dyn FnMut(f32),
) -> Result<Written, RecorderError> {
    let probe = media.probe(&job.file, halt)?;
    if job.format == ClipFormat::Gif {
        let written = gif::save(job, probe.end, to, halt, progress);
        return match written {
            // Whatever failed because it was ended.
            Err(_) if halt.is_set() => Err(RecorderError::Closed),
            written => written.map(|written| Written {
                damage: written.damage.or(probe.damage),
                ..written
            }),
        };
    }
    let mut ask = job.ask(&probe)?;
    let mut write = |ask: &WriteAsk| write_file(media, writer, ask, to, halt, progress);
    let mut written = write(&ask);
    if let Err(error) = &written
        && !halt.is_set()
        && matches!(ask.way(), Way::Move | Way::EncodeSounds)
    {
        // Not everything that one of these can have fits into the other.
        log::info!("a file is encoded, as it cannot be copied: {error}");
        ask.foreign.is_converted = true;
        written = write(&ask);
    }
    let keeps_cover = ask.foreign.keeps_cover;
    if written.is_err() && !halt.is_set() && keeps_cover {
        // It may be in a format that the new file cannot have. The song is worth more.
        ask.foreign.keeps_cover = false;
        // If that is not why, the first error says what is.
        if let Ok(without) = write(&ask) {
            written = Ok(without);
        }
    }
    let has_lost_cover = keeps_cover && !ask.foreign.keeps_cover;
    written.map(|written| Written {
        damage: written.damage.or(probe.damage),
        has_lost_cover,
    })
}

#[cfg(test)]
mod tests;
