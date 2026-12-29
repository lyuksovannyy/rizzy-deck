//! One video with the changes to it, drawn by the [compositor](crate::Compositor) of the recorder.
//!
//! The player and the writer draw with the same [`VideoDrawer`], so what is seen is what is saved, on every
//! system and with every font. Nothing here is left to ffmpeg, which may be built without `drawtext`, looks for
//! fonts in its own way and breaks no lines.
//!
//! A text is drawn as large as it is on the video itself. A smaller picture is made from that one, and so its lines
//! break the same at any size.
//!
//! From the bottom to the top there are the picture with its [look](super::look), cropped and turned, then what is
//! [drawn](crate::drawing) on it, the texts, and the black of a fade over all of it.

use super::edit::MarkLayer;
use super::edit::{Edit, EditedVideo, KeptPart, Look, TextLayer, TrackEdit};
use super::look::Looks;
use crate::builtin::{draw_text, solid, text_margin};
use crate::compositor::{BufferPool, Compositor, Purpose, bgra_to_nv12};
use crate::drawing::Affine;
use crate::pacing::FrameRate;
use crate::scene::{
    CanvasSize, FitMode, Flip, ItemId, ItemSize, Position, Rotation, Scene, SceneId, SceneItem,
    SourceSpec,
};
use bytes::Bytes;
use deck_core::color::Rgb;
use deck_core::media::{PixelFormat, SourceId, VideoFrame};
use image::RgbaImage;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::time::Duration;

/// Which picture to draw, and with what.
#[derive(Debug, Clone, Copy)]
pub struct DrawAsk<'a> {
    /// The changes.
    pub edit: &'a Edit,
    /// The video the picture is of.
    pub video: EditedVideo<'a>,
    /// The size to draw it in. If that has another shape than the video after cropping, there are black borders.
    pub size: CanvasSize,
    /// The length of what is edited.
    pub length: Duration,
    /// The time of the picture, on the clock of the edit.
    pub at: Duration,
}

/// How large the box of a text is that is on a picture, for whoever lets the user move it. Its middle is at
/// [`TextLayer::x`] and [`TextLayer::y`].
#[derive(Debug, Clone, PartialEq)]
pub struct TextBox {
    /// [`TextLayer::id`].
    pub id: String,
    /// In pixels of [`EditedVideo::canvas`].
    pub width: f32,
    /// Likewise.
    pub height: f32,
}

/// Draws the pictures of one video. Keep one per video, as it remembers what does not change.
#[derive(Default)]
pub struct VideoDrawer {
    compositor: Compositor,
    looks: Looks,
    texts: Texts,
    marks: Marks,
    last: Option<(VideoFrame, Drawn)>,
    /// The same for [`Self::draw_nv12`], with what came out.
    last_nv12: Option<(VideoFrame, Drawn, Bytes)>,
    pool: BufferPool,
    boxes: Vec<TextBox>,
}

impl fmt::Debug for VideoDrawer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoDrawer")
            .field("boxes", &self.boxes)
            .finish_non_exhaustive()
    }
}

/// The ids of the items that are marks begin with this.
const MARK: &str = "mark ";

/// What a picture was drawn from, apart from its pixels.
#[derive(PartialEq)]
struct Drawn {
    size: CanvasSize,
    /// Without the black of the fade.
    scene: Scene,
    look: Look,
    /// How much of all of it is there.
    fade: f32,
}

/// The place of a picture in the memory says which one it is, as long as somebody has it.
fn is_same(a: &VideoFrame, b: &VideoFrame) -> bool {
    a.data().as_ptr() == b.data().as_ptr()
}

/// The pictures of texts and colors, which are the same for many pictures of the video.
#[derive(Default)]
struct Texts {
    made: HashMap<SourceSpec, (Option<VideoFrame>, u64)>,
    round: u64,
}

impl Texts {
    /// What was not used for so many pictures is forgotten.
    const KEPT: u64 = 120;

    fn begin(&mut self) {
        self.round += 1;
        let oldest = self.round.saturating_sub(Self::KEPT);
        self.made.retain(|_, (_, used)| *used >= oldest);
    }

