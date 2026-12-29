//! What a manifest holds, for the player: videos and sounds, each made of the files that follow one
//! another.

use super::decode::READING;
use super::edit::{Edit, EditedVideo};
use super::media::{Halt, Media, PictureInfo, Probe};
use super::view::TakeView;
use crate::error::RecorderError;
use crate::manifest::{Manifest, ManifestTrack, Mark, TrackKind, TrackSource};
use crate::pacing::FrameRate;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::iter::once;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// The id of the program as a [`Tile`]. Its sounds are "program/0", the mix, "program/1" and so on;
/// the sounds in the file of the track `x` are "x/0" and so on.
pub const PROGRAM: &str = "program";

/// The id of the [`Tile`] of a single file. Its sounds are "file/0" and so on, whether or not it has a video.
pub const FILE: &str = "file";

/// The id of the [`Sound`] with everybody's voice.
pub const ALL_VOICES: &str = "all voices";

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
    /// A single file that is no recording: a video with its sounds, or only sounds. One sound is on.
    File,
}

/// A file, or one of the sounds in it, that is a part of a video or sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The file.
    pub file: PathBuf,
    /// Which of the audio streams of the file, from zero. Zero, and without a meaning, for a video.
    pub stream: usize,
    /// When it takes over from the part before, as a time of the take. Until then it is black or
    /// silent. An old recording may not say it before [`Take::measure`]; then this is later than everything.
    pub from: Duration,
    /// The time of the take at which the file begins, which is also its first timestamp.
    pub file_start: Duration,
    /// The timestamp in the file that is the start of the take. It is zero in a recording, where all files count
    /// from the same moment. Files of others may begin anywhere, such as at a time of the day.
    pub origin: Duration,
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
    /// Its length. For one that was cut off only [`Self::measure`] finds the real one.
    pub length: Duration,
    /// Its videos, in the order of the manifest, those that are off at first included.
    pub tiles: Vec<Tile>,
    /// Its sounds, likewise.
    pub sounds: Vec<Sound>,
    /// The marks, in order.
    pub marks: Vec<Mark>,
    /// Files that the manifest names and that are not there, by the name it has for them. What has no other
    /// file is not in the lists.
    pub missing: Vec<String>,
    /// False for one that was cut off, by a crash for example.
    pub is_complete: bool,
}

/// When a part begins whose manifest does not say it, until [`Take::measure`] asked the file before it. It is
/// never on until then.
const NOT_KNOWN: Duration = Duration::MAX;
/// Two files of the same source that follow each other within this time are one video or sound.
const JOIN_MS: u64 = 1000;

/// A file a manifest names, unless it leads out of the folder.
pub fn inside(folder: &Path, file: &str) -> Option<PathBuf> {
    let file = Path::new(file);
    let plain = file
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    (plain && file.components().next().is_some()).then(|| folder.join(file))
}

/// Finds the files of a manifest.
struct Files<'a> {
    folder: &'a Path,
    missing: Vec<String>,
}

impl Files<'_> {
    /// The file and its size, if it is there.
    fn find(&mut self, name: &str) -> Option<(PathBuf, u64)> {
        let Some(file) = inside(self.folder, name) else {
            log::warn!(
                "{} names {name:?}, which is left out",
                self.folder.display()
            );
            return None;
        };
        match file.metadata() {
            Ok(data) if data.is_file() => Some((file, data.len())),
            _ => {
                self.missing.push(name.to_owned());
                None
            }
        }
    }
}

/// The tracks of the manifest that are one video or sound, in the order of their time.
struct Group<'a> {
    /// The first one in the manifest, which gives the id and the name.
    first: &'a ManifestTrack,
    tracks: Vec<&'a ManifestTrack>,
}

impl Group<'_> {
    /// Whether a track goes on where another of these ended, or the other way round: a part `x#2` of the
    /// track `x`, after its encoder failed, or the same source with another size.
    fn takes(&self, track: &ManifestTrack) -> bool {
        let part = track.id.rsplit_once('#');
        let part = part.filter(|(_, n)| n.parse::<u32>().is_ok());
        let is_part = part.is_some_and(|(id, _)| self.tracks.iter().any(|known| known.id == id));
        let follows = |a: &ManifestTrack, b: &ManifestTrack| {
            let end = a.start_offset_ms.saturating_add(a.duration_ms);
            a.start_offset_ms < b.start_offset_ms && b.start_offset_ms.abs_diff(end) <= JOIN_MS
        };
        let grew = |known: &&ManifestTrack| {
            track.source.is_some()
                && known.source == track.source
                && (follows(known, track) || follows(track, known))
        };
        self.first.kind == track.kind && (is_part || self.tracks.iter().any(grew))
    }
}

