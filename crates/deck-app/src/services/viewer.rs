//! What the viewer shows: getting it ready to be drawn, on a thread of its own.
//!
//! Nothing runs here, so there is no handle in [`Services`](super::Services). A viewer asks for the picture it
//! shows, and for its neighbors before anybody wants to see them; see [`crate::viewer`].

use super::playback::{Playback, PlaybackError, StillFailed};
use deck_clipboard::EntryId;
use deck_core::flume::{self, Receiver};
use deck_core::media::PixelFormat;
use deck_media::animation::Animation;
use deck_media::kind::{FileType, Kind, Reader, by_name};
use deck_media::levels::Area;
use deck_media::picture::{self, MOST_DECODED, Opened, PictureError};
use deck_media::{Levels, Source, Turn};
use deck_recorder::RecorderError;
use deck_recorder::takes::{
    DrawAsk, Edit, EditedVideo, FILE, Halt, Media, PictureAsk, PictureInfo, StillError,
    VideoDrawer, still_size,
};
use gpui_kit::RenderImage;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Something to look at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Where it is.
    pub source: Source,
    /// The entry of the clipboard history it is from.
    pub entry: Option<EntryId>,
}

impl From<Source> for Item {
    fn from(source: Source) -> Self {
        Self {
            source,
            entry: None,
        }
    }
}

/// What to open a viewer with. Several things are one window with a list, and none is an empty window.
#[derive(Debug, Clone, Default)]
pub struct ViewJob {
    /// What to look at.
    pub items: Vec<Item>,
    /// Whether the first of them is to be edited at once.
    pub edits: bool,
    /// The right to come to the front that another process was given; see [`crate::system::activation`].
    pub activation: Option<String>,
}

impl ViewJob {
    /// These files, each of them once: a list is gone through by what is in it.
    pub fn of_files(files: impl IntoIterator<Item = std::path::PathBuf>) -> Self {
        let mut known = HashSet::new();
        let files = files.into_iter().filter(|file| known.insert(file.clone()));
        Self {
            items: files.map(|file| Source::File(file).into()).collect(),
            edits: false,
            activation: None,
        }
    }
}

/// A picture that can be drawn.
pub type Shown = Levels<Arc<RenderImage>>;

/// What there is to show.
#[derive(Clone)]
pub enum Ready {
    /// Something that stands still.
    Still(Arc<Shown>),
    /// Something that moves, which is read while it plays.
    Animation(Animation),
    /// A video or a sound of this kind, which the player reads.
    Clip(Kind),
}

