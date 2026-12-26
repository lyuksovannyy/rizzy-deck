//! The moving preview of a recording in the list: ten small pictures of each of its videos, a tenth of
//! its length apart, made once and kept in the cache folder.
//!
//! A preview is one file, named after the folder of the recording: a line of JSON that says which files it
//! was made from, with their sizes and times, and then one JPEG per video with all its pictures below each
//! other. When one of these files changes, or another one is added, the preview is made again in its place.

use super::media::{Halt, Media};
use super::strip::KeyPictures;
use super::take::{Take, Tile};
use crate::error::RecorderError;
use deck_core::fs::write_atomic;
use deck_core::media::{PixelFormat, VideoFrame};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageFormat};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How many pictures a preview has per video: at 0 %, 10 % and so on up to 90 % of the length.
pub const PREVIEW_PICTURES: usize = 10;
/// How long each is shown.
pub const PREVIEW_STEP: Duration = Duration::from_secs(1);

/// The pictures of one video.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewTile {
    /// The id of the [`Tile`](super::Tile).
    pub id: String,
    /// [`PREVIEW_PICTURES`] of them, BGRA, with the longer side at most 320 pixels.
    pub pictures: Vec<VideoFrame>,
}

/// The pictures of a recording.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Preview {
    /// The videos that are on at first, in the order of the take, without those that cannot be read. They
    /// go into the cells of [`Layout::Grid`](super::Layout::Grid). Empty for a recording of sounds only.
    pub tiles: Vec<PreviewTile>,
}

impl Preview {
    /// Which picture is on after this time.
    pub fn index_at(shown_for: Duration) -> usize {
        let steps = shown_for.as_millis() / PREVIEW_STEP.as_millis();
        (steps % PREVIEW_PICTURES as u128) as usize
    }
}

/// How many previews are kept. The oldest ones go first: most of theirs were deleted.
const KEPT: usize = 1000;
/// The end of their names.
const ENDING: &str = "preview";
/// JPEG joins blocks of 16 by 16 pixels, so every picture begins with a new one. Otherwise it has a stripe
/// with the colors of the one below.
const BLOCK: usize = 16;

/// The first line of a file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Head {
    schema: u32,
    /// Set if a video is missing because it could not be read: the run of the program in which that was. The
    /// next one tries again, as the reason may be gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    partial_in: Option<u64>,
    /// What it was made from.
    files: Vec<Source>,
    tiles: Vec<HeadTile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Source {
    file: PathBuf,
    bytes: u64,
    changed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct HeadTile {
    id: String,
    width: u32,
    height: u32,
    /// The length of its JPEG.
    bytes: usize,
}

const SCHEMA: u32 = 1;

/// Another number for every run of the program.
fn this_run() -> u64 {
    static RUN: OnceLock<u64> = OnceLock::new();
    *RUN.get_or_init(|| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        now.map_or(0, |now| now.as_nanos() as u64) ^ u64::from(std::process::id()).rotate_right(16)
    })
}

fn shown(take: &Take) -> impl Iterator<Item = &Tile> {
    take.tiles.iter().filter(|tile| tile.is_on)
}

/// The files as they are now.
fn sources(take: &Take) -> Vec<Source> {
    let parts = shown(take).flat_map(|tile| &tile.parts);
    let sources = parts.map(|part| {
        let data = part.file.metadata().ok();
        let changed = data.as_ref().and_then(|data| data.modified().ok());
        let changed = changed.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Source {
            file: part.file.clone(),
            bytes: data.map_or(0, |data| data.len()),
            changed_ms: changed.map_or(0, |time| time.as_millis() as u64),
        }
    });
    sources.collect()
}

/// The file of the preview of the recording in this folder. The name only has to be another one for every folder.
fn place(folder: &Path, cache: &Path) -> PathBuf {
    let name = folder.as_os_str().as_encoded_bytes();
    let hash = name.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    cache.join(format!("{hash:016x}.{ENDING}"))
}

/// What was made before and still fits the files. `None` if it has to be made. It reads files, so it
/// blocks, but needs no ffmpeg.
pub fn cached_preview(take: &Take, cache: &Path) -> Option<Preview> {
    let data = std::fs::read(place(&take.folder, cache)).ok()?;
    let end = data.iter().position(|byte| *byte == b'\n')?;
    let head: Head = serde_json::from_slice(&data[..end]).ok()?;
    let is_whole = head.partial_in.is_none_or(|run| run == this_run());
    if head.schema != SCHEMA || !is_whole || head.files != sources(take) {
        return None;
    }
    let mut rest = &data[end + 1..];
    let tiles = head.tiles.into_iter().map(|tile| {
        let (jpeg, after) = rest.split_at_checked(tile.bytes)?;
        rest = after;
        Some(PreviewTile {
            pictures: unpack(jpeg, tile.width, tile.height)?,
            id: tile.id,
        })
    });
    let tiles = tiles.collect::<Option<_>>()?;
    Some(Preview { tiles })
}