    fn get(&mut self, source: &SourceSpec) -> Option<VideoFrame> {
        if let Some((picture, used)) = self.made.get_mut(source) {
            *used = self.round;
            return picture.clone();
        }
        let made = match source {
            SourceSpec::Text(text) => draw_text(text),
            SourceSpec::Color { color } => solid(*color),
            _ => return None,
        };
        let picture = made
            .inspect_err(|error| log::warn!("a text is not drawn: {error}"))
            .ok();
        let kept = (picture.clone(), self.round);
        self.made.insert(source.clone(), kept);
        picture
    }
}

/// The pictures of what is drawn on the video, which change only while the user draws.
#[derive(Default)]
struct Marks {
    made: HashMap<String, MadeMark>,
    /// Counts the pictures, so that a new one of the same mark is another source.
    count: u64,
}

struct MadeMark {
    /// What it was made from.
    layer: MarkLayer,
    places: Affine,
    canvas: CanvasSize,
    number: u64,
    /// The picture, only as large as the mark is, and where it goes. `None` if nothing of it is on the video.
    picture: Option<(VideoFrame, (u32, u32))>,
    /// The parts of the canvas that something of it is on: column, row, width and height.
    areas: Vec<[u32; 4]>,
}

/// The side of the squares in which it is looked for where something of a mark is.
const PATCH: u32 = 32;

impl Marks {
    /// Whatever calls itself like this in a scene is one of these pictures.
    const NAME: &str = "mark";

    fn get(&mut self, layer: &MarkLayer, places: Affine, canvas: CanvasSize) -> &MadeMark {
        let is_same = |made: &MadeMark| {
            made.layer.mark == layer.mark && made.places == places && made.canvas == canvas
        };
        if !self.made.get(&layer.id).is_some_and(is_same) {
            self.count += 1;
            let drawn = layer
                .mark
                .drawn_alone(&places, (canvas.width, canvas.height));
            let made = MadeMark {
                layer: layer.clone(),
                places,
                canvas,
                number: self.count,
                areas: drawn
                    .as_ref()
                    .map_or_else(Vec::new, |(picture, at)| patches(picture, *at)),
                picture: drawn.and_then(|(picture, at)| Some((premultiplied(picture)?, at))),
            };
            self.made.insert(layer.id.clone(), made);
        }
        &self.made[&layer.id]
    }

    /// The picture that a scene means.
    fn picture(&self, source: &SourceSpec) -> Option<VideoFrame> {
        let SourceSpec::Window { id, title } = source else {
            return None;
        };
        if id.as_str() != Self::NAME {
            return None;
        }
        let number: u64 = title.parse().ok()?;
        let made = self.made.values().find(|made| made.number == number)?;
        made.picture.as_ref().map(|(picture, _)| picture.clone())
    }

    /// Forgets those that are gone.
    fn keep(&mut self, edit: &Edit, video: &str) {
        self.made
            .retain(|id, _| edit.marks_of(video).any(|mark| mark.id == *id));
    }
}

/// The parts of a picture that has its corner here in which something can be seen.
fn patches(picture: &RgbaImage, (left, top): (u32, u32)) -> Vec<[u32; 4]> {
    let (width, height) = picture.dimensions();
    let mut found: Vec<[u32; 4]> = Vec::new();
    for y in (0..height).step_by(PATCH as usize) {
        let high = PATCH.min(height - y);
        for x in (0..width).step_by(PATCH as usize) {
            let wide = PATCH.min(width - x);
            let mut rows = y..y + high;
            let is_seen = rows.any(|row| (x..x + wide).any(|x| picture.get_pixel(x, row).0[3] > 0));
            if !is_seen {
                continue;
            }
            // Those beside each other are one.
            match found.last_mut() {
                Some([from, row, length, _]) if *row == top + y && *from + *length == left + x => {
                    *length += wide;
                }
                _ => found.push([left + x, top + y, wide, high]),
            }
        }
    }
    found
}

