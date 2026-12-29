//! Draws a scene on the CPU.
//!
//! Every visible item becomes a *layer*: its picture cropped, flipped, scaled, turned and clipped to
//! the canvas, as premultiplied BGRA. A layer is kept until its source has a new frame or the item
//! changes, so a still image or a 30 fps camera in a 60 fps scene costs next to nothing. The layers
//! are then blended from the bottom to the top, in bands of a few rows that fit in the cache, on a
//! pool of a few threads. Recordings have one of their own; see [`Purpose`].
//!
//! `cargo run --release -p deck-recorder --example compositor_bench` prints the times; some are in
//! the crate documentation.

mod resize;
mod yuv;

pub(crate) use yuv::bgra_to_nv12;

use crate::scene::{
    CanvasSize, Crop, FitMode, Flip, ItemId, Rotation, Scene, SceneItem, SourceSpec,
};
use bytes::Bytes;
use deck_core::color::Rgb;
use deck_core::media::{PixelFormat, VideoFrame};
use parking_lot::Mutex;
use rayon::prelude::*;
use resize::{Axis, Picture, Span};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// Rows a thread works on at a time.
const BAND: usize = 24;

/// What a picture is drawn for. Both have threads of their own, so that a preview or a virtual camera
/// waits for the recording and never the other way around.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Purpose {
    /// Recordings and the replay buffer: a picture that is late is missing in the file.
    #[default]
    Recording,
    /// Previews and virtual cameras: one that is late is left out, and nobody sees it later on.
    Watching,
}

/// Half of the cores, as the encoder, the game and everything else want some as well.
static RECORDING: LazyLock<Option<rayon::ThreadPool>> = LazyLock::new(|| {
    let threads = (cores() / 2).clamp(1, 8);
    pool(rayon::ThreadPoolBuilder::new().num_threads(threads), "draw")
});

/// Fewer, and they only get what the others leave.
static WATCHING: LazyLock<Option<rayon::ThreadPool>> = LazyLock::new(|| {
    let threads = (cores() / 4).clamp(1, 4);
    let builder = rayon::ThreadPoolBuilder::new().num_threads(threads);
    pool(builder.start_handler(|_| step_back()), "show")
});

fn cores() -> usize {
    std::thread::available_parallelism().map_or(4, usize::from)
}

fn pool(builder: rayon::ThreadPoolBuilder, name: &'static str) -> Option<rayon::ThreadPool> {
    builder
        .thread_name(move |n| format!("deck-{name}-{n}"))
        .build()
        .inspect_err(|error| log::warn!("no render threads, drawing on one: {error}"))
        .ok()
}

/// Gives this thread a lower priority than the others of the application. Elsewhere than on Linux it
/// only has the smaller number of threads.
fn step_back() {
    #[cfg(target_os = "linux")]
    {
        // For Linux, "this process" is the thread that asks.
        if let Err(error) = rustix::process::setpriority_process(None, 10) {
            log::debug!("the threads for previews keep their priority: {error}");
        }
    }
}

/// Calls `work(first row, rows)` for all bands of a picture whose rows have `row_len` bytes, or other values.
pub(crate) fn parallel_bands<T: Send>(
    purpose: Purpose,
    out: &mut [T],
    row_len: usize,
    work: impl Fn(usize, &mut [T]) + Sync,
) {
    let bands = out.len() / row_len.max(1) / BAND;
    let pool = match purpose {
        Purpose::Recording => &*RECORDING,
        Purpose::Watching => &*WATCHING,
    };
    match pool {
        Some(pool) if bands > 1 => pool.install(|| {
            out.par_chunks_mut(row_len * BAND)
                .enumerate()
                .for_each(|(i, band)| work(i * BAND, band));
        }),
        _ => work(0, out),
    }
}

/// Recycles picture buffers: zeroing 8 MB for every frame would cost more than blending.
#[derive(Debug, Clone, Default)]
pub(crate) struct BufferPool {
    free: Arc<Mutex<Vec<Vec<u8>>>>,
}