/// The tracks but those that are also `program` files.
fn groups<'a>(tracks: &'a [ManifestTrack], program: &[&String]) -> Vec<Group<'a>> {
    let mut groups: Vec<Group<'_>> = Vec::new();
    for track in tracks
        .iter()
        .filter(|track| !program.contains(&&track.file))
    {
        match groups.iter_mut().find(|group| group.takes(track)) {
            Some(group) => group.tracks.push(track),
            None => groups.push(Group {
                first: track,
                tracks: vec![track],
            }),
        }
    }
    for group in &mut groups {
        group.tracks.sort_by_key(|track| track.start_offset_ms);
    }
    groups
}

/// The program as a video, and its sounds.
fn program(files: &mut Files<'_>, manifest: &Manifest) -> Option<(Tile, Vec<Sound>)> {
    let program = manifest.program.as_ref()?;
    // Zero stands for a size that is not known.
    let picture = (program.width > 0 && program.height > 0).then_some(PictureInfo {
        width: program.width,
        height: program.height,
        fps: program.fps,
    });
    let mut bytes = 0;
    let mut parts = Vec::new();
    for (n, name) in once(&program.file).chain(&program.more_files).enumerate() {
        let Some((file, size)) = files.find(name) else {
            continue;
        };
        bytes += size;
        // Without single sources it is among the tracks as well, and these say when it starts.
        let track = manifest.tracks.iter().find(|track| track.file == *name);
        let file_start = track.map_or(if n == 0 { program.file_start_ms } else { 0 }, |track| {
            track.file_start_ms
        });
        let file_start = Duration::from_millis(file_start);
        let from = match n.checked_sub(1).map(|n| program.more_from_ms.get(n)) {
            None => file_start,
            Some(Some(from)) => Duration::from_millis(*from),
            Some(None) => track.map_or(NOT_KNOWN, |track| {
                Duration::from_millis(track.start_offset_ms)
            }),
        };
        parts.push(Part {
            file,
            stream: 0,
            // If the one before is gone, there is nothing to wait for.
            from: if parts.is_empty() { file_start } else { from },
            file_start,
            origin: Duration::ZERO,
            picture,
        });
    }
    let tile = Tile {
        id: PROGRAM.to_owned(),
        label: "Whole scene".to_owned(),
        kind: TrackKind::StreamVideo,
        user_id: None,
        bytes,
        is_on: true,
        parts,
    };
    if tile.parts.is_empty() {
        return None;
    }
    let names = program.audio_streams.iter().enumerate();
    let sounds = names.map(|(n, name)| {
        let mut sound = embedded(&tile, n);
        if n > 0 && !name.trim().is_empty() {
            sound.label.clone_from(name);
        }
        sound
    });
    let sounds = sounds.collect();
    Some((tile, sounds))
}

/// What the `n`th sound in the files of a video is called in an edit.
pub(super) fn sound_id(tile: &str, n: usize) -> String {
    format!("{tile}/{n}")
}

/// The `n`th sound in the files of a video.
fn embedded(tile: &Tile, n: usize) -> Sound {
    let is_program = tile.id == PROGRAM;
    let parts = tile.parts.iter().cloned().map(|part| Part {
        stream: n,
        picture: None,
        ..part
    });
    Sound {
        id: sound_id(&tile.id, n),
        label: match n {
            0 if is_program => "Whole mix".to_owned(),
            0 => tile.label.clone(),
            n => format!("{}, sound {}", tile.label, n + 1),
        },
        kind: TrackKind::StreamAudio,
        user_id: tile.user_id.clone(),
        parts: parts.collect(),
        in_tile: Some(tile.id.clone()),
        bytes: 0,
        // Beside the mix, the streams of the program would only double it.
        is_on: tile.is_on && (n == 0 || !is_program),
    }
}