/// Forgets the pictures of the recording that was in this folder.
pub fn forget_preview(folder: &Path, cache: &Path) -> Result<(), RecorderError> {
    let place = place(folder, cache);
    match std::fs::remove_file(&place) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(RecorderError::io(place.display().to_string())(error))
        }
        _ => Ok(()),
    }
}

/// Makes the pictures and keeps them in the folder `cache`. It may take seconds; `halt` ends it early,
/// with [`RecorderError::Closed`] and nothing kept.
///
/// One video is read after the other. Whoever makes several previews should not make them all at once.
pub fn preview(
    media: &dyn Media,
    take: &Take,
    cache: &Path,
    halt: &Halt,
) -> Result<Preview, RecorderError> {
    // Before they are read, so that a file that grows meanwhile is another one afterwards.
    let files = sources(take);
    let mut take = take.clone();
    // Asks nothing of a new recording.
    take.measure(media, halt);
    let count = PREVIEW_PICTURES as u32;
    let every = (take.length / count).max(Duration::from_millis(1));
    let mut problem = None;
    let mut tiles = Vec::new();
    for tile in shown(&take) {
        if halt.is_set() {
            return Err(RecorderError::Closed);
        }
        let pictures = match KeyPictures::read(media, tile, every, halt) {
            Ok(strip) => strip.pictures,
            Err(RecorderError::Closed) => return Err(RecorderError::Closed),
            Err(error) => {
                log::warn!("no preview of {}: {error}", tile.label);
                problem.get_or_insert(error);
                continue;
            }
        };
        let pictures: Result<Vec<_>, _> = pictures
            .iter()
            .take(PREVIEW_PICTURES)
            .map(|picture| picture.convert_to(PixelFormat::Bgra8))
            .collect();
        let mut pictures = pictures?;
        // The parts of a video may have several shapes, but the cell in the list has one.
        if let Some(first) = pictures.first().cloned() {
            pictures.retain(|picture| {
                (picture.width(), picture.height()) == (first.width(), first.height())
            });
        }
        if let Some(last) = pictures.last().cloned() {
            pictures.resize(PREVIEW_PICTURES, last);
        }
        tiles.push(PreviewTile {
            id: tile.id.clone(),
            pictures,
        });
    }
    if halt.is_set() {
        return Err(RecorderError::Closed);
    }
    let is_partial = problem.is_some();
    if let Some(error) = problem.filter(|_| tiles.is_empty()) {
        return Err(error);
    }
    let preview = Preview { tiles };
    let kept = keep(&preview, files, is_partial, &place(&take.folder, cache));
    if let Err(error) = kept {
        // It is there, and is made again the next time.
        log::warn!("a preview is not kept: {error}");
    }
    tidy(cache);
    Ok(preview)
}

fn keep(
    preview: &Preview,
    files: Vec<Source>,
    is_partial: bool,
    place: &Path,
) -> Result<(), RecorderError> {
    let mut head = Head {
        schema: SCHEMA,
        partial_in: is_partial.then(this_run),
        files,
        tiles: Vec::new(),
    };
    let mut jpegs = Vec::new();
    for tile in &preview.tiles {
        let (Some(jpeg), Some(first)) = (pack(&tile.pictures), tile.pictures.first()) else {
            continue;
        };
        head.tiles.push(HeadTile {
            id: tile.id.clone(),
            width: first.width(),
            height: first.height(),
            bytes: jpeg.len(),
        });
        jpegs.extend(jpeg);
    }
    let head = serde_json::to_vec(&head).map_err(std::io::Error::other);
    let mut data = head.map_err(RecorderError::io("a preview"))?;
    data.push(b'\n');
    data.extend(jpegs);
    Ok(write_atomic(place, data)?)
}