/// As the compositor takes pictures.
fn premultiplied(mut picture: RgbaImage) -> Option<VideoFrame> {
    for pixel in picture.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let less = |value: u8| ((u32::from(value) * u32::from(a) + 127) / 255) as u8;
        pixel.0 = [less(b), less(g), less(r), a];
    }
    let (width, height) = picture.dimensions();
    let bytes = picture.into_raw();
    VideoFrame::packed(width, height, PixelFormat::Bgra8, bytes, Duration::ZERO)
        .inspect_err(|error| log::warn!("a mark is not drawn: {error}"))
        .ok()
}

/// What a scene calls the picture of the video. Only a key; it is never opened or saved.
fn video_source() -> SourceSpec {
    SourceSpec::Window {
        id: SourceId::new("edited video"),
        title: String::new(),
    }
}

impl VideoDrawer {
    /// One that draws nothing yet. Its threads give way to a recording.
    pub fn new() -> Self {
        Self {
            compositor: Compositor::for_watching(),
            ..Self::default()
        }
    }

    /// The boxes of the texts on the picture that was drawn last, from the bottom to the top.
    pub fn boxes(&self) -> &[TextBox] {
        &self.boxes
    }

    /// The picture with everything on it, as BGRA; `None` if that is what was drawn last. `picture` is all of the
    /// video, before cropping, in any size.
    pub fn draw(&mut self, ask: &DrawAsk<'_>, picture: &VideoFrame) -> Option<VideoFrame> {
        let drawn = self.drawn(ask);
        let known = self.last.as_ref();
        if known.is_some_and(|(last, old)| is_same(last, picture) && *old == drawn) {
            return None;
        }
        let looked = self.looks.apply(&drawn.look, picture);
        let result = self.render(&drawn, &looked, ask.at);
        self.last = Some((picture.clone(), drawn));
        Some(result)
    }

    /// The same for an encoder: a picture in NV12 becomes one of [`DrawAsk::size`] with everything on it, also if it
    /// is the same as before. Where nothing is drawn it keeps every pixel, if `picture` has the size of the video
    /// itself ([`EditedVideo::whole`]), or that of the result where nothing is cropped.
    pub(super) fn draw_nv12(&mut self, ask: &DrawAsk<'_>, picture: &VideoFrame) -> Bytes {
        let drawn = self.drawn(ask);
        if let Some((last, old, made)) = &self.last_nv12
            && is_same(last, picture)
            && *old == drawn
        {
            return made.clone();
        }
        let looked = self.looks.apply(&drawn.look, picture);
        let size = drawn.size;
        let track = ask.edit.track(ask.video.id);
        let own = match track.is_on_its_side() {
            true => CanvasSize::new(size.height, size.width),
            false => size,
        };
        let below = cropped(&looked, ask.video, ask.edit, own, &self.pool);
        let below = below.map(|below| turned(below, own, &track, &self.pool));
        let areas = drawn.areas(&self.marks);
        let made = match below.filter(|_| drawn.fade >= 1.0) {
            Some(below) if areas.is_empty() => below,
            Some(below) => {
                let mut out = self.pool.take();
                out.clear();
                out.extend_from_slice(&below);
                // Twice through the colors of the screen would blur those of the whole picture a little.
                let result = self.render(&drawn, &looked, ask.at);
                patch(&mut out, &result, size, areas, &self.pool);
                self.pool.share(out)
            }
            // While it fades nobody sees that. On the planes, colors that no screen has would fade in another way than
            // in the player.
            None => {
                let result = self.render(&drawn, &looked, ask.at);
                let mut out = self.pool.take();
                bgra_to_nv12(Purpose::Watching, &result, &mut out);
                self.pool.share(out)
            }
        };
        self.last_nv12 = Some((picture.clone(), drawn, made.clone()));
        made
    }