impl Take {
    /// What `manifest`, read from `folder` or from a version of it, holds. Files that lead out of the
    /// folder are left out, and those that are not there are in [`Self::missing`]. It looks at the files, so
    /// it blocks for a moment.
    ///
    /// Fails if no file is there.
    pub fn load(folder: &Path, manifest: &Manifest) -> Result<Self, RecorderError> {
        let mut files = Files {
            folder,
            missing: Vec::new(),
        };
        let program = program(&mut files, manifest);
        let has_program = program.is_some();
        let named = manifest.program.iter();
        let named = named.flat_map(|program| once(&program.file).chain(&program.more_files));
        let named: Vec<&String> = named.collect();

        let (mut tiles, mut sounds) = (Vec::new(), Vec::new());
        if let Some((tile, streams)) = program {
            tiles.push(tile);
            sounds.extend(streams);
        }
        for Group { first, tracks } in groups(&manifest.tracks, &named) {
            let mut bytes = 0;
            let mut parts = Vec::new();
            for track in tracks {
                let Some((file, size)) = files.find(&track.file) else {
                    continue;
                };
                bytes += size;
                let file_start = Duration::from_millis(track.file_start_ms);
                let picture = track.width.zip(track.height);
                let picture = picture.filter(|(width, height)| *width > 0 && *height > 0);
                parts.push(Part {
                    file,
                    stream: 0,
                    // The start of the source is no reason to leave out what is before it.
                    from: match parts.is_empty() {
                        true => file_start,
                        false => Duration::from_millis(track.start_offset_ms),
                    },
                    file_start,
                    origin: Duration::ZERO,
                    picture: picture.map(|(width, height)| PictureInfo {
                        width,
                        height,
                        fps: track.fps,
                    }),
                });
            }
            if parts.is_empty() {
                continue;
            }
            let (id, label) = (first.id.clone(), first.label.clone());
            let (kind, user_id) = (first.kind, first.user_id.clone());
            let is_on = !has_program;
            if !kind.is_video() {
                sounds.push(Sound {
                    id,
                    label,
                    kind,
                    user_id,
                    parts,
                    in_tile: None,
                    bytes,
                    is_on,
                });
                continue;
            }
            let tile = Tile {
                id,
                label,
                kind,
                user_id,
                parts,
                bytes,
                is_on,
            };
            let has_sound = matches!(
                &first.source,
                Some(TrackSource::Video { audio, .. }) if !audio.is_empty()
            );
            if has_sound {
                sounds.push(embedded(&tile, 0));
            }
            tiles.push(tile);
        }

        let everybody = manifest.full_audio.as_ref();
        let everybody = everybody.filter(|name| {
            !named.contains(name) && manifest.tracks.iter().all(|track| track.file != **name)
        });
        let everybody = everybody.and_then(|name| files.find(name));
        let kind = match (has_program, &everybody) {
            (true, _) => TakeKind::Program,
            (false, Some(_)) => TakeKind::Call,
            (false, None) => TakeKind::Split,
        };
        if let Some((file, bytes)) = everybody {
            sounds.push(Sound {
                id: ALL_VOICES.to_owned(),
                label: "All voices".to_owned(),
                kind: TrackKind::UserAudio,
                user_id: None,
                parts: vec![Part {
                    file,
                    stream: 0,
                    from: Duration::ZERO,
                    file_start: Duration::ZERO,
                    origin: Duration::ZERO,
                    picture: None,
                }],
                in_tile: None,
                bytes,
                // It would only double the single voices, if these are there.
                is_on: tiles.is_empty() && sounds.is_empty(),
            });
        }
        if tiles.is_empty() && sounds.is_empty() {
            return Err(RecorderError::NothingToPlay);
        }
        let mut marks = manifest.marks.clone();
        marks.sort_by_key(|mark| mark.start_ms);
        let mut take = Self {
            folder: folder.to_owned(),
            kind,
            length: Duration::from_millis(manifest.duration_ms),
            tiles,
            sounds,
            marks,
            missing: files.missing,
            is_complete: manifest.complete,
        };
        take.limit_sounds();
        Ok(take)
    }

    /// A single file that is no recording, by what was [found](Media::probe) in it. Nothing is ever written beside it,
    /// so there is no [`TakeStore`](super::TakeStore) for it. It is measured already.
    ///
    /// Several sounds in it are the same in other languages, so only one of them is on: the one the file says, or the
    /// first.
    ///
    /// Fails if there is nothing in it, or if nobody can tell how long it is.
    pub fn of_file(file: &Path, probe: &Probe) -> Result<Self, RecorderError> {
        if probe.picture.is_none() && probe.sounds == 0 {
            return Err(RecorderError::NothingToPlay);
        }
        let length = probe.end.map(|end| end.saturating_sub(probe.start));
        let Some(length) = length.filter(|length| !length.is_zero()) else {
            return Err(RecorderError::Ffmpeg {
                what: READING.to_owned(),
                message: "nothing in it says how long it is".to_owned(),
            });
        };
        let name = file.file_stem().unwrap_or(file.as_os_str());
        let label = name.to_string_lossy().into_owned();
        let bytes = file.metadata().map_or(0, |data| data.len());
        let part = Part {
            file: file.to_owned(),
            stream: 0,
            from: Duration::ZERO,
            file_start: Duration::ZERO,
            origin: probe.start,
            picture: probe.picture,
        };
        let tile = Tile {
            id: FILE.to_owned(),
            label,
            kind: TrackKind::StreamVideo,
            user_id: None,
            parts: vec![part],
            bytes,
            is_on: true,
        };
        let has_video = probe.picture.is_some();
        let on = probe.about.sounds.iter().position(|it| it.is_default);
        let sounds = (0..probe.sounds).map(|n| {
            let about = probe.about.sounds.get(n);
            let title = about.and_then(|about| about.title.as_ref().or(about.language.as_ref()));
            let is_own = !has_video && n == 0;
            Sound {
                label: match title {
                    Some(title) if probe.sounds > 1 => title.clone(),
                    None if probe.sounds > 1 => format!("Sound {}", n + 1),
                    _ => tile.label.clone(),
                },
                in_tile: has_video.then(|| tile.id.clone()),
                bytes: if is_own { bytes } else { 0 },
                is_on: n == on.unwrap_or(0),
                ..embedded(&tile, n)
            }
        });
        let sounds = sounds.collect();
        Ok(Self {
            folder: file.parent().unwrap_or(file).to_owned(),
            kind: TakeKind::File,
            length,
            tiles: if has_video { vec![tile] } else { Vec::new() },
            sounds,
            marks: Vec::new(),
            missing: Vec::new(),
            is_complete: probe.damage.is_none(),
        })
    }