/// All pictures below each other in one JPEG.
fn pack(pictures: &[VideoFrame]) -> Option<Vec<u8>> {
    let first = pictures.first()?;
    let (width, height) = (first.width() as usize, first.height() as usize);
    let rows = height.next_multiple_of(BLOCK);
    let mut pixels = Vec::with_capacity(width * rows * pictures.len() * 3);
    for picture in pictures {
        // The room below repeats the last row.
        let all: Vec<&[u8]> = picture.rows(0).collect();
        let last = *all.last()?;
        for row in all.into_iter().chain(std::iter::repeat(last)).take(rows) {
            pixels.extend((row.as_chunks::<4>().0.iter()).flat_map(|[b, g, r, _]| [*r, *g, *b]));
        }
    }
    let mut jpeg = Vec::new();
    let height = u32::try_from(rows * pictures.len()).ok()?;
    JpegEncoder::new_with_quality(&mut jpeg, 80)
        .encode(&pixels, first.width(), height, ExtendedColorType::Rgb8)
        .inspect_err(|error| log::warn!("a preview is not kept: {error}"))
        .ok()?;
    Some(jpeg)
}

fn unpack(jpeg: &[u8], width: u32, height: u32) -> Option<Vec<VideoFrame>> {
    let picture = image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg).ok()?;
    let picture = picture.into_rgb8();
    let (across, rows) = (width as usize, (height as usize).next_multiple_of(BLOCK));
    let is_right = width > 0
        && height > 0
        && picture.width() == width
        && picture.height() as usize == rows * PREVIEW_PICTURES;
    if !is_right {
        return None;
    }
    let pictures = picture.as_raw().chunks_exact(across * rows * 3);
    let pictures = pictures.map(|pixels| {
        let pixels = pixels[..across * height as usize * 3].as_chunks::<3>().0;
        let data: Vec<u8> = pixels
            .iter()
            .flat_map(|[r, g, b]| [*b, *g, *r, 255])
            .collect();
        VideoFrame::packed(width, height, PixelFormat::Bgra8, data, Duration::ZERO).ok()
    });
    pictures.collect()
}