    /// Only what is drawn and written on a video at this time, over nothing: premultiplied BGRA of the size of `canvas`,
    /// which is the video after cropping and turning. `None` if there is nothing. `places` says where the pixels of a
    /// video of a size are there.
    pub(super) fn draw_over_nothing(
        &mut self,
        edit: &Edit,
        video: &str,
        canvas: CanvasSize,
        places: impl Fn((u32, u32)) -> Affine,
        at: Duration,
    ) -> Option<VideoFrame> {
        let mut items = Vec::new();
        self.add_marks(edit, video, canvas, places, at, &mut items);
        self.add_texts(edit, video, canvas, at, &mut items);
        if items.is_empty() {
            return None;
        }
        let scene = edited(canvas, FrameRate::FPS_30, items);
        let (texts, marks) = (&mut self.texts, &self.marks);
        let get = |source: &SourceSpec| marks.picture(source).or_else(|| texts.get(source));
        Some(self.compositor.render_over_nothing(&scene, canvas, at, get))
    }

    /// What the picture of this time is drawn from.
    fn drawn(&mut self, ask: &DrawAsk<'_>) -> Drawn {
        let at = ask.video.picture_time(ask.at);
        Drawn {
            size: ask.size,
            scene: self.scene(ask),
            look: ask.edit.track(ask.video.id).look,
            fade: ask.edit.fade(ask.length, at),
        }
    }

    fn render(&mut self, drawn: &Drawn, looked: &VideoFrame, at: Duration) -> VideoFrame {
        let mut scene = Cow::Borrowed(&drawn.scene);
        if drawn.fade < 1.0 {
            let black = black(&scene, 1.0 - drawn.fade);
            scene.to_mut().items.push(black);
        }
        let (video, texts, marks) = (video_source(), &mut self.texts, &self.marks);
        self.compositor
            .render(&scene, drawn.size, at, |source| match *source == video {
                true => Some(looked.clone()),
                false => marks.picture(source).or_else(|| texts.get(source)),
            })
    }

    /// The video as it is at this time. Its canvas is [`EditedVideo::canvas`]. The ids of the items are the same
    /// every time, as the compositor remembers them.
    fn scene(&mut self, ask: &DrawAsk<'_>) -> Scene {
        let DrawAsk { edit, video, .. } = ask;
        let canvas = video.canvas(edit);
        let (width, height) = (canvas.width as f32, canvas.height as f32);
        let track = edit.track(video.id);
        let mut items = vec![SceneItem {
            id: ItemId::new("video"),
            crop: video.crop(edit),
            flip: Flip {
                horizontal: track.is_flipped,
                vertical: false,
            },
            rotation: match track.turn % 4 {
                1 => Rotation::Quarter,
                2 => Rotation::Half,
                3 => Rotation::ThreeQuarters,
                _ => Rotation::None,
            },
            // It has the shape of the canvas, but for the pixel of one with an odd size.
            fit: FitMode::Stretch,
            ..SceneItem::new(video_source(), 0.0, 0.0, width, height)
        }];
        // The time counts in pictures here as it does in the file. The player looks in between, too.
        let at = video.picture_time(ask.at);
        let places = |size| video.places(edit, size);
        self.add_marks(edit, video.id, canvas, places, at, &mut items);
        self.add_texts(edit, video.id, canvas, at, &mut items);
        edited(canvas, video.rate(), items)
    }

    fn add_marks(
        &mut self,
        edit: &Edit,
        video: &str,
        canvas: CanvasSize,
        places: impl Fn((u32, u32)) -> Affine,
        at: Duration,
        items: &mut Vec<SceneItem>,
    ) {
        self.marks.keep(edit, video);
        for layer in edit.marks_of(video).filter(|mark| mark.is_on(at)) {
            let made = self.marks.get(layer, places(layer.size), canvas);
            let Some((picture, (x, y))) = &made.picture else {
                continue;
            };
            let source = SourceSpec::Window {
                id: SourceId::new(Marks::NAME),
                title: made.number.to_string(),
            };
            let (width, height) = (picture.width() as f32, picture.height() as f32);
            items.push(SceneItem {
                id: ItemId::new(format!("{MARK}{}", layer.id)),
                fit: FitMode::Stretch,
                ..SceneItem::new(source, *x as f32, *y as f32, width, height)
            });
        }
    }

    fn add_texts(
        &mut self,
        edit: &Edit,
        video: &str,
        canvas: CanvasSize,
        at: Duration,
        items: &mut Vec<SceneItem>,
    ) {
        self.texts.begin();
        self.boxes.clear();
        for text in edit.texts_of(video).filter(|text| text.is_on(at)) {
            self.add_text(text, canvas, items);
        }
    }

