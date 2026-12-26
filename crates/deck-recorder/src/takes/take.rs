//! What a manifest holds, for the player: videos and sounds, each made of the files that follow one
//! another.

use super::media::{Media, PictureInfo};
use super::view::TakeView;
use crate::error::RecorderError;
use crate::manifest::{Manifest, Mark, TrackKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The id of the program as a [`Tile`]. Its sounds are "program/0", the mix, "program/1" and so on;
/// the sounds in the file of the track `x` are "x/0" and so on.
pub const PROGRAM: &str = "program";

/// How many sounds can play at once: ffmpeg merges at most 64 channels.
pub const MAX_SOUNDS: usize = 32;

/// What kind of recording it is, which decides what is on at first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeKind {
    /// A composed video, perhaps with single sources beside it. Only the video and its mix are on.
    Program,
    /// Only single sources. All are on.
    Split,
    /// Single sources and a file with everybody's voice, which is off.
    Call,
}

/// A file, or one of the sounds in it, that is a part of a video or sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The file.
    pub file: PathBuf,
    /// Which of the audio streams of the file, from zero. Zero, and without a meaning, for a video.
    pub stream: usize,
    /// When it takes over from the part before, as a time of the take. Until then it is black or
    /// silent.
    pub from: Duration,
    /// The time of the take at which the file begins, which is also its first timestamp.
    pub file_start: Duration,
    /// The size and rate of its pictures, once known. `None` for a sound.
    pub picture: Option<PictureInfo>,
}

/// A video of a take.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    /// The id of its first track in the manifest, or [`PROGRAM`]. The same in every version.
    pub id: String,
    /// Its name for the user.
    pub label: String,
    /// What it shows.
    pub kind: TrackKind,
    /// Whose it is.
    pub user_id: Option<String>,
    /// Its files, in order, at least one.
    pub parts: Vec<Part>,
    /// What all its files take on the disk.
    pub bytes: u64,
    /// Whether it is shown while nothing else was chosen.
    pub is_on: bool,
}

/// A sound of a take.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    /// The id of its first track in the manifest, or one made from that of its video.
    pub id: String,
    /// Its name for the user.
    pub label: String,
    /// What it is.
    pub kind: TrackKind,
    /// Whose it is.
    pub user_id: Option<String>,
    /// Its files, in order, at least one.
    pub parts: Vec<Part>,
    /// The id of the [`Tile`] whose file it is in; `None` if it has a file of its own.
    pub in_tile: Option<String>,
    /// What all its files take on the disk; zero if it is in the file of a video.
    pub bytes: u64,
    /// Whether it is heard while nothing else was chosen.
    pub is_on: bool,
}

/// A recording, or a version of one.
#[derive(Debug, Clone, PartialEq)]
pub struct Take {
    /// Its folder.
    pub folder: PathBuf,
    /// What kind it is.
    pub kind: TakeKind,
    /// Its length.
    pub length: Duration,
    /// Its videos, in the order of the manifest, those that are off at first included.
    pub tiles: Vec<Tile>,
    /// Its sounds, likewise.
    pub sounds: Vec<Sound>,
    /// The marks, in order.
    pub marks: Vec<Mark>,
    /// False for one that was cut off, by a crash for example.
    pub is_complete: bool,
}

impl Take {
    /// What `manifest`, read from `folder` or from a version of it, holds. Files that lead out of the
    /// folder are left out. It looks at the files, so it blocks for a moment.
    ///
    /// Fails if no file is there.
    ///
    /// To be written by package 1.
    pub fn load(folder: &Path, manifest: &Manifest) -> Result<Self, RecorderError> {
        let _ = (folder, manifest);
        Err(RecorderError::NotYet("playing a recording"))
    }

    /// Asks the files what the manifest does not say: sizes and rates of the pictures, the sounds in
    /// video files, and the length of a take that was cut off. Blocks. Returns the ids of the videos
    /// and sounds that cannot be read, and why; they stay in the lists.
    ///
    /// To be written by package 1. So far it asks only for the pictures.
    pub fn measure(&mut self, media: &dyn Media) -> Vec<(String, RecorderError)> {
        let mut unreadable = Vec::new();
        for tile in &mut self.tiles {
            for part in &mut tile.parts {
                if part.picture.is_some() {
                    continue;
                }
                match media.probe(&part.file) {
                    Ok(probe) => part.picture = probe.picture,
                    Err(error) => unreadable.push((tile.id.clone(), error)),
                }
            }
        }
        unreadable
    }