/// Removes the oldest files if there are too many.
fn tidy(cache: &Path) {
    let Ok(files) = std::fs::read_dir(cache) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = files
        .filter_map(|file| {
            let file = file.ok()?;
            let path = file.path();
            let is_ours = path.extension().is_some_and(|ending| ending == ENDING);
            is_ours.then_some((file.metadata().ok()?.modified().ok()?, path))
        })
        .collect();
    files.sort();
    let extra = files.len().saturating_sub(KEPT);
    for (_, path) in files.into_iter().take(extra) {
        if let Err(error) = std::fs::remove_file(&path) {
            log::debug!("{} stays: {error}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::takes::fake::{Asked, FakeFile, FakeMedia, LENGTH, picture_number, take};

    #[test]
    fn it_goes_on_every_second_and_starts_over() {
        let at = |ms| Preview::index_at(Duration::from_millis(ms));
        assert_eq!(
            [at(0), at(999), at(1000), at(9999), at(10_000)],
            [0, 0, 1, 9, 0]
        );
    }

    /// A take whose files are there, so that they have a size and a time.
    fn real(folder: &Path, videos: &[(u32, u32)]) -> Take {
        let mut take = take(videos, 1);
        take.folder = folder.to_owned();
        for (n, tile) in take.tiles.iter_mut().enumerate() {
            tile.parts[0].file = folder.join(format!("{n}.mkv"));
            std::fs::write(&tile.parts[0].file, [n as u8]).unwrap();
        }
        take
    }

    fn numbers(tile: &PreviewTile) -> Vec<Option<u16>> {
        tile.pictures.iter().map(picture_number).collect()
    }

    fn made(media: &FakeMedia) -> usize {
        let asked = media.asked();
        let made = asked
            .iter()
            .filter(|ask| matches!(ask, Asked::KeyPictures(_)));
        made.count()
    }

    #[test]
    fn it_is_made_once_and_again_when_a_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, cache) = (dir.path().join("take"), dir.path().join("cache"));
        std::fs::create_dir_all(&folder).unwrap();
        let mut take = real(&folder, &[(1920, 1080), (1000, 1000), (640, 480)]);
        take.tiles[1].is_on = false;
        let media = FakeMedia::of(&take);
        assert_eq!(cached_preview(&take, &cache), None);
        let halt = Halt::default();
        let new = preview(&media, &take, &cache, &halt).unwrap();
        let ids: Vec<_> = new.tiles.iter().map(|tile| tile.id.as_str()).collect();
        assert_eq!(ids, ["Screen", "Screen 3"]);
        // Every tenth of ten seconds, at 60 pictures a second.
        let wanted: Vec<_> = (0..10).map(|n| Some(n * 60)).collect();
        assert_eq!(numbers(&new.tiles[0]), wanted);
        assert_eq!((new.tiles[0].pictures[0].width(), made(&media)), (320, 2));

        let kept = cached_preview(&take, &cache).unwrap();
        assert_eq!(kept.tiles.len(), 2);
        for (kept, new) in kept.tiles.iter().zip(&new.tiles) {
            assert_eq!((&kept.id, numbers(kept)), (&new.id, wanted.clone()));
            assert_eq!(kept.pictures[0].height(), new.pictures[0].height());
        }

        std::fs::write(&take.tiles[0].parts[0].file, "longer").unwrap();
        assert_eq!(cached_preview(&take, &cache), None);
        preview(&media, &take, &cache, &halt).unwrap();
        assert!(cached_preview(&take, &cache).is_some());
        // It took the place of the old one.
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1);
        std::fs::write(place(&take.folder, &cache), "{}\nnonsense").unwrap();
        assert_eq!(cached_preview(&take, &cache), None);

        forget_preview(&folder, &cache).unwrap();
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
        // There is nothing left to forget.
        forget_preview(&folder, &cache).unwrap();
    }

    #[test]
    fn what_cannot_be_read_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let take = real(dir.path(), &[(320, 180), (320, 180)]);
        let media = FakeMedia::of(&take);
        let break_it = |n: usize| {
            let file = &take.tiles[n].parts[0].file;
            media.change(file, |file| file.broken = Some("Oh no".into()));
        };
        break_it(0);
        let halt = Halt::default();
        let cache = dir.path().join("cache");
        let found = preview(&media, &take, &cache, &halt).unwrap();
        assert_eq!(found.tiles.len(), 1);
        // It is not made again and again, but the next run of the program tries.
        assert_eq!(cached_preview(&take, &cache).unwrap().tiles.len(), 1);
        let place = place(&take.folder, &cache);
        let data = std::fs::read(&place).unwrap();
        let end = data.iter().position(|byte| *byte == b'\n').unwrap();
        let mut head: Head = serde_json::from_slice(&data[..end]).unwrap();
        head.partial_in = head.partial_in.map(|run| run ^ 1);
        let mut old = serde_json::to_vec(&head).unwrap();
        old.extend(&data[end..]);
        std::fs::write(&place, old).unwrap();
        assert_eq!(cached_preview(&take, &cache), None);
        break_it(1);
        assert!(preview(&media, &take, &cache, &halt).is_err());

        // Only sounds: nothing to show, and that is no error.
        let sounds = super::super::fake::take(&[], 2);
        let found = preview(&media, &sounds, &cache, &halt).unwrap();
        assert!(found.tiles.is_empty());
    }

    #[test]
    fn a_short_video_keeps_its_last_picture() {
        let dir = tempfile::tempdir().unwrap();
        let take = real(dir.path(), &[(320, 180)]);
        let media = FakeMedia::of(&take);
        media.change(&take.tiles[0].parts[0].file, |file| file.end = LENGTH / 4);
        let halt = Halt::default();
        let found = preview(&media, &take, dir.path(), &halt).unwrap();
        let found = numbers(&found.tiles[0]);
        assert_eq!(found[..4], [Some(0), Some(60), Some(120), Some(120)]);
        assert_eq!(found.len(), 10);
    }

    #[test]
    fn it_can_be_stopped_while_a_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let take = real(dir.path(), &[(320, 180)]);
        let media = FakeMedia::of(&take);
        let slow = FakeFile {
            delay: Duration::from_secs(600),
            ..FakeFile::video(320, 180)
        };
        let slow_to_look_into = FakeFile {
            look: Duration::from_secs(600),
            ..FakeFile::video(320, 180)
        };
        let cache = dir.path().join("cache");
        for (file, is_complete) in [(slow, true), (slow_to_look_into, false)] {
            media.add(&take.tiles[0].parts[0].file, file);
            // One that was cut off is measured first.
            let take = Take {
                is_complete,
                ..take.clone()
            };
            let halt = Halt::default();
            std::thread::scope(|scope| {
                let made = scope.spawn(|| preview(&media, &take, &cache, &halt));
                while media.open_streams() == 0 {
                    std::thread::yield_now();
                }
                halt.set();
                assert!(matches!(made.join().unwrap(), Err(RecorderError::Closed)));
            });
            assert_eq!(media.open_streams(), 0);
        }
        assert!(!cache.exists());
    }
}
