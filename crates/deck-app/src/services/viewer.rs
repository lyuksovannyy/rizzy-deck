//! What the viewer shows: getting it ready to be drawn, on a thread of its own.
//!
//! Nothing runs here, so there is no handle in [`Services`](super::Services). A viewer asks for the picture it
//! shows, and for its neighbors before anybody wants to see them; see [`crate::viewer`].

use deck_clipboard::EntryId;
use deck_core::flume::{self, Receiver};
use deck_media::animation::Animation;
use deck_media::levels::Area;
use deck_media::picture::{self, MOST_DECODED, Opened, PictureError};
use deck_media::{Levels, Source, Turn};
use gpui_kit::{RenderImage, SvgRenderer, SvgSize};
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
    /// The right to come to the front that another process was given; see [`crate::system::activation`].
    pub activation: Option<String>,
}

impl ViewJob {
    /// These files.
    pub fn of_files(files: impl IntoIterator<Item = std::path::PathBuf>) -> Self {
        let items = files.into_iter().map(|file| Source::File(file).into());
        Self {
            items: items.collect(),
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
}

impl Ready {
    /// How much memory it takes until it is played.
    pub fn bytes(&self) -> usize {
        match self {
            Self::Still(shown) => shown.bytes(),
            Self::Animation(_) => 0,
        }
    }
}

/// The least that a drawing is drawn with on its longer side, in pixels, so that it stays sharp when it is enlarged.
const DRAWING: f32 = 4096.0;

/// Reads something and gets it ready to be drawn. Blocks.
pub fn prepare(source: &Source, turn: Turn, drawer: &SvgRenderer) -> Result<Ready, PictureError> {
    Ok(match picture::open(source, turn)? {
        Opened::Still(levels) => Ready::Still(Arc::new(to_shown(levels))),
        Opened::Animation(animation) => Ready::Animation(animation),
        Opened::Drawing(drawing) => {
            let levels = draw(&drawing, drawer)?;
            let levels = match turn {
                Turn::NONE => levels,
                turn => levels.turned(turn, |pixels| pixels),
            };
            Ready::Still(Arc::new(to_shown(levels)))
        }
    })
}

/// Whether the pixels of something would fit into so many bytes, as far as the start of its file says.
pub fn fits(source: &Source, room: usize) -> bool {
    let size = picture::measure(source).unwrap_or((DRAWING as u32, DRAWING as u32));
    // All the smaller copies are a third of it.
    u64::from(size.0) * u64::from(size.1) * 16 / 3 <= room as u64
}

/// The most that the picture on the screen and its neighbors take together, in bytes.
pub const MOST_HELD: usize = MOST_DECODED as usize;

fn draw(drawing: &[u8], drawer: &SvgRenderer) -> Result<Levels, PictureError> {
    let damaged = |error: &dyn std::fmt::Display| PictureError::Damaged(error.to_string());
    let shapes = drawer.parse_svg(drawing).map_err(|error| damaged(&error))?;
    let at = |scale: f32| {
        // GPUI draws twice as many pixels as it is asked for.
        let scale = SvgSize::ScaleFactor(scale / gpui_kit::SMOOTH_SVG_SCALE_FACTOR);
        let drawn = drawer.render_parsed(&shapes, scale);
        drawn.map_err(|error| damaged(&error))
    };
    // Nothing else tells the size it asks for.
    let small = at(1.0)?;
    let size = small.size(0).map(|side| side.0 as u32);
    let scale = DRAWING / size.width.max(size.height).max(1) as f32;
    let drawn = if scale > 1.0 { at(scale)? } else { small };
    let of = drawn.size(0).map(|side| side.0 as u32);
    let pixels = drawn.as_bytes(0).unwrap_or_default().to_vec();
    let mut levels = Levels::cut_bgra((of.width, of.height), pixels);
    levels.size = (size.width.max(1), size.height.max(1));
    Ok(levels)
}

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