    fn add_text(&mut self, text: &TextLayer, canvas: CanvasSize, items: &mut Vec<SceneItem>) {
        let source = text.source(canvas);
        let size = source.size;
        let source = SourceSpec::Text(source);
        let Some(picture) = self.texts.get(&source) else {
            // Without any font it can still be moved and taken away.
            let lines = text.text.lines().map(|line| line.chars().count());
            let longest = lines.clone().max().unwrap_or(1).max(1) as f32;
            let around = 2.0 * TextLayer::padding(size);
            self.boxes.push(TextBox {
                id: text.id.clone(),
                width: longest * size as f32 / 2.0 + around,
                height: lines.count().max(1) as f32 * size as f32 * 1.25 + around,
            });
            return;
        };
        let (width, height) = (picture.width() as f32, picture.height() as f32);
        // Between two pixels the letters would be blurred.
        let place = |share: f32, all: u32, own: f32| (share * all as f32 - own / 2.0).round();
        let letters = SceneItem {
            id: ItemId::new(format!("text {}", text.id)),
            fit: FitMode::Stretch,
            ..SceneItem::new(
                source,
                place(text.x, canvas.width, width),
                place(text.y, canvas.height, height),
                width,
                height,
            )
        };
        let around = TextLayer::padding(size) - text_margin(size) as f32;
        let Position { x, y } = letters.position;
        let (width, height) = (width + 2.0 * around, height + 2.0 * around);
        self.boxes.push(TextBox {
            id: text.id.clone(),
            width,
            height,
        });
        if let Some(color) = text.background {
            let source = SourceSpec::Color { color };
            let below = SceneItem::new(source, x - around, y - around, width, height);
            items.push(SceneItem {
                id: ItemId::new(format!("box {}", text.id)),
                ..below
            });
        }
        items.push(letters);
    }
}

fn edited(canvas: CanvasSize, fps: FrameRate, items: Vec<SceneItem>) -> Scene {
    Scene {
        id: SceneId::new("edited"),
        name: String::new(),
        canvas,
        fps,
        background: Rgb::new(0, 0, 0),
        items,
    }
}

/// The black over a scene that lets it fade. Colors are premultiplied, so this is the same as less light everywhere.
fn black(scene: &Scene, amount: f32) -> SceneItem {
    let source = SourceSpec::Color {
        color: Rgb::new(0, 0, 0),
    };
    let CanvasSize { width, height } = scene.canvas;
    SceneItem {
        id: ItemId::new("fade"),
        opacity: amount,
        ..SceneItem::new(source, 0.0, 0.0, width as f32, height as f32)
    }
}

/// What is left of a picture in NV12 after cropping, with every pixel as it was; `None` if it has to be scaled.
fn cropped(
    picture: &VideoFrame,
    video: EditedVideo<'_>,
    edit: &Edit,
    size: CanvasSize,
    pool: &BufferPool,
) -> Option<Bytes> {
    let own = CanvasSize::new(picture.width(), picture.height());
    let is_packed = picture.stride() == own.width as usize;
    if picture.format() != PixelFormat::Nv12 || !is_packed {
        return None;
    }
    let KeptPart { x, y, size: kept } = video.kept(edit);
    let is_whole = kept == video.whole();
    if is_whole && own == size {
        return Some(picture.data().clone());
    }
    if own != video.whole() || kept != size {
        return None;
    }
    let (stride, wide) = (own.width as usize, size.width as usize);
    let (x, y, height) = (x as usize, y as usize, size.height as usize);
    let mut out = pool.take();
    out.clear();
    let chroma = own.height as usize + y / 2;
    let rows = (y..y + height).chain(chroma..chroma + height / 2);
    for row in rows {
        out.extend_from_slice(&picture.data()[row * stride + x..][..wide]);
    }
    Some(pool.share(out))
}