    /// Asks the files what the manifest does not say: sizes and rates of the pictures, the sounds in
    /// video files, and the length of a take that was cut off. Blocks. Returns the ids of the videos
    /// and sounds that cannot be read, and why; they stay in the lists.
    ///
    /// A file is asked only if there is something to learn from it, so a recent recording is ready at once.
    ///
    /// `halt` ends it early. Then the take is as it was, and nothing is returned: ask [`Halt::is_set`].
    pub fn measure(&mut self, media: &dyn Media, halt: &Halt) -> Vec<(String, RecorderError)> {
        let is_whole = self.is_complete && !self.length.is_zero();
        let mut wanted: Vec<PathBuf> = Vec::new();
        for tile in &self.tiles {
            for (n, part) in tile.parts.iter().enumerate() {
                let next = tile.parts.get(n + 1);
                let says_start = next.is_none_or(|next| next.from != NOT_KNOWN);
                if !is_whole || part.picture.is_none() || !says_start {
                    wanted.push(part.file.clone());
                }
            }
        }
        if !is_whole {
            let own = self.sounds.iter().filter(|sound| sound.in_tile.is_none());
            wanted.extend(
                own.flat_map(|sound| &sound.parts)
                    .map(|part| part.file.clone()),
            );
        }
        let mut found = probe_all(media, wanted, halt);
        if halt.is_set() {
            return Vec::new();
        }
        if !is_whole {
            let ends = found.values().flatten().filter_map(|probe| probe.end);
            self.length = ends.max().unwrap_or(self.length);
        }

        let mut unreadable = Vec::new();
        for tile in &mut self.tiles {
            let mut streams = 0;
            for n in 0..tile.parts.len() {
                let part = &mut tile.parts[n];
                let answer = found.get(&part.file);
                let probe = answer.and_then(|answer| answer.as_ref().ok());
                let has_failed = answer.is_some() && probe.is_none();
                if let Some(probe) = probe {
                    streams = streams.max(probe.sounds);
                    match (part.picture.as_mut(), probe.picture) {
                        (Some(known), Some(new)) => known.fps = known.fps.or(new.fps),
                        (None, Some(new)) => part.picture = Some(new),
                        (_, None) => {
                            let error = RecorderError::Ffmpeg {
                                what: READING.to_owned(),
                                message: "there is no video in it".to_owned(),
                            };
                            unreadable.push((tile.id.clone(), error));
                        }
                    }
                }
                let (start, end) = (part.from, probe.and_then(|probe| probe.end));
                if let Some(next) = tile.parts.get_mut(n + 1)
                    && next.from == NOT_KNOWN
                {
                    // It is black until its time, so it can take the place of one that cannot be read.
                    next.from = match end {
                        _ if has_failed => start,
                        Some(end) => end.max(start),
                        None => self.length,
                    };
                }
            }
            for part in &tile.parts {
                if let Some(Err(_)) = found.get(&part.file)
                    && let Some(Err(error)) = found.remove(&part.file)
                {
                    unreadable.push((tile.id.clone(), error));
                }
            }

            let is_inside = |sound: &Sound| sound.in_tile.as_ref() == Some(&tile.id);
            if !self.sounds.iter().any(is_inside) {
                self.sounds.extend((0..streams).map(|n| embedded(tile, n)));
            }
            for sound in self.sounds.iter_mut().filter(|sound| is_inside(sound)) {
                for (part, video) in sound.parts.iter_mut().zip(&tile.parts) {
                    part.from = video.from;
                }
                // A file may have fewer sounds than the others.
                sound.parts.retain(|part| match found.get(&part.file) {
                    Some(Ok(probe)) => part.stream < probe.sounds,
                    _ => true,
                });
            }
        }
        self.sounds.retain(|sound| !sound.parts.is_empty());
        for sound in self.sounds.iter().filter(|sound| sound.in_tile.is_none()) {
            for part in &sound.parts {
                if let Some(Err(_)) = found.get(&part.file)
                    && let Some(Err(error)) = found.remove(&part.file)
                {
                    unreadable.push((sound.id.clone(), error));
                }
            }
        }
        self.limit_sounds();
        unreadable
    }

    /// Turns off what is on at first but cannot be, as there is too much.
    fn limit_sounds(&mut self) {
        let on = self.sounds.iter_mut().filter(|sound| sound.is_on);
        for sound in on.skip(MAX_SOUNDS) {
            sound.is_on = false;
        }
    }