    /// The video with this id.
    pub fn tile(&self, id: &str) -> Option<&Tile> {
        self.tiles.iter().find(|tile| tile.id == id)
    }

    /// The sound with this id.
    pub fn sound(&self, id: &str) -> Option<&Sound> {
        self.sounds.iter().find(|sound| sound.id == id)
    }

    /// The places in [`Self::tiles`] of what is shown with these choices.
    pub fn shown_tiles(&self, view: &TakeView) -> Vec<usize> {
        let shown = |(_, tile): &(usize, &Tile)| view.is_shown(&tile.id, tile.is_on);
        let tiles = self.tiles.iter().enumerate().filter(shown);
        tiles.map(|(index, _)| index).collect()
    }

    /// The places in [`Self::sounds`] of what is on with these choices, [`MAX_SOUNDS`] at most. One that
    /// is muted counts.
    pub fn sounds_on(&self, view: &TakeView) -> Vec<usize> {
        let on = |(_, sound): &(usize, &Sound)| view.is_shown(&sound.id, sound.is_on);
        let sounds = self.sounds.iter().enumerate().filter(on);
        sounds.map(|(index, _)| index).take(MAX_SOUNDS).collect()
    }
}

/// The part that is on at a time of the take. `None` before the first begins.
pub(super) fn part_at(parts: &[Part], at: Duration) -> Option<usize> {
    parts.iter().rposition(|part| part.from <= at)
}

impl Tile {
    /// Which of its parts is on; `None` before the first one, when it is black.
    pub fn part_at(&self, at: Duration) -> Option<usize> {
        part_at(&self.parts, at)
    }

    /// The size of its largest part, by which it is laid out. `None` if none is known.
    pub fn size(&self) -> Option<(u32, u32)> {
        let sizes = self.parts.iter().filter_map(|part| part.picture);
        let sizes = sizes.map(|picture| (picture.width, picture.height));
        sizes.max_by_key(|(width, height)| u64::from(*width) * u64::from(*height))
    }
}

impl Sound {
    /// Which of its parts is on; `None` before the first one, when it is silent.
    pub fn part_at(&self, at: Duration) -> Option<usize> {
        part_at(&self.parts, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::takes::TrackView;
    use crate::takes::fake::{FakeFile, FakeMedia, take};

    #[test]
    fn choices_go_before_what_is_on_at_first() {
        let mut take = take(&[(1920, 1080), (1280, 720)], 40);
        take.tiles[1].is_on = false;
        let mut view = TakeView::default();
        assert_eq!(take.shown_tiles(&view), [0]);
        assert_eq!(take.sounds_on(&view).len(), MAX_SOUNDS);
        for (id, is_shown) in [("Screen", false), ("Screen 2", true)] {
            let track = TrackView {
                is_shown: Some(is_shown),
                ..TrackView::default()
            };
            view.tracks.insert(id.into(), track);
        }
        assert_eq!(take.shown_tiles(&view), [1]);
    }

    #[test]
    fn the_part_and_the_size() {
        let mut take = take(&[(100, 100)], 0);
        let tile = &mut take.tiles[0];
        let mut second = tile.parts[0].clone();
        second.from = Duration::from_secs(4);
        second.file = "/take/second.mkv".into();
        second.picture = None;
        tile.parts[0].from = Duration::from_secs(1);
        tile.parts.push(second);
        assert_eq!(tile.part_at(Duration::ZERO), None);
        assert_eq!(tile.part_at(Duration::from_secs(1)), Some(0));
        assert_eq!(tile.part_at(Duration::from_secs(9)), Some(1));
        assert_eq!(tile.size(), Some((100, 100)));

        let media = FakeMedia::default();
        assert_eq!(take.measure(&media).len(), 1);
        media.add("/take/second.mkv", FakeFile::video(300, 200));
        assert!(take.measure(&media).is_empty());
        assert_eq!(take.tiles[0].size(), Some((300, 200)));
    }
}