struct Pooled {
    data: Vec<u8>,
    free: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl AsRef<[u8]> for Pooled {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        let mut free = self.free.lock();
        if free.len() < BufferPool::KEEP {
            free.push(std::mem::take(&mut self.data));
        }
    }
}

impl BufferPool {
    const KEEP: usize = 6;

    /// A buffer with any contents and length.
    pub fn take(&self) -> Vec<u8> {
        self.free.lock().pop().unwrap_or_default()
    }

    /// Takes a buffer back that was not shared.
    pub fn give(&self, data: Vec<u8>) {
        let mut free = self.free.lock();
        if data.capacity() > 0 && free.len() < Self::KEEP {
            free.push(data);
        }
    }

    /// Shares a buffer, which comes back when the last clone is dropped.
    pub fn share(&self, data: Vec<u8>) -> Bytes {
        Bytes::from_owner(Pooled {
            data,
            free: self.free.clone(),
        })
    }
}

/// Everything about an item that a layer depends on, apart from the picture.
#[derive(Debug, Clone, PartialEq)]
struct Placement {
    /// The box in output pixels.
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    crop: Crop,
    rotation: Rotation,
    flip: Flip,
    fit: FitMode,
    radius: f64,
    /// The columns and rows of the output it may cover.
    clip: Area,
}

/// Columns and rows.
type Area = (Range<usize>, Range<usize>);

/// An item ready to be blended.
struct Layer {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    pixels: Pixels,
    /// For every row whether it hides what is below.
    opaque: Vec<bool>,
}

enum Pixels {
    /// Part of the source's own buffer: a picture at its own size needs no copy.
    Borrowed {
        data: Bytes,
        offset: usize,
        stride: usize,
    },
    Owned(Vec<u8>),
}

impl Layer {
    fn row(&self, y: usize) -> &[u8] {
        let len = self.width * 4;
        match &self.pixels {
            Pixels::Borrowed {
                data,
                offset,
                stride,
            } => &data[offset + y * stride..][..len],
            Pixels::Owned(data) => &data[y * len..][..len],
        }
    }
}

struct Cached {
    placement: Placement,
    /// Keeps the buffer alive, so that its address identifies the picture.
    frame: VideoFrame,
    layer: Option<Layer>,
    used: u64,
}

/// Draws scenes. Keep one per output, as it remembers scaled pictures.
#[derive(Default)]
pub struct Compositor {
    cache: HashMap<ItemId, Cached>,
    pool: BufferPool,
    round: u64,
    /// What it draws for now.
    pub(crate) purpose: Purpose,
}

impl std::fmt::Debug for Compositor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Compositor")
            .field("layers", &self.cache.len())
            .finish_non_exhaustive()
    }
}

impl Compositor {
    /// Layers not drawn for this many frames are dropped.
    const FORGET: u64 = 120;

    /// A compositor.
    pub fn new() -> Self {
        Self::default()
    }

    /// One whose pictures are only looked at.
    pub(crate) fn for_watching() -> Self {
        Self {
            purpose: Purpose::Watching,
            ..Self::default()
        }
    }

    /// Draws `scene` as an opaque BGRA frame of `size`.
    ///
    /// A canvas of another shape is centered with black borders. `frame_of` gives the picture to
    /// show for a source, or `None` while it has none.
    pub fn render(
        &mut self,
        scene: &Scene,
        size: CanvasSize,
        pts: Duration,
        frame_of: impl FnMut(&SourceSpec) -> Option<VideoFrame>,
    ) -> VideoFrame {
        let Rgb { r, g, b } = scene.background;
        self.render_over([b, g, r, 255], scene, size, pts, frame_of)
    }

    /// The same without a background: what is not covered stays transparent, and the colors are premultiplied. `size` has
    /// the shape of the canvas.
    pub(crate) fn render_over_nothing(
        &mut self,
        scene: &Scene,
        size: CanvasSize,
        pts: Duration,
        frame_of: impl FnMut(&SourceSpec) -> Option<VideoFrame>,
    ) -> VideoFrame {
        self.render_over([0; 4], scene, size, pts, frame_of)
    }