    /// Pictures per second: the highest rate among the videos, up to 60. A [`Player`](super::Player) goes by it,
    /// and a trim should. `None` without a video.
    pub fn picture_rate(&self) -> Option<FrameRate> {
        let parts = self.tiles.iter().flat_map(|tile| &tile.parts);
        let rates = parts.filter_map(|part| part.picture);
        let rates = rates.map(|picture| picture.fps.unwrap_or(FrameRate::FPS_60));
        let rate = rates.max_by(|a, b| a.as_f64().total_cmp(&b.as_f64()))?;
        Some(match rate.as_f64() > 60.0 {
            true => FrameRate::FPS_60,
            false => rate,
        })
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

/// What is in these files, asked a few at a time.
fn probe_all(
    media: &dyn Media,
    mut files: Vec<PathBuf>,
    halt: &Halt,
) -> BTreeMap<PathBuf, Result<Probe, RecorderError>> {
    files.sort_unstable();
    files.dedup();
    let found = Mutex::new(BTreeMap::new());
    for some in files.chunks(Halt::AT_ONCE) {
        if halt.is_set() {
            break;
        }
        std::thread::scope(|scope| {
            for file in some {
                let found = &found;
                scope.spawn(move || {
                    let answer = media.probe(file, halt);
                    found.lock().insert(file.clone(), answer);
                });
            }
        });
    }
    found.into_inner()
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

    /// The video that is edited at this time: one of its files. `None` if its size is not known.
    pub fn video_at(&self, at: Duration) -> Option<EditedVideo<'_>> {
        let part = self.parts.get(self.part_at(at).unwrap_or(0))?;
        let mut others = self.parts.iter();
        let picture = part
            .picture
            .or_else(|| others.find_map(|part| part.picture));
        Some(EditedVideo {
            id: &self.id,
            picture: picture?,
        })
    }

    /// The size of its largest part, by which it is laid out. `None` if none is known.
    pub fn size(&self) -> Option<(u32, u32)> {
        let sizes = self.parts.iter().filter_map(|part| part.picture);
        let sizes = sizes.map(|picture| (picture.width, picture.height));
        sizes.max_by_key(|(width, height)| u64::from(*width) * u64::from(*height))
    }

    /// The same after cropping and turning.
    pub fn size_with(&self, edit: &Edit) -> Option<(u32, u32)> {
        let (width, height) = self.size()?;
        let track = edit.track(&self.id);
        if track.crop.is_none() {
            return Some(match track.is_on_its_side() {
                true => (height, width),
                false => (width, height),
            });
        }
        let video = EditedVideo {
            id: &self.id,
            picture: PictureInfo {
                width,
                height,
                fps: None,
            },
        };
        let left = video.canvas(edit);
        Some((left.width, left.height))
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
    use crate::manifest::ProgramFile;
    use crate::pacing::FrameRate;
    use crate::scene::SourceSpec;
    use crate::takes::AboutSound;
    use crate::takes::TrackView;
    use crate::takes::fake::{FakeFile, FakeMedia, LENGTH, take};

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
        assert_eq!(take.measure(&media, &Halt::default()).len(), 1);
        media.add("/take/second.mkv", FakeFile::video(300, 200));
        assert!(take.measure(&media, &Halt::default()).is_empty());
        assert_eq!(take.tiles[0].size(), Some((300, 200)));
    }

    fn track(id: &str, kind: TrackKind, (start, length): (u64, u64)) -> ManifestTrack {
        ManifestTrack {
            id: id.into(),
            kind,
            label: format!("The {id}"),
            user_id: None,
            file: format!("{id}/file.mkv"),
            start_offset_ms: start,
            file_start_ms: 0,
            duration_ms: length,
            bytes: 0,
            width: None,
            height: None,
            fps: None,
            skips_unchanged: false,
            marks: Vec::new(),
            source: None,
        }
    }

    fn window(id: &str, audio: &[&str]) -> Option<TrackSource> {
        Some(TrackSource::Video {
            spec: SourceSpec::Window {
                id: id.into(),
                title: String::new(),
            },
            audio: audio.iter().map(|id| (*id).into()).collect(),
        })
    }

    fn manifest(tracks: Vec<ManifestTrack>) -> Manifest {
        let json = r#"{"kind": "recording", "call_type": "server", "date": "", "created_unix_ms": 0,
            "duration_ms": 10000, "full_audio": null, "tracks": []}"#;
        Manifest {
            tracks,
            ..serde_json::from_str(json).unwrap()
        }
    }

    fn scene(more: &[&str]) -> ProgramFile {
        ProgramFile {
            file: "program.mkv".into(),
            audio_streams: vec!["Program".into(), "Game".into()],
            width: 1920,
            height: 1080,
            fps: None,
            file_start_ms: 0,
            more_files: more.iter().map(|name| (*name).into()).collect(),
            more_from_ms: Vec::new(),
        }
    }