/// Why something cannot be shown.
#[derive(Debug, thiserror::Error)]
pub enum ViewError {
    /// It is a picture, or nothing that is known.
    #[error(transparent)]
    Picture(#[from] PictureError),
    /// It is a picture of this type, for which ffmpeg is needed.
    #[error("a picture that needs ffmpeg cannot be read")]
    Still(&'static FileType, StillFailed),
    /// It is a video or a sound of this kind.
    #[error("a video or a sound cannot be played")]
    Clip(Kind, Arc<PlaybackError>),
    /// The same, which was found out later.
    #[error("a video cannot be played")]
    NoPictures(String),
}

impl ViewError {
    /// What the recorder says, whose ffmpeg it is.
    pub fn of_ffmpeg(&self) -> Option<&RecorderError> {
        match self {
            Self::Still(_, StillFailed::Still(StillError::Recorder(error))) => Some(error),
            Self::Clip(_, error) => match &**error {
                PlaybackError::Recorder(error) => Some(error),
                _ => None,
            },
            _ => None,
        }
    }
}

impl Ready {
    /// How much memory it takes until it is played.
    pub fn bytes(&self) -> usize {
        match self {
            Self::Still(shown) => shown.bytes(),
            Self::Animation(animation) => animation.bytes(),
            Self::Clip(_) => 0,
        }
    }
}

/// The size that something may have whose file does not say it: that of a drawing.
const UNKNOWN: (u32, u32) = (4096, 4096);

/// Reads something and gets it ready to be drawn. Blocks. `halt` ends it, as far as another program does it.
pub fn prepare(
    source: &Source,
    turn: Turn,
    playback: &Playback,
    halt: &Halt,
) -> Result<Ready, ViewError> {
    let opened = match (picture::open(source, turn), source.file()) {
        (Err(PictureError::NotHere(found)), Some(file)) => {
            if matches!(found.kind, Kind::Video | Kind::Sound) {
                return Ok(Ready::Clip(found.kind));
            }
            let still = playback.still(file, MOST_DECODED, halt);
            let still = still.map_err(|error| match error {
                StillFailed::Still(StillError::TooLarge { width, height }) => {
                    PictureError::TooLarge { width, height }.into()
                }
                error => ViewError::Still(found, error),
            })?;
            // It has as many pixels as it says.
            let pixels = image::RgbaImage::from_raw(still.width, still.height, still.pixels);
            Opened::Still(Levels::cut(pixels.unwrap_or_default()).turned(turn, |it| it))
        }
        (opened, _) => opened?,
    };
    Ok(match opened {
        Opened::Still(levels) => Ready::Still(Arc::new(to_shown(levels))),
        Opened::Animation(animation) => Ready::Animation(animation),
    })
}

/// Whether something would fit into so many bytes, as far as the start of its file says: its pixels and the file, which
/// is there as well while it is read, and for as long as an animation is.
pub fn fits(source: &Source, room: usize) -> bool {
    let size = size_of_picture(source).unwrap_or(UNKNOWN);
    // All the smaller copies are a third of it.
    let pixels = u64::from(size.0) * u64::from(size.1) * 16 / 3;
    // Videos and sounds are not read here.
    let is_read = source
        .file()
        .and_then(by_name)
        .is_none_or(|it| matches!(it.reader, Reader::Here(_)));
    let file = source
        .file()
        .filter(|_| is_read)
        .and_then(|file| file.metadata().ok());
    pixels + file.map_or(0, |file| file.len()) <= room as u64
}

/// The size of a picture, from the start of its file alone, if it says it there.
fn size_of_picture(source: &Source) -> Option<(u32, u32)> {
    picture::measure(source).or_else(|| still_size(source.file()?))
}

/// The size of a window for sounds, of which there is not much to see.
const FOR_SOUND: (u32, u32) = (520, 300);

/// The size at which something is shown, as far as that is known soon. `halt` ends it. Blocks.
pub fn measure(source: &Source, playback: &Playback, halt: &Halt) -> Option<(u32, u32)> {
    // The start of the file decides later. Here it would only be the wrong size.
    let named = source.file().and_then(by_name);
    match (named, source.file()) {
        (Some(it), Some(file)) if it.kind == Kind::Video => {
            let loaded = playback.load_file(file, halt).ok()?;
            loaded.take.tiles.first()?.size()
        }
        (Some(it), Some(_)) if it.kind == Kind::Sound => Some(FOR_SOUND),
        _ => size_of_picture(source),
    }
}

/// Whether the scanner knows the format of a file.
pub fn can_be_scanned(file: &std::path::Path) -> bool {
    by_name(file).is_none_or(|it| matches!(it.reader, Reader::Here(_)))
}

/// The most that the picture on the screen and its neighbors take together, in bytes.
pub const MOST_HELD: usize = MOST_DECODED as usize;

/// Makes pictures of GPUI of the pieces. Their bytes are in its order already.
pub fn to_shown(levels: Levels) -> Shown {
    levels.map(|area: Area, pixels| {
        // The pieces have as many pixels as their areas, so this never makes an empty one.
        let picture = image::RgbaImage::from_raw(area.width, area.height, pixels);
        let frame = image::Frame::new(picture.unwrap_or_default());
        Arc::new(RenderImage::new(vec![frame]))
    })
}

fn bytes(piece: &Arc<RenderImage>) -> &[u8] {
    piece.as_bytes(0).unwrap_or_default()
}

/// A turned copy.
pub fn turned(shown: &Shown, turn: Turn) -> Shown {
    to_shown(shown.turned(turn, bytes))
}

/// The picture as a PNG file, without anything that the original says about itself.
pub fn png_of(shown: &Shown) -> image::ImageResult<Vec<u8>> {
    let mut png = std::io::Cursor::new(Vec::new());
    (shown.whole(bytes)).write_to(&mut png, image::ImageFormat::Png)?;
    Ok(png.into_inner())
}

/// A picture of a video in full size.
pub struct PictureOfVideo {
    /// What reads it.
    pub media: Arc<dyn Media>,
    /// Which one.
    pub ask: PictureAsk,
    /// How it is turned for the eye.
    pub turn: Turn,
    /// What is changed about the video, what its picture is like, and how long it is.
    pub edit: Option<(Edit, PictureInfo, Duration)>,
}

/// This picture as a PNG file, as it is seen. Blocks.
pub fn png_of_video(
    whole: &PictureOfVideo,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let PictureOfVideo {
        media,
        ask,
        turn,
        edit,
    } = whole;
    let picture = media.pictures(ask)?.next()?;
    let mut picture = picture.ok_or("there is no picture")?;
    if let Some((edit, info, length)) = edit {
        let video = EditedVideo {
            id: FILE,
            picture: *info,
        };
        let how = DrawAsk {
            edit,
            video,
            size: video.canvas(edit),
            length: *length,
            at: ask.at,
        };
        // A new one always draws.
        picture = VideoDrawer::new().draw(&how, &picture).unwrap_or(picture);
    }
    let picture = picture.convert_to(PixelFormat::Bgra8)?;
    let size = (picture.width(), picture.height());
    let pixels = picture.rows(0).flatten().copied().collect();
    let shown = to_shown(Levels::cut_bgra(size, pixels).turned(*turn, |it| it));
    Ok(png_of(&shown)?)
}

/// One picture of an animation, ready to be drawn.
#[derive(Clone)]
pub struct Step {
    /// Its place, counted from 0.
    pub index: usize,
    /// What it shows.
    pub shown: Arc<Shown>,
    /// For how long.
    pub time: Duration,
    /// Whether none comes after it.
    pub is_last: bool,
}

/// How many pictures of an animation are read before they are needed.
const AHEAD: usize = 2;

/// Reads an animation on a thread that ends with the receiver, or when all of it was read and is small enough to
/// [keep](deck_media::animation::MOST_KEPT).
pub fn read_animation(
    animation: Animation,
    turn: Turn,
    from: usize,
) -> std::io::Result<Receiver<Result<Step, PictureError>>> {
    let (send, steps) = flume::bounded(AHEAD);
    let read = move || {
        let done = animation.play(turn, from, |frame| {
            let step = Step {
                index: frame.index,
                shown: Arc::new(to_shown(frame.picture)),
                time: frame.time,
                is_last: frame.is_last,
            };
            send.send(Ok(step)).is_ok()
        });
        if let Err(error) = done {
            // Fails when nobody looks at it any more.
            let _ = send.send(Err(error));
        }
    };
    std::thread::Builder::new()
        .name("animation".into())
        .spawn(read)?;
    Ok(steps)
}

/// What changes when a file is written to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp(u64, Option<SystemTime>);

/// `None` for what is in memory, and for a file that is gone.
pub fn stamp(source: &Source) -> Option<Stamp> {
    let about = source.file()?.metadata().ok()?;
    Some(Stamp(about.len(), about.modified().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use image::codecs::gif::GifEncoder;
    use image::{Frame, RgbaImage};

    /// An animation of two tiny pictures in a file that is far longer than they need.
    fn long_animation() -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = GifEncoder::new(&mut data);
        for _ in 0..2 {
            encoder
                .encode_frame(Frame::new(RgbaImage::new(4, 4)))
                .unwrap();
        }
        drop(encoder);
        data.resize(1 << 20, 0);
        data
    }

    #[test]
    fn the_file_of_an_animation_counts() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.gif");
        std::fs::write(&file, long_animation()).unwrap();
        let source = Source::File(file);
        assert!(!fits(&source, 1 << 20));
        assert!(fits(&source, (1 << 20) + 1000));
        let Ok(Opened::Animation(animation)) = picture::open(&source, Turn::NONE) else {
            panic!("an animation");
        };
        assert_eq!(Ready::Animation(animation).bytes(), 1 << 20);
    }
}
