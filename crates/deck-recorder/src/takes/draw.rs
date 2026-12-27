//! One video with the changes to it, drawn by the [compositor](crate::Compositor) of the recorder.
//!
//! The player and the writer draw with the same [`VideoDrawer`], so what is seen is what is saved, on every
//! system and with every font. Nothing here is left to ffmpeg, which may be built without `drawtext`, looks for
//! fonts in its own way and breaks no lines.
//!
//! A text is drawn as large as it is on the video itself. A smaller picture is made from that one, and so its lines
//! break the same at any size.

use super::edit::{Edit, EditedVideo, Look, TextLayer};
use super::look::apply_look;
use crate::builtin::{draw_text, solid, text_margin};
use crate::compositor::{Compositor, Purpose, bgra_to_nv12};
use crate::scene::{
    CanvasSize, FitMode, ItemId, ItemSize, Position, Scene, SceneId, SceneItem, SourceSpec,
};
use deck_core::color::Rgb;
use deck_core::media::{SourceId, VideoFrame};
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
    texts: Texts,
    last: Option<(VideoFrame, Drawn)>,
    boxes: Vec<TextBox>,
}

impl fmt::Debug for VideoDrawer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoDrawer")
            .field("boxes", &self.boxes)
            .finish_non_exhaustive()
    }
}

/// What a picture was drawn from, apart from its pixels.
#[derive(PartialEq)]
struct Drawn {
    size: CanvasSize,
    scene: Scene,
    look: Look,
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
        let drawn = Drawn {
            size: ask.size,
            scene: self.scene(ask),
            look: ask.edit.track(ask.video.id).look,
        };
        let is_same = |(last, old): &(VideoFrame, Drawn)| {
            // It is kept, so that its memory is not used for another one.
            last.data().as_ptr() == picture.data().as_ptr() && *old == drawn
        };
        if self.last.as_ref().is_some_and(is_same) {
            return None;
        }
        let (_, drawn) = self.last.insert((picture.clone(), drawn));
        let result = render(
            &mut self.compositor,
            &mut self.texts,
            drawn,
            picture,
            ask.at,
        );
        Some(result)
    }

    /// The same for an encoder: a picture in NV12 of [`DrawAsk::size`] becomes one with everything on it, in
    /// `out`. Where nothing is drawn it keeps every pixel.
    pub(super) fn draw_nv12(&mut self, ask: &DrawAsk<'_>, picture: &VideoFrame, out: &mut Vec<u8>) {
        let drawn = Drawn {
            size: ask.size,
            scene: self.scene(ask),
            look: ask.edit.track(ask.video.id).look,
        };
        let areas = drawn.areas(ask);
        if areas.as_ref().is_some_and(Vec::is_empty) {
            out.clear();
            out.extend_from_slice(picture.data());
            return;
        }
        let texts = &mut self.texts;
        let result = render(&mut self.compositor, texts, &drawn, picture, ask.at);
        let Some(areas) = areas else {
            bgra_to_nv12(Purpose::Watching, &result, out);
            return;
        };
        // Twice through the colors of the screen would blur those of the whole picture a little.
        let mut all = Vec::new();
        bgra_to_nv12(Purpose::Watching, &result, &mut all);
        out.clear();
        out.extend_from_slice(picture.data());
        let (stride, height) = (ask.size.width as usize, ask.size.height as usize);
        for (columns, rows) in areas {
            let chroma = height + rows.start / 2..height + rows.end / 2;
            for row in rows.chain(chroma) {
                let bytes = row * stride + columns.start..row * stride + columns.end;
                out[bytes.clone()].copy_from_slice(&all[bytes]);
            }
        }
    }

    /// The video as it is at this time. Its canvas is [`EditedVideo::canvas`]. The ids of the items are the same
    /// every time, as the compositor remembers them.
    ///
    /// A fade is to be the last item: a black [`SourceSpec::Color`] over everything, with an opacity of 1 less
    /// [`Edit::fade`]. The look is applied to the picture before.
    fn scene(&mut self, ask: &DrawAsk<'_>) -> Scene {
        let DrawAsk { edit, video, .. } = ask;
        let canvas = video.canvas(edit);
        let (width, height) = (canvas.width as f32, canvas.height as f32);
        let mut items = vec![SceneItem {
            id: ItemId::new("video"),
            crop: edit.track(video.id).crop,
            // It has the shape of the canvas, but for the pixel that was rounded.
            fit: FitMode::Stretch,
            ..SceneItem::new(video_source(), 0.0, 0.0, width, height)
        }];
        // The time counts in pictures here as it does in the file. The player looks in between, too.
        let at = video.picture_time(ask.at);
        self.texts.begin();
        self.boxes.clear();
        for text in edit.texts_of(video.id).filter(|text| text.is_on(at)) {
            self.add_text(text, canvas, &mut items);
        }
        Scene {
            id: SceneId::new("edited"),
            name: String::new(),
            canvas,
            fps: video.rate(),
            background: Rgb::new(0, 0, 0),
            items,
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

impl Drawn {
    /// The columns and rows of the picture that something is drawn on, with even edges; `None` if all of it is
    /// another one.
    fn areas(&self, ask: &DrawAsk<'_>) -> Option<Vec<(Range<usize>, Range<usize>)>> {
        let own = ask.video.picture;
        let is_own = self.scene.canvas == CanvasSize::new(own.width, own.height);
        if !is_own || self.look != Look::default() {
            return None;
        }
        let of = |item: &SceneItem| {
            let Position { x, y } = item.position;
            let ItemSize { width, height } = item.size;
            (
                even(x, width, self.scene.canvas.width, self.size.width),
                even(y, height, self.scene.canvas.height, self.size.height),
            )
        };
        Some(self.scene.items[1..].iter().map(of).collect())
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

fn render(
    compositor: &mut Compositor,
    texts: &mut Texts,
    drawn: &Drawn,
    picture: &VideoFrame,
    at: Duration,
) -> VideoFrame {
    let looked = apply_look(&drawn.look, picture.clone());
    let video = video_source();
    compositor.render(&drawn.scene, drawn.size, at, |source| {
        match *source == video {
            true => Some(looked.clone()),
            false => texts.get(source),
        }
    })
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