    /// Writes every file with four bytes, but for `without`, and loads the take.
    fn load(manifest: &Manifest, without: &[&str]) -> (tempfile::TempDir, Take) {
        let dir = tempfile::tempdir().unwrap();
        let program = manifest.program.iter();
        let names = program.flat_map(|program| once(&program.file).chain(&program.more_files));
        let names = names.chain(&manifest.full_audio);
        let names = names.chain(manifest.tracks.iter().map(|track| &track.file));
        for name in names.filter(|name| !without.contains(&name.as_str())) {
            if let Some(path) = inside(dir.path(), name) {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "file").unwrap();
            }
        }
        let take = Take::load(dir.path(), manifest).unwrap();
        (dir, take)
    }

    /// The ids, with a star for what is on.
    fn listed(take: &Take) -> (Vec<String>, Vec<String>) {
        let name = |id: &String, is_on: bool| format!("{id}{}", if is_on { "*" } else { "" });
        let tiles = take.tiles.iter().map(|tile| name(&tile.id, tile.is_on));
        let sounds = take.sounds.iter().map(|sound| name(&sound.id, sound.is_on));
        (tiles.collect(), sounds.collect())
    }

    fn starts(parts: &[Part]) -> Vec<u128> {
        parts.iter().map(|part| part.from.as_millis()).collect()
    }

    #[test]
    fn files_that_follow_one_another_are_one_video() {
        use TrackKind::{CameraVideo, StreamAudio, StreamVideo};
        let of = |id: &str, kind, times, source| ManifestTrack {
            source,
            ..track(id, kind, times)
        };
        let tracks = vec![
            of("Game", StreamVideo, (500, 3500), window("w1", &["a"])),
            // Another window of the same name, and one that was closed for a while.
            of("Game (2)", StreamVideo, (0, 10_000), window("w2", &[])),
            // It grew, and then its encoder failed.
            ManifestTrack {
                width: Some(2560),
                height: Some(1440),
                fps: Some(FrameRate::FPS_30),
                ..of("Game (3)", StreamVideo, (4600, 1400), window("w1", &["a"]))
            },
            of(
                "Game (3)#2",
                StreamVideo,
                (6000, 2000),
                window("w1", &["a"]),
            ),
            of("Game (4)", StreamVideo, (9900, 100), window("w1", &["a"])),
            of(
                "Game camera",
                CameraVideo,
                (4100, 100),
                window("w1", &["a"]),
            ),
            // Only names of the call recorder, which does not say its sources.
            track("music", StreamAudio, (0, 5000)),
            track("music two", StreamAudio, (5000, 5000)),
            track("music#2", StreamAudio, (6000, 4000)),
            track("C#", StreamAudio, (0, 10_000)),
        ];
        let (_dir, take) = load(&manifest(tracks), &[]);
        assert_eq!(take.kind, TakeKind::Split);
        let (tiles, sounds) = listed(&take);
        assert_eq!(tiles, ["Game*", "Game (2)*", "Game (4)*", "Game camera*"]);
        assert_eq!(
            sounds,
            [
                "Game/0*",
                "Game (4)/0*",
                "Game camera/0*",
                "music*",
                "music two*",
                "C#*"
            ]
        );
        let game = take.tile("Game").unwrap();
        // The first is black by itself until 500.
        assert_eq!(starts(&game.parts), [0, 4600, 6000]);
        assert_eq!((game.bytes, game.label.as_str()), (12, "The Game"));
        assert_eq!(game.size(), Some((2560, 1440)));
        let sound = take.sound("Game/0").unwrap();
        assert_eq!(starts(&sound.parts), [0, 4600, 6000]);
        assert_eq!(sound.in_tile.as_deref(), Some("Game"));
        assert_eq!(starts(&take.sound("music").unwrap().parts), [0, 6000]);
    }

    #[test]
    fn beside_a_program_everything_is_off() {
        use TrackKind::{StreamVideo, UserAudio};
        let mut manifest = manifest(vec![
            track("Screen", StreamVideo, (0, 10_000)),
            track("Ann", UserAudio, (0, 10_000)),
        ]);
        manifest.program = Some(scene(&[]));
        manifest.full_audio = Some("all audio.flac".into());
        let (_dir, take) = load(&manifest, &[]);
        assert_eq!(take.kind, TakeKind::Program);
        let (tiles, sounds) = listed(&take);
        assert_eq!(tiles, ["program*", "Screen"]);
        let wanted = ["program/0*", "program/1", "Ann", "all voices"];
        assert_eq!(sounds, wanted);
        assert_eq!(take.sounds[0].label, "Whole mix");
        assert_eq!(
            (
                take.sounds[1].label.as_str(),
                take.sounds[1].parts[0].stream
            ),
            ("Game", 1)
        );

        // Without its file it is as if there had been none.
        let (_dir, take) = load(&manifest, &["program.mkv"]);
        assert_eq!(take.missing, ["program.mkv"]);
        assert_eq!(take.kind, TakeKind::Call);
        let (tiles, sounds) = listed(&take);
        assert_eq!((tiles.len(), tiles[0].as_str()), (1, "Screen*"));
        assert_eq!(sounds, ["Ann*", "all voices"]);

        // And if only everybody's voice is left, that is on.
        let without = ["program.mkv", "Screen/file.mkv", "Ann/file.mkv"];
        let (_dir, take) = load(&manifest, &without);
        assert_eq!(listed(&take).1, ["all voices*"]);
        assert_eq!(take.missing.len(), 3);
    }

    #[test]
    fn a_program_among_the_tracks_is_not_listed_twice() {
        let listed_too = |id: &str, file: &str, start, file_start| ManifestTrack {
            file: file.into(),
            file_start_ms: file_start,
            ..track(id, TrackKind::StreamVideo, (start, 5000))
        };
        let mut manifest = manifest(vec![
            listed_too("program", "program.mkv", 0, 40),
            listed_too("program#2", "program_2.mkv", 5000, 0),
        ]);
        manifest.program = Some(scene(&["program_2.mkv"]));
        let (_dir, take) = load(&manifest, &[]);
        assert_eq!(listed(&take).0, ["program*"]);
        assert_eq!(starts(&take.tiles[0].parts), [40, 5000]);
        assert_eq!(take.tiles[0].parts[0].file_start.as_millis(), 40);
    }

    #[test]
    fn the_parts_of_a_program_follow_one_another() {
        let mut manifest = manifest(vec![track("Mic", TrackKind::LocalMic, (0, 10_000))]);
        let more = ["program_2.mkv", "program_3.mkv"];
        manifest.program = Some(scene(&more));
        // An old one, which has to be asked.
        let (dir, mut take) = load(&manifest, &[]);
        assert_eq!(take.tiles[0].part_at(Duration::from_secs(9999)), Some(0));
        let media = FakeMedia::default();
        media.set_others(FakeFile {
            sounds: 2,
            end: Duration::from_secs(4),
            ..FakeFile::video(1920, 1080)
        });
        let second = dir.path().join("program_2.mkv");
        let broken = FakeFile {
            broken: Some("Oh no".into()),
            ..FakeFile::sound()
        };
        media.add(&second, broken);
        let unreadable = take.measure(&media, &Halt::default());
        let ids: Vec<_> = unreadable.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, [PROGRAM]);
        // The third is on instead of the second, which cannot be read.
        assert_eq!(starts(&take.tiles[0].parts), [0, 4000, 4000]);
        assert_eq!(starts(&take.sounds[1].parts), [0, 4000, 4000]);
        // Neither the last part nor the microphone had anything to say.
        assert_eq!(media.asked().len(), 2);

        // A new one says it, and one whose first file is gone begins with the second.
        manifest.program.as_mut().unwrap().more_from_ms = vec![3000, 7000];
        let (_dir, mut take) = load(&manifest, &[]);
        assert_eq!(starts(&take.tiles[0].parts), [0, 3000, 7000]);
        assert!(
            take.measure(&FakeMedia::default(), &Halt::default())
                .is_empty()
        );
        let (_dir, take) = load(&manifest, &["program.mkv"]);
        assert_eq!(starts(&take.tiles[0].parts), [0, 7000]);
    }

    #[test]
    fn files_say_what_the_manifest_does_not() {
        let mut manifest = manifest(vec![
            track("Stream", TrackKind::StreamVideo, (0, 9000)),
            track("Camera", TrackKind::CameraVideo, (0, 9000)),
            track("Ann", TrackKind::UserAudio, (0, 9000)),
        ]);
        manifest.complete = false;
        manifest.duration_ms = 5000;
        let (dir, mut take) = load(&manifest, &[]);
        assert_eq!(listed(&take).1, ["Ann*"]);
        let media = FakeMedia::default();
        let file = |id: &str| dir.path().join(id).join("file.mkv");
        let stream = FakeFile {
            sounds: 2,
            end: Duration::from_millis(9300),
            ..FakeFile::video(1280, 720)
        };
        media.add(file("Stream"), stream);
        // It should have a video.
        media.add(file("Camera"), FakeFile::sound());
        let unreadable = take.measure(&media, &Halt::default());
        let ids: Vec<_> = unreadable.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["Camera", "Ann"]);
        assert_eq!(take.length, LENGTH);
        assert_eq!(take.tiles[0].size(), Some((1280, 720)));
        let sounds = listed(&take).1;
        assert_eq!(sounds, ["Ann*", "Stream/0*", "Stream/1*", "Camera/0*"]);
        assert_eq!(take.sounds[2].label, "The Stream, sound 2");
        // Asked again, nothing is added twice.
        take.measure(&media, &Halt::default());
        assert_eq!(take.sounds.len(), 4);
    }

    #[test]
    fn more_sounds_than_can_play_are_off() {
        let voices = (0..40).map(|n| track(&format!("{n}"), TrackKind::UserAudio, (0, 9)));
        let (_dir, take) = load(&manifest(voices.collect()), &[]);
        let on = take.sounds.iter().filter(|sound| sound.is_on);
        assert_eq!((on.count(), take.sounds.len()), (MAX_SOUNDS, 40));
    }

    #[test]
    fn a_manifest_cannot_name_files_outside_of_its_folder() {
        let folder = Path::new("/recordings/a");
        assert_eq!(inside(folder, "../b/x"), None);
        assert_eq!(inside(folder, "/etc/passwd"), None);
        assert_eq!(inside(folder, ""), None);
        assert_eq!(
            inside(folder, "a/x.mkv"),
            Some("/recordings/a/a/x.mkv".into())
        );

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("secret"), "x").unwrap();
        let own = dir.path().join("own");
        std::fs::create_dir(&own).unwrap();
        let mut outside = track("a", TrackKind::StreamVideo, (0, 1));
        outside.file = "../secret".into();
        let manifest = manifest(vec![outside]);
        let error = Take::load(&own, &manifest).unwrap_err();
        assert!(matches!(error, RecorderError::NothingToPlay), "{error}");
    }

    #[test]
    fn a_single_file_is_a_take() {
        let about = |title: Option<&str>, language: Option<&str>, is_default| AboutSound {
            title: title.map(Into::into),
            language: language.map(Into::into),
            is_default,
        };
        let file = Path::new("/films/Lake.ts");
        let mut probe = Probe {
            picture: FakeFile::video(1920, 1080).picture,
            sounds: 3,
            start: Duration::from_secs(100),
            end: Some(Duration::from_secs(112)),
            ..Probe::default()
        };
        let take = Take::of_file(file, &probe).unwrap();
        assert_eq!((take.kind, take.length.as_secs()), (TakeKind::File, 12));
        assert_eq!(take.folder, Path::new("/films"));
        let part = &take.tiles[0].parts[0];
        assert_eq!((part.from, part.origin), (Duration::ZERO, probe.start));
        // Nobody wants to hear all languages at once.
        let sounds = ["file/0*", "file/1", "file/2"];
        assert_eq!(
            listed(&take),
            (vec!["file*".into()], sounds.map(String::from).into())
        );
        assert_eq!(take.sounds[1].label, "Sound 2");
        assert_eq!(take.sounds[2].parts[0].stream, 2);
        assert_eq!(take.sounds[2].parts[0].origin, probe.start);

        probe.about.sounds = vec![
            about(None, Some("eng"), false),
            about(Some("Commentary"), Some("ger"), true),
            about(None, None, false),
        ];
        let take = Take::of_file(file, &probe).unwrap();
        assert_eq!(listed(&take).1, ["file/0", "file/1*", "file/2"]);
        let labels: Vec<_> = take.sounds.iter().map(|sound| &*sound.label).collect();
        assert_eq!(labels, ["eng", "Commentary", "Sound 3"]);

        // Without a video, and with a single sound, which is called like the file.
        (probe.picture, probe.sounds) = (None, 1);
        let take = Take::of_file(file, &probe).unwrap();
        assert!(take.tiles.is_empty() && take.sounds[0].in_tile.is_none());
        assert_eq!(take.sounds[0].label, "Lake");
        probe.end = None;
        assert!(Take::of_file(file, &probe).is_err());
        probe.sounds = 0;
        let nothing = Take::of_file(file, &probe).unwrap_err();
        assert!(matches!(nothing, RecorderError::NothingToPlay));
    }

    /// What the recorder wrote on 26 December, without the marks and most of the sounds.
    #[test]
    fn a_real_split_recording() {
        let video = |id: &str, source: &str| {
            format!(
                r#"{{"id": "{id}/stream", "kind": "stream_video", "label": "{id}", "user_id": null,
                "file": "{id}/stream.mkv", "start_offset_ms": 0, "duration_ms": 9546, "bytes": 5,
                "source": {{"video": {{"spec": {{"type": "display", "id": "portal:{source}"}},
                "audio": []}}}}}}"#
            )
        };
        let text = format!(
            r#"{{"kind": "recording", "call_type": "server", "date": "2026-12-26",
            "created_unix_ms": 1798289571876, "duration_ms": 9546, "full_audio": null, "tracks": [
            {}, {}, {}, {{"id": "Microphone/audio", "kind": "local_mic", "label": "Microphone",
            "user_id": null, "file": "Microphone/audio.flac", "start_offset_ms": 17,
            "duration_ms": 9529, "bytes": 9858,
            "source": {{"audio": {{"id": "mixer:channel:1"}}}}}}], "complete": true}}"#,
            video("Screen", "1"),
            video("Screen 2", "2"),
            video("Screen 3", "3"),
        );
        let (dir, mut take) = load(&serde_json::from_str(&text).unwrap(), &[]);
        let media = FakeMedia::default();
        media.set_others(FakeFile::video(1920, 1080));
        let first = dir.path().join("Screen/stream.mkv");
        media.add(first, FakeFile::video(3440, 1440));
        assert!(take.measure(&media, &Halt::default()).is_empty());
        let tiles = ["Screen/stream*", "Screen 2/stream*", "Screen 3/stream*"];
        let (all, sounds) = listed(&take);
        assert_eq!(
            (all, sounds),
            (
                tiles.map(String::from).into(),
                vec!["Microphone/audio*".into()]
            )
        );
        assert_eq!(take.length, Duration::from_millis(9546));
    }
}