    fn render_over(
        &mut self,
        background: [u8; 4],
        scene: &Scene,
        size: CanvasSize,
        pts: Duration,
        mut frame_of: impl FnMut(&SourceSpec) -> Option<VideoFrame>,
    ) -> VideoFrame {
        self.round += 1;
        let (out_width, out_height) = (size.width.max(1) as usize, size.height.max(1) as usize);
        let canvas = (
            f64::from(scene.canvas.width.max(1)),
            f64::from(scene.canvas.height.max(1)),
        );
        let scale = (out_width as f64 / canvas.0).min(out_height as f64 / canvas.1);
        let left = (out_width as f64 - canvas.0 * scale) / 2.0;
        let top = (out_height as f64 - canvas.1 * scale) / 2.0;
        // The canvas in the output; the rest is black.
        let inside: Area = (
            left.round() as usize..(out_width - (left.round() as usize).min(out_width)),
            top.round() as usize..(out_height - (top.round() as usize).min(out_height)),
        );

        for item in &scene.items {
            if !item.visible || item.opacity.is_nan() || item.opacity <= 0.0 {
                continue;
            }
            let Some(frame) = frame_of(&item.source) else {
                continue;
            };
            let fit = match item.source {
                SourceSpec::Color { .. } => FitMode::Stretch,
                _ => item.fit,
            };
            let placement = Placement {
                x: f64::from(item.position.x) * scale + left,
                y: f64::from(item.position.y) * scale + top,
                width: f64::from(item.size.width) * scale,
                height: f64::from(item.size.height) * scale,
                crop: item.crop,
                rotation: item.rotation,
                flip: item.flip,
                fit,
                radius: f64::from(item.corner_radius) * scale,
                clip: inside.clone(),
            };
            self.update_layer(item, placement, frame);
        }
        self.cache
            .retain(|_, cached| cached.used + Self::FORGET > self.round);

        let layers: Vec<(&Layer, u32)> = scene
            .items
            .iter()
            .filter(|item| item.visible)
            .filter_map(|item| {
                let cached = self.cache.get(&item.id)?;
                let opacity = (item.opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
                (cached.used == self.round && opacity > 0)
                    .then_some((cached.layer.as_ref()?, opacity))
            })
            .collect();

        let row_len = out_width * 4;
        let mut out = self.pool.take();
        out.resize(row_len * out_height, 0);
        parallel_bands(self.purpose, &mut out, row_len, |first, band| {
            for (i, row) in band.chunks_exact_mut(row_len).enumerate() {
                draw_row(row, first + i, &layers, &inside, background);
            }
        });
        self.frame(out_width, out_height, out, pts)
    }

    fn frame(&self, width: usize, height: usize, data: Vec<u8>, pts: Duration) -> VideoFrame {
        let data = self.pool.share(data);
        VideoFrame::packed(width as u32, height as u32, PixelFormat::Bgra8, data, pts)
            // Every caller made the buffer from the same positive sides.
            .expect("the buffer has the size of the picture")
    }

    fn update_layer(&mut self, item: &SceneItem, placement: Placement, frame: VideoFrame) {
        let round = self.round;
        let old = self.cache.get_mut(&item.id);
        if let Some(old) = old
            && old.placement == placement
            && same_picture(&old.frame, &frame)
        {
            old.used = round;
            return;
        }
        let mut recycled = match self.cache.remove(&item.id).and_then(|old| old.layer) {
            Some(Layer {
                pixels: Pixels::Owned(data),
                ..
            }) => data,
            _ => Vec::new(),
        };
        let layer = make_layer(self.purpose, &frame, &placement, &mut recycled);
        let cached = Cached {
            placement,
            frame,
            layer,
            used: round,
        };
        self.cache.insert(item.id.clone(), cached);
    }

    /// `a` fading into `b`: 0 gives `a` and 1 gives `b`. Both must be BGRA of the same size, as
    /// [`Self::render`] makes them; otherwise the result is `b`.
    pub fn mix(&self, a: &VideoFrame, b: &VideoFrame, amount: f32) -> VideoFrame {
        let bgra = PixelFormat::Bgra8;
        let alike = (a.width(), a.height(), a.format(), a.stride())
            == (b.width(), b.height(), bgra, b.stride());
        let weight = (amount.clamp(0.0, 1.0) * 256.0).round() as u16;
        if !alike || weight == 256 {
            return b.clone();
        }
        let row_len = b.stride();
        let mut out = self.pool.take();
        out.resize(row_len * b.height() as usize, 0);
        parallel_bands(self.purpose, &mut out, row_len, |first, band| {
            let range = first * row_len..first * row_len + band.len();
            let (a, b) = (&a.data()[range.clone()], &b.data()[range]);
            for ((out, a), b) in band.iter_mut().zip(a).zip(b) {
                let sum = u16::from(*a) * (256 - weight) + u16::from(*b) * weight;
                *out = ((sum + 128) >> 8) as u8;
            }
        });
        self.frame(b.width() as usize, b.height() as usize, out, b.pts())
    }

    /// Any frame as BGRA of `size`, the whole picture centered over `background`.
    pub fn fit(&mut self, frame: &VideoFrame, size: CanvasSize, background: Rgb) -> VideoFrame {
        let (width, height) = (size.width.max(1) as usize, size.height.max(1) as usize);
        let placement = Placement {
            x: 0.0,
            y: 0.0,
            width: width as f64,
            height: height as f64,
            crop: Crop::default(),
            rotation: Rotation::None,
            flip: Flip::default(),
            fit: FitMode::Contain,
            radius: 0.0,
            clip: (0..width, 0..height),
        };
        let mut spare = self.pool.take();
        let layer = make_layer(self.purpose, frame, &placement, &mut spare);
        let layers: Vec<(&Layer, u32)> = layer.iter().map(|layer| (layer, 256)).collect();
        let row_len = width * 4;
        let mut out = self.pool.take();
        out.resize(row_len * height, 0);
        let Rgb { r, g, b } = background;
        parallel_bands(self.purpose, &mut out, row_len, |first, band| {
            for (i, row) in band.chunks_exact_mut(row_len).enumerate() {
                let inside = (0..width, 0..height);
                draw_row(row, first + i, &layers, &inside, [b, g, r, 255]);
            }
        });
        // Whether it was needed or not: a frame of this size is allocated for every picture
        // otherwise.
        self.pool.give(match layer {
            Some(Layer {
                pixels: Pixels::Owned(data),
                ..
            }) => data,
            _ => spare,
        });
        self.frame(width, height, out, frame.pts())
    }
}

fn same_picture(a: &VideoFrame, b: &VideoFrame) -> bool {
    a.data().as_ptr() == b.data().as_ptr()
        && (a.width(), a.height(), a.stride(), a.format())
            == (b.width(), b.height(), b.stride(), b.format())
}

/// Whether an opaque part of a layer covers the whole row.
fn covers(layer: &Layer, opacity: u32, y: usize, width: usize) -> bool {
    opacity >= 256
        && layer.x == 0
        && layer.width == width
        && y >= layer.y
        && layer.opaque.get(y - layer.y).copied().unwrap_or(false)
}

fn draw_row(
    row: &mut [u8],
    y: usize,
    layers: &[(&Layer, u32)],
    inside: &Area,
    background: [u8; 4],
) {
    let width = row.len() / 4;
    // Nothing below the topmost layer that hides everything needs to be drawn.
    let base = layers
        .iter()
        .rposition(|(layer, opacity)| covers(layer, *opacity, y, width));
    if base.is_none() {
        let pixels = row.as_chunks_mut::<4>().0;
        if inside.1.contains(&y) && inside.0.len() == width {
            pixels.fill(background);
        } else if inside.1.contains(&y) {
            pixels.fill([0, 0, 0, 255]);
            if let Some(canvas) = pixels.get_mut(inside.0.clone()) {
                canvas.fill(background);
            }
        } else {
            pixels.fill([0, 0, 0, 255]);
        }
    }
    for (layer, opacity) in &layers[base.unwrap_or(0)..] {
        if y < layer.y || y >= layer.y + layer.height {
            continue;
        }
        let source = layer.row(y - layer.y);
        let dest = &mut row[layer.x * 4..][..layer.width * 4];
        if *opacity >= 256 && layer.opaque[y - layer.y] {
            dest.copy_from_slice(source);
        } else {
            blend_row(dest, source, *opacity);
        }
    }
}

/// `dest = source * opacity + dest * (1 - alpha * opacity)`; opacity 256 is one.
fn blend_row(dest: &mut [u8], source: &[u8], opacity: u32) {
    let pixels = dest
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(source.as_chunks::<4>().0);
    let opacity = opacity.min(256) as u16;
    for (dest, source) in pixels {
        // An alpha of 255 at full opacity leaves nothing of what was there: 256 - 256.
        let source = source.map(|value| (u16::from(value) * opacity) >> 8);
        let below = 256 - (source[3] + (source[3] >> 7));
        for (dest, source) in dest.iter_mut().zip(source) {
            *dest = (source + ((u16::from(*dest) * below + 128) >> 8)).min(255) as u8;
        }
    }
}

/// `buffer` is taken if the pixels have to be made.
fn make_layer(
    purpose: Purpose,
    frame: &VideoFrame,
    place: &Placement,
    buffer: &mut Vec<u8>,
) -> Option<Layer> {
    let (source_width, source_height) = (frame.width() as usize, frame.height() as usize);
    let side = |from: f32, to: f32, len: usize| {
        let cut = |part: f32| f64::from(if part.is_finite() { part } else { 0.0 }).clamp(0.0, 1.0);
        let len = len as f64;
        (cut(from) * len, (1.0 - cut(from) - cut(to)) * len)
    };
    let (mut crop_x, mut crop_width) = side(place.crop.left, place.crop.right, source_width);
    let (mut crop_y, mut crop_height) = side(place.crop.top, place.crop.bottom, source_height);
    let sizes = [crop_width, crop_height, place.width, place.height];
    if sizes.iter().any(|size| !size.is_finite() || *size < 0.01) {
        return None;
    }

    let turned = matches!(place.rotation, Rotation::Quarter | Rotation::ThreeQuarters);
    let (width, height) = if turned {
        (crop_height, crop_width)
    } else {
        (crop_width, crop_height)
    };
    let (scale_x, scale_y) = (place.width / width, place.height / height);
    let (shown_width, shown_height) = match place.fit {
        FitMode::Stretch => (place.width, place.height),
        FitMode::Contain => {
            let scale = scale_x.min(scale_y);
            (width * scale, height * scale)
        }
        FitMode::Cover => {
            // Cut the sides that stick out off the source.
            let scale = scale_x.max(scale_y);
            let (keep_x, keep_y) = (scale_x / scale, scale_y / scale);
            let (keep_x, keep_y) = if turned {
                (keep_y, keep_x)
            } else {
                (keep_x, keep_y)
            };
            crop_x += crop_width * (1.0 - keep_x) / 2.0;
            crop_y += crop_height * (1.0 - keep_y) / 2.0;
            crop_width *= keep_x;
            crop_height *= keep_y;
            (place.width, place.height)
        }
    };
    let edges = |from: f64, len: f64, box_len: f64| {
        let start = (from + (box_len - len) / 2.0).round();
        (start, (len.round()).max(1.0))
    };
    let (x, dest_width) = edges(place.x, shown_width, place.width);
    let (y, dest_height) = edges(place.y, shown_height, place.height);
    // Beyond this the coefficient tables would only waste memory.
    const HUGE: f64 = 1e6;
    if [x, y, dest_width, dest_height]
        .iter()
        .any(|v| !v.is_finite() || v.abs() > HUGE)
    {
        return None;
    }
    // The part of the picture that is on the canvas, in its own pixels.
    let visible = |start: f64, len: f64, clip: &Range<usize>| {
        let from = (clip.start as f64 - start).max(0.0);
        let to = (clip.end as f64 - start).min(len);
        (from < to).then_some(from as usize..to as usize)
    };
    let columns = visible(x, dest_width, &place.clip.0)?;
    let rows = visible(y, dest_height, &place.clip.1)?;
    let (layer_width, layer_height) = (columns.len(), rows.len());

    let half_or_less = |rotation| matches!(rotation, Rotation::Half | Rotation::ThreeQuarters);
    let flip_x = place.flip.horizontal ^ half_or_less(place.rotation);
    let flip_y = place.flip.vertical ^ matches!(place.rotation, Rotation::Quarter | Rotation::Half);
    let (dest_width, dest_height) = (dest_width as usize, dest_height as usize);
    // A turned picture is scaled lying down: its columns become rows.
    let (dest_x, dest_y, range_x, range_y) = if turned {
        (dest_height, dest_width, rows.clone(), columns.clone())
    } else {
        (dest_width, dest_height, columns.clone(), rows.clone())
    };
    let across = Axis::new(
        Span {
            from: crop_x,
            len: crop_width,
            source: source_width,
            dest: dest_x,
            flip: flip_x,
        },
        range_x,
    );
    let down = Axis::new(
        Span {
            from: crop_y,
            len: crop_height,
            source: source_height,
            dest: dest_y,
            flip: flip_y,
        },
        range_y,
    );

    let has_alpha = matches!(frame.format(), PixelFormat::Bgra8 | PixelFormat::Rgba8);
    let (data, stride) = yuv::to_bgra(purpose, frame);
    let radius = place
        .radius
        .min(dest_width.min(dest_height) as f64 / 2.0)
        .max(0.0);

    let pixels = if let Some((left, top)) = across.copies_from().zip(down.copies_from())
        && !turned
        && radius < 0.5
    {
        Pixels::Borrowed {
            data,
            offset: top * stride + left * 4,
            stride,
        }
    } else {
        let picture = Picture {
            data: &data,
            stride,
            width: source_width,
        };
        let mut scaled = std::mem::take(buffer);
        resize::resize(purpose, picture, &across, &down, &mut scaled);
        if turned {
            let mut upright = Vec::new();
            resize::transpose(purpose, &scaled, across.len(), &mut upright);
            scaled = upright;
        }
        if radius >= 0.5 {
            round_corners(
                &mut scaled,
                (&columns, dest_width),
                (&rows, dest_height),
                radius,
            );
        }
        Pixels::Owned(scaled)
    };
    let mut layer = Layer {
        x: x.max(place.clip.0.start as f64) as usize,
        y: y.max(place.clip.1.start as f64) as usize,
        width: layer_width,
        height: layer_height,
        pixels,
        opaque: Vec::new(),
    };
    layer.opaque = if has_alpha || radius >= 0.5 {
        (0..layer_height)
            .map(|y| {
                layer
                    .row(y)
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .fold(255, |all, p| all & p[3])
                    == 255
            })
            .collect()
    } else {
        vec![true; layer_height]
    };
    Some(layer)
}

/// Fades out the pixels beyond quarter circles at the four corners of a picture of which `columns`
/// and `rows` are present.
fn round_corners(
    pixels: &mut [u8],
    (columns, width): (&Range<usize>, usize),
    (rows, height): (&Range<usize>, usize),
    radius: f64,
) {
    // How far a pixel center lies inside the band of a corner, or zero outside of it.
    let depth = |at: usize, len: usize| {
        let center = at as f64 + 0.5;
        (radius - center)
            .max(center - (len as f64 - radius))
            .max(0.0)
    };
    for (row, y) in pixels.chunks_exact_mut(columns.len() * 4).zip(rows.clone()) {
        let down = depth(y, height);
        if down <= 0.0 {
            continue;
        }
        for (pixel, x) in row.as_chunks_mut::<4>().0.iter_mut().zip(columns.clone()) {
            let across = depth(x, width);
            if across <= 0.0 {
                continue;
            }
            let covered = (radius + 0.5 - down.hypot(across)).clamp(0.0, 1.0);
            let covered = (covered * 256.0).round() as u16;
            *pixel = pixel.map(|value| ((u16::from(value) * covered) >> 8) as u8);
        }
    }
}

#[cfg(test)]
mod tests;