/// The same picture in NV12 flipped and turned, with every pixel as it was. `size` is that before.
fn turned(picture: Bytes, size: CanvasSize, track: &TrackEdit, pool: &BufferPool) -> Bytes {
    if track.is_upright() {
        return picture;
    }
    let mut out = pool.take();
    out.clear();
    let (width, height) = (size.width as usize, size.height as usize);
    let (light, colors) = picture.split_at(width * height);
    let mut turn = |plane: &[u8], width: usize, height: usize, bytes: usize| {
        let (across, down) = match track.is_on_its_side() {
            true => (height, width),
            false => (width, height),
        };
        for y in 0..down {
            for x in 0..across {
                let (column, row) = match track.turn % 4 {
                    1 => (y, height - 1 - x),
                    2 => (width - 1 - x, height - 1 - y),
                    3 => (width - 1 - y, x),
                    _ => (x, y),
                };
                let column = match track.is_flipped {
                    true => width - 1 - column,
                    false => column,
                };
                let at = (row * width + column) * bytes;
                out.extend_from_slice(&plane[at..at + bytes]);
            }
        }
    };
    turn(light, width, height, 1);
    // Two by two pixels have one color, and its two values stay together.
    turn(colors, width / 2, height / 2, 2);
    pool.share(out)
}

/// Takes these columns and rows of a drawn picture over into one in NV12 of the same size.
fn patch(
    out: &mut [u8],
    drawn: &VideoFrame,
    size: CanvasSize,
    areas: Vec<(Range<usize>, Range<usize>)>,
    pool: &BufferPool,
) {
    let mut all = pool.take();
    bgra_to_nv12(Purpose::Watching, drawn, &mut all);
    let (stride, height) = (size.width as usize, size.height as usize);
    for (columns, rows) in areas {
        let chroma = height + rows.start / 2..height + rows.end / 2;
        for row in rows.chain(chroma) {
            let bytes = row * stride + columns.start..row * stride + columns.end;
            out[bytes.clone()].copy_from_slice(&all[bytes]);
        }
    }
    pool.give(all);
}

impl Drawn {
    /// The columns and rows of the result that something is drawn on, with even edges.
    fn areas(&self, marks: &Marks) -> Vec<(Range<usize>, Range<usize>)> {
        let of = |[x, y, width, height]: [f32; 4]| {
            (
                even(x, width, self.scene.canvas.width, self.size.width),
                even(y, height, self.scene.canvas.height, self.size.height),
            )
        };
        let mut all = Vec::new();
        for item in &self.scene.items[1..] {
            let mark = item.id.as_str().strip_prefix(MARK);
            if let Some(made) = mark.and_then(|id| marks.made.get(id)) {
                // Within a large one there may be much that nothing is drawn on.
                all.extend(
                    made.areas
                        .iter()
                        .map(|area| of(area.map(|side| side as f32))),
                );
                continue;
            }
            let Position { x, y } = item.position;
            let ItemSize { width, height } = item.size;
            all.push(of([x, y, width, height]));
        }
        all
    }
}

/// The pixels of one direction that a stretch of the canvas touches, in a picture with `side` of them.
fn even(start: f32, length: f32, canvas: u32, side: u32) -> Range<usize> {
    let scale = side as f32 / canvas.max(1) as f32;
    // What lies outside is cut off by turning it into zero, or by the limit.
    let from = (start * scale - 1.0).floor() as usize / 2 * 2;
    let to = (((start + length) * scale + 1.0).ceil() as usize).next_multiple_of(2);
    let to = to.min(side as usize);
    from.min(to)..to
}

/// How far two pictures of the same size are apart: the largest and the mean difference of their bytes.
#[cfg(test)]
pub(super) fn difference(a: &VideoFrame, b: &VideoFrame) -> (u8, f64) {
    let bgra = |picture: &VideoFrame| {
        let format = deck_core::media::PixelFormat::Bgra8;
        picture.convert_to(format).unwrap()
    };
    let (a, b) = (bgra(a), bgra(b));
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let all = a.data().iter().zip(b.data().iter());
    let (most, sum) = all.fold((0, 0_u64), |(most, sum), (a, b)| {
        let by = a.abs_diff(*b);
        (most.max(by), sum + u64::from(by))
    });
    (most, sum as f64 / a.data().len() as f64)
}

#[cfg(test)]
mod tests;
