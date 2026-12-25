//! From any [`VideoFrame`] to the format and size a camera has negotiated.

use crate::VcamError;
use crate::scale::{Axis, Siting, Work, scale_plane};
use deck_core::bytes::Bytes;
use deck_core::media::{PixelFormat, VideoFrame};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZero;
use std::ops::Range;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The pixel formats cameras are fed with. All are BT.709 limited range with left-sited chroma, like
/// the YUV formats of [`PixelFormat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    /// 4:2:2 in one plane, `Y0 U Y1 V` (also called YUY2). The format of nearly every USB webcam, so
    /// the one every program can read, and therefore the default. 2 bytes per pixel.
    #[default]
    Yuyv,
    /// 4:2:0 with a Y plane and a plane of interleaved U and V. 1.5 bytes per pixel.
    Nv12,
    /// 4:2:0 with separate Y, U and V planes (also called YU12). 1.5 bytes per pixel.
    I420,
}

impl OutputFormat {
    /// The size of a frame without padding. `width` and `height` must be even.
    pub const fn frame_len(self, width: u32, height: u32) -> usize {
        let pixels = width as usize * height as usize;
        match self {
            Self::Yuyv => pixels * 2,
            Self::Nv12 | Self::I420 => pixels / 2 * 3,
        }
    }

    /// Bytes per row of the first plane.
    pub const fn stride(self, width: u32) -> usize {
        match self {
            Self::Yuyv => width as usize * 2,
            Self::Nv12 | Self::I420 => width as usize,
        }
    }
}

impl fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Yuyv => "YUYV",
            Self::Nv12 => "NV12",
            Self::I420 => "I420",
        })
    }
}

/// How a picture of another shape than the camera fills it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// The whole picture, with black bars where it does not reach.
    #[default]
    Contain,
    /// The whole camera, cutting off what does not fit.
    Cover,
    /// The whole picture on the whole camera, distorted.
    Stretch,
}

/// Rows of a band, unless it is the last one. Even, so that no chroma row is shared, and small enough
/// that its data stays in the cache between scaling and conversion.
const BAND_ROWS: usize = 64;
/// How many pixels, of the source and of the result together, are worth a thread of their own.
const PIXELS_PER_THREAD: usize = 1 << 20;
const MAX_THREADS: usize = 8;

/// Turns frames of any size and format into frames of one size.
///
/// Keeps its filters and buffers between frames, so use one per camera. A frame that already has the
/// right size only changes format. Large frames are divided among a few threads, which end before
/// [`Self::convert`] returns.
#[derive(Debug)]
pub struct Converter {
    width: u32,
    height: u32,
    fit: Fit,
    plan: Option<Plan>,
    /// One for each thread. The number of threads is that of the last frame.
    scratch: Vec<Scratch>,
}

/// The buffers one thread needs, kept to be used again.
#[derive(Debug, Default)]
struct Scratch {
    /// A band at the size of the camera, in the format of the source.
    scaled: Vec<u8>,
    /// The same as YUV.
    yuv: Vec<u8>,
    work: Work,
}

/// The filters for one source size and format.
#[derive(Debug)]
struct Plan {
    source: (u32, u32, PixelFormat),
    placement: Placement,
    luma: (Axis, Axis),
    /// For the YUV formats.
    chroma: Option<(Axis, Axis)>,
}

/// A few rows of the result: the range, and where they go.
struct Band<'a> {
    rows: Range<usize>,
    /// The pixels of [`OutputFormat::Yuyv`], or the luma.
    first: &'a mut [u8],
    /// The chroma: none, U and V together, or U and V.
    chroma: [&'a mut [u8]; 2],
}

/// Some rows of a YUV picture of even size. All slices begin at the first of these rows.
struct Yuv<'a> {
    luma: (&'a [u8], usize),
    /// U and V together, or only U.
    chroma: (&'a [u8], usize),
    /// Empty if the other one has both.
    v: &'a [u8],
}

impl Converter {
    /// For cameras of `width` by `height`, which are rounded down to even numbers (at least 2),
    /// because the YUV formats cannot do otherwise.
    pub fn new(width: u32, height: u32, fit: Fit) -> Self {
        Self {
            width: even(width),
            height: even(height),
            fit,
            plan: None,
            scratch: Vec::new(),
        }
    }

    /// The size of the results.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Writes `frame` over the contents of `out`, without padding.
    ///
    /// Transparent pixels come out over black. The only errors are sizes too large for memory.
    pub fn convert(
        &mut self,
        frame: &VideoFrame,
        format: OutputFormat,
        out: &mut Vec<u8>,
    ) -> Result<(), VcamError> {
        let pixels = |width, height| width as usize * height as usize;
        let total =
            pixels(frame.width(), frame.height()).saturating_add(pixels(self.width, self.height));
        let threads = (total / PIXELS_PER_THREAD).clamp(1, max_threads());
        self.convert_with(frame, format, out, threads)
    }

    fn convert_with(
        &mut self,
        frame: &VideoFrame,
        format: OutputFormat,
        out: &mut Vec<u8>,
        threads: usize,
    ) -> Result<(), VcamError> {
        let source = (frame.width(), frame.height(), frame.format());
        let size = self.size();
        if (source.0, source.1) == size {
            self.plan = None;
        } else if self.plan.as_ref().is_none_or(|plan| plan.source != source) {
            self.plan = Some(Plan::new(source, size, self.fit));
        }
        let plan = self.plan.as_ref();
        // Every byte is overwritten below.
        out.resize(format.frame_len(self.width, self.height), 0);
        self.scratch.resize_with(threads, Scratch::default);
        let Some((own, others)) = self.scratch.split_first_mut() else {
            return Err(VcamError::Internal("no thread to convert with"));
        };

        let bands = Mutex::new(bands(out, format, size));
        let failure = Mutex::new(None);
        // Threads take the next band when they are done with one, so a thread that the system holds
        // up, or could not start, leaves its share to the others.
        let run = |scratch: &mut Scratch| {
            loop {
                // A statement of its own, because `while let` would hold the lock during the work.
                let Some(band) = lock(&bands).next() else {
                    return;
                };
                let result = match plan {
                    Some(plan) => plan.scale(frame, size, format, band, scratch),
                    None => copy(frame, format, band, &mut scratch.yuv),
                };
                if let Err(error) = result {
                    *lock(&failure) = Some(error);
                    return;
                }
            }
        };
        std::thread::scope(|scope| {
            let run = &run;
            for scratch in others {
                let thread = std::thread::Builder::new().name("deck-vcam-scale".to_owned());
                if let Err(error) = thread.spawn_scoped(scope, move || run(scratch)) {
                    log::debug!("cannot start a thread to scale with: {error}");
                    break;
                }
            }
            run(own);
        });
        let failure = failure.into_inner().unwrap_or_else(PoisonError::into_inner);
        failure.map_or(Ok(()), Err)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic in another thread goes on in this one anyway.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Half of the processors, to leave the others to whoever makes and reads the frames.
fn max_threads() -> usize {
    static THREADS: OnceLock<usize> = OnceLock::new();
    *THREADS.get_or_init(|| {
        let processors = std::thread::available_parallelism().map_or(1, NonZero::get);
        processors.div_ceil(2).min(MAX_THREADS)
    })
}

/// Divides a frame. All bands but the last one have [`BAND_ROWS`] rows.
fn bands(
    out: &mut [u8],
    format: OutputFormat,
    (width, height): (u32, u32),
) -> impl Iterator<Item = Band<'_>> {
    let (width, height) = (width as usize, height as usize);
    let (first, rest) = out.split_at_mut(format.stride(width as u32) * height);
    // Bytes per chroma row in each of the two.
    let chroma_stride = match format {
        OutputFormat::Yuyv => [0, 0],
        OutputFormat::Nv12 => [width, 0],
        OutputFormat::I420 => [width / 2, width / 2],
    };
    let (second, third) = rest.split_at_mut(chroma_stride[0] * height / 2);
    let mut chroma = [second, third].map(Some);
    first
        .chunks_mut(format.stride(width as u32) * BAND_ROWS)
        .enumerate()
        .map(move |(index, first)| {
            let start = index * BAND_ROWS;
            let rows = start..(start + BAND_ROWS).min(height);
            let chroma = [0, 1].map(|index| {
                let rest = chroma[index].take().unwrap_or_default();
                let (band, rest) = rest.split_at_mut(chroma_stride[index] * rows.len() / 2);
                chroma[index] = Some(rest);
                band
            });
            Band {
                rows,
                first,
                chroma,
            }
        })
}

/// Fills a band from a frame that has the size of the camera.
fn copy(
    frame: &VideoFrame,
    format: OutputFormat,
    band: Band<'_>,
    scratch: &mut Vec<u8>,
) -> Result<(), VcamError> {
    let from = band.rows.start;
    let plane = |index: usize, row: usize| {
        let stride = frame.plane(index).map_or(0, |plane| plane.stride);
        let data = frame.plane_data(index).unwrap_or_default();
        (data.get(row * stride..).unwrap_or_default(), stride)
    };
    if matches!(frame.format(), PixelFormat::Nv12 | PixelFormat::I420) {
        let yuv = Yuv {
            luma: plane(0, from),
            chroma: plane(1, from / 2),
            v: plane(2, from / 2).0,
        };
        yuv.pack(frame.width() as usize, format, band);
        return Ok(());
    }
    let stride = frame.stride();
    let rows = VideoFrame::new(
        frame.width(),
        band.rows.len() as u32,
        frame.format(),
        stride,
        frame.data().slice(from * stride..band.rows.end * stride),
        frame.pts(),
    )?;
    pack_rgb(&rows, format, band, scratch)
}

/// Fills a band from an RGB frame that has just its rows.
fn pack_rgb(
    rows: &VideoFrame,
    format: OutputFormat,
    band: Band<'_>,
    scratch: &mut Vec<u8>,
) -> Result<(), VcamError> {
    let planar = match format {
        OutputFormat::Nv12 => PixelFormat::Nv12,
        OutputFormat::Yuyv | OutputFormat::I420 => PixelFormat::I420,
    };
    rows.convert_into(planar, scratch)?;
    let size = (rows.width() as usize, rows.height() as usize);
    Yuv::packed(scratch, planar, size).pack(size.0, format, band);
    Ok(())
}

impl<'a> Yuv<'a> {
    /// All of an NV12 or I420 picture without padding.
    fn packed(data: &'a [u8], format: PixelFormat, (width, height): (usize, usize)) -> Self {
        let (luma, chroma) = data.split_at(width * height);
        let (stride, v) = match format {
            PixelFormat::I420 => (width / 2, &chroma[width / 2 * (height / 2)..]),
            _ => (width, &[][..]),
        };
        Self {
            luma: (luma, width),
            chroma: (chroma, stride),
            v,
        }
    }

    fn pack(&self, width: usize, format: OutputFormat, band: Band<'_>) {
        let interleaved = self.v.is_empty();
        let luma = |y: usize| &self.luma.0[y * self.luma.1..][..width];
        let first = |y: usize| {
            let len = if interleaved { width } else { width / 2 };
            &self.chroma.0[y * self.chroma.1..][..len]
        };
        let v = |y: usize| &self.v[y * self.chroma.1..][..width / 2];

        if format == OutputFormat::Yuyv {
            for (y, out) in band.first.chunks_exact_mut(width * 2).enumerate() {
                let pairs = luma(y).as_chunks::<2>().0.iter();
                let out = out.as_chunks_mut::<4>().0.iter_mut();
                // Programs that read YUYV mostly turn it into 4:2:0 again by averaging the chroma
                // of two rows. Repeating it for both gives them back exactly what was here.
                if interleaved {
                    let uv = first(y / 2).as_chunks::<2>().0;
                    for (([y0, y1], [u, v]), out) in pairs.zip(uv).zip(out) {
                        *out = [*y0, *u, *y1, *v];
                    }
                } else {
                    let uv = first(y / 2).iter().zip(v(y / 2));
                    for (([y0, y1], (u, v)), out) in pairs.zip(uv).zip(out) {
                        *out = [*y0, *u, *y1, *v];
                    }
                }
            }
            return;
        }

        for (y, out) in band.first.chunks_exact_mut(width).enumerate() {
            out.copy_from_slice(luma(y));
        }
        let [second, third] = band.chroma;
        if format == OutputFormat::Nv12 {
            for (y, out) in second.chunks_exact_mut(width).enumerate() {
                if interleaved {
                    out.copy_from_slice(first(y));
                } else {
                    let uv = first(y).iter().zip(v(y));
                    for (out, (u, v)) in out.as_chunks_mut::<2>().0.iter_mut().zip(uv) {
                        *out = [*u, *v];
                    }
                }
            }
        } else {
            let rows = second
                .chunks_exact_mut(width / 2)
                .zip(third.chunks_exact_mut(width / 2));
            for (y, (u_out, v_out)) in rows.enumerate() {
                if interleaved {
                    let uv = first(y).as_chunks::<2>().0;
                    for ((u_out, v_out), [u, v]) in u_out.iter_mut().zip(v_out).zip(uv) {
                        (*u_out, *v_out) = (*u, *v);
                    }
                } else {
                    u_out.copy_from_slice(first(y));
                    v_out.copy_from_slice(v(y));
                }
            }
        }
    }
}

impl Plan {
    fn new(source: (u32, u32, PixelFormat), target: (u32, u32), fit: Fit) -> Self {
        let (width, height) = (source.0 as usize, source.1 as usize);
        let placement = place((source.0, source.1), target, fit);
        let (columns, rows) = (placement.columns.len(), placement.rows.len());
        let (start, scale) = (placement.start, placement.scale);
        let luma = (
            Axis::new(width, columns, start.0, scale.0, Siting::Center),
            Axis::new(height, rows, start.1, scale.1, Siting::Center),
        );
        let chroma = matches!(source.2, PixelFormat::Nv12 | PixelFormat::I420).then(|| {
            let (width, height) = (width.div_ceil(2), height.div_ceil(2));
            (
                Axis::new(width, columns / 2, start.0 / 2.0, scale.0, Siting::Left),
                Axis::new(height, rows / 2, start.1 / 2.0, scale.1, Siting::Center),
            )
        });
        Self {
            source,
            placement,
            luma,
            chroma,
        }
    }

    /// Fills a band of a camera of size `target` from a frame of another size.
    fn scale(
        &self,
        frame: &VideoFrame,
        target: (u32, u32),
        output: OutputFormat,
        band: Band<'_>,
        scratch: &mut Scratch,
    ) -> Result<(), VcamError> {
        let Scratch { scaled, yuv, work } = scratch;
        let format = frame.format();
        let (width, height) = (target.0 as usize, band.rows.len());
        let stride = format.min_stride(target.0);
        scaled.resize(format.buffer_len(target.0, height as u32, stride)?, 0);
        let luma_len = stride * height;

        // The rows of the band that the picture covers, and which ones of the picture they are.
        let shown = &self.placement.rows;
        let covered = band.rows.start.clamp(shown.start, shown.end)
            ..band.rows.end.clamp(shown.start, shown.end);
        if covered.len() < height || self.placement.columns.len() < width {
            match format {
                PixelFormat::Bgra8 | PixelFormat::Rgba8 => {
                    scaled.as_chunks_mut().0.fill([0, 0, 0, 255]);
                }
                PixelFormat::Nv12 | PixelFormat::I420 => {
                    scaled[..luma_len].fill(16);
                    scaled[luma_len..].fill(128);
                }
            }
        }
        if !covered.is_empty() {
            let (column, row) = (
                self.placement.columns.start,
                covered.start - band.rows.start,
            );
            let rows = covered.start - shown.start..covered.end - shown.start;
            let half_rows = rows.start / 2..rows.end / 2;
            let plane = |index| frame.plane_data(index).unwrap_or_default();
            let source_stride = |index| frame.plane(index).map_or(0, |plane| plane.stride);
            let axes = (&self.luma.0, &self.luma.1);
            match (format, &self.chroma) {
                (PixelFormat::Bgra8 | PixelFormat::Rgba8, _) => {
                    let out = &mut scaled[row * stride + column * 4..];
                    scale_plane::<4>(plane(0), source_stride(0), axes, rows, out, stride, work);
                }
                (_, Some(chroma)) => {
                    let (luma, rest) = scaled.split_at_mut(luma_len);
                    let out = &mut luma[row * stride + column..];
                    scale_plane::<1>(plane(0), source_stride(0), axes, rows, out, stride, work);
                    let axes = (&chroma.0, &chroma.1);
                    let from = |index| (plane(index), source_stride(index));
                    if format == PixelFormat::Nv12 {
                        let out = &mut rest[row / 2 * stride + column..];
                        let (data, from) = from(1);
                        scale_plane::<2>(data, from, axes, half_rows, out, stride, work);
                    } else {
                        let half = stride / 2;
                        let (u, v) = rest.split_at_mut(half * (height / 2));
                        for (index, out) in [(1, u), (2, v)] {
                            let out = &mut out[row / 2 * half + column / 2..];
                            let (data, from) = from(index);
                            scale_plane::<1>(data, from, axes, half_rows.clone(), out, half, work);
                        }
                    }
                }
                // `Plan::new` makes chroma filters for every YUV format.
                (_, None) => return Err(VcamError::Internal("no chroma filters")),
            }
        }

        if self.chroma.is_some() {
            Yuv::packed(scaled, format, (width, height)).pack(width, output, band);
            return Ok(());
        }
        let data = Bytes::from(std::mem::take(scaled));
        let rows = VideoFrame::packed(target.0, height as u32, format, data, frame.pts())?;
        let result = pack_rgb(&rows, output, band, yuv);
        // Nothing else holds the data, so this takes the buffer back.
        let data = rows.data().clone();
        drop(rows);
        *scaled = Vec::from(data);
        result
    }
}

/// How a picture is placed in an output of another size, in luma pixels.
#[derive(Debug, Clone, PartialEq)]
struct Placement {
    /// Output columns and rows the picture covers. All bounds are even, so that they fall between
    /// chroma samples.
    columns: Range<usize>,
    rows: Range<usize>,
    /// Source pixels per output pixel.
    scale: (f64, f64),
    /// First source position shown.
    start: (f64, f64),
}

fn even(length: u32) -> u32 {
    (length & !1).max(2)
}

fn place(source: (u32, u32), target: (u32, u32), fit: Fit) -> Placement {
    let ratios = (
        f64::from(source.0) / f64::from(target.0),
        f64::from(source.1) / f64::from(target.1),
    );
    match fit {
        Fit::Stretch => Placement {
            columns: 0..target.0 as usize,
            rows: 0..target.1 as usize,
            scale: ratios,
            start: (0.0, 0.0),
        },
        Fit::Cover => {
            let scale = ratios.0.min(ratios.1);
            let cut =
                |source: u32, out: u32| (f64::from(source) - f64::from(out) * scale).max(0.0) / 2.0;
            Placement {
                columns: 0..target.0 as usize,
                rows: 0..target.1 as usize,
                scale: (scale, scale),
                start: (cut(source.0, target.0), cut(source.1, target.1)),
            }
        }
        Fit::Contain => {
            let scale = ratios.0.max(ratios.1);
            // The size and the bars in whole chroma samples.
            let span = |source: u32, out: u32| {
                let halves = (f64::from(source) / scale / 2.0).round() as u32;
                let len = (halves * 2).clamp(2, out);
                let from = (out - len) / 4 * 2;
                from as usize..(from + len) as usize
            };
            let (columns, rows) = (span(source.0, target.0), span(source.1, target.1));
            Placement {
                scale: (
                    f64::from(source.0) / columns.len() as f64,
                    f64::from(source.1) / rows.len() as f64,
                ),
                columns,
                rows,
                start: (0.0, 0.0),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const FORMATS: [PixelFormat; 4] = [
        PixelFormat::Bgra8,
        PixelFormat::Rgba8,
        PixelFormat::Nv12,
        PixelFormat::I420,
    ];

    /// BT.709 limited range (Y, U, V) of the primaries, as every table of color bars lists them.
    const COLORS: [([u8; 3], [u8; 3]); 6] = [
        ([255, 255, 255], [235, 128, 128]),
        ([0, 0, 0], [16, 128, 128]),
        ([255, 0, 0], [63, 102, 240]),
        ([0, 255, 0], [173, 42, 26]),
        ([0, 0, 255], [32, 240, 118]),
        ([128, 128, 128], [126, 128, 128]),
    ];

    fn solid(width: u32, height: u32, [r, g, b]: [u8; 3], format: PixelFormat) -> VideoFrame {
        let data = [r, g, b, 255].repeat((width * height) as usize);
        VideoFrame::packed(width, height, PixelFormat::Rgba8, data, Duration::ZERO)
            .unwrap()
            .convert_to(format)
            .unwrap()
    }

    fn convert(frame: &VideoFrame, size: (u32, u32), fit: Fit, format: OutputFormat) -> Vec<u8> {
        let mut out = vec![1, 2, 3];
        Converter::new(size.0, size.1, fit)
            .convert(frame, format, &mut out)
            .unwrap();
        assert_eq!(out.len(), format.frame_len(size.0, size.1));
        out
    }

    fn close(a: u8, b: u8) -> bool {
        a.abs_diff(b) <= 1
    }

    /// Y, U and V of a pixel.
    fn sample(data: &[u8], size: (u32, u32), format: OutputFormat, x: usize, y: usize) -> [u8; 3] {
        let (width, height) = (size.0 as usize, size.1 as usize);
        let luma = width * height;
        match format {
            OutputFormat::Yuyv => {
                let pair = &data[y * width * 2 + x / 2 * 4..][..4];
                [pair[x % 2 * 2], pair[1], pair[3]]
            }
            OutputFormat::Nv12 => {
                let at = luma + y / 2 * width + x / 2 * 2;
                [data[y * width + x], data[at], data[at + 1]]
            }
            OutputFormat::I420 => {
                let at = luma + y / 2 * (width / 2) + x / 2;
                [data[y * width + x], data[at], data[at + luma / 4]]
            }
        }
    }

    #[test]
    fn colors_match_the_bt709_tables_in_every_format_and_size() {
        for (rgb, yuv) in COLORS {
            for source in FORMATS {
                for size in [(64, 36), (32, 18), (100, 80)] {
                    for format in [OutputFormat::Yuyv, OutputFormat::Nv12, OutputFormat::I420] {
                        let frame = solid(64, 36, rgb, source);
                        let out = convert(&frame, size, Fit::Stretch, format);
                        for (x, y) in [(0, 0), (size.0 as usize - 1, size.1 as usize - 1), (9, 9)] {
                            let got = sample(&out, size, format, x, y);
                            assert!(
                                got.iter().zip(yuv).all(|(a, b)| close(*a, b)),
                                "{rgb:?} {source:?} {size:?} {format} at {x},{y}: {got:?}, not {yuv:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn yuyv_has_the_byte_order_of_the_v4l2_format() {
        // Y counts up; one chroma row above the other.
        let data = [
            [10, 11, 12, 13].as_slice(),
            &[20, 21, 22, 23],
            &[90, 91],
            &[200, 201],
        ]
        .concat();
        let frame = VideoFrame::packed(4, 2, PixelFormat::I420, data, Duration::ZERO).unwrap();
        let expected = [
            10, 90, 11, 200, 12, 91, 13, 201, //
            20, 90, 21, 200, 22, 91, 23, 201,
        ];
        assert_eq!(
            convert(&frame, (4, 2), Fit::Contain, OutputFormat::Yuyv),
            expected
        );
        let nv12 = frame.convert_to(PixelFormat::Nv12).unwrap();
        assert_eq!(
            convert(&nv12, (4, 2), Fit::Contain, OutputFormat::Yuyv),
            expected
        );
    }

    #[test]
    fn contain_adds_black_bars() {
        for source in FORMATS {
            // 4:3 on 16:9 leaves 80 of 640 columns on each side.
            let frame = solid(320, 240, [255, 255, 255], source);
            let size = (640, 360);
            let out = convert(&frame, size, Fit::Contain, OutputFormat::Nv12);
            let at = |x, y| sample(&out, size, OutputFormat::Nv12, x, y);
            for (x, y) in [(0, 0), (79, 180), (560, 359), (639, 0)] {
                assert_eq!(at(x, y), [16, 128, 128], "{source:?} {x},{y}");
            }
            for (x, y) in [(80, 0), (559, 359), (320, 180)] {
                assert!(close(at(x, y)[0], 235), "{source:?} {x},{y}");
            }
        }
    }

    #[test]
    fn cover_cuts_and_stretch_distorts() {
        // Left third red, middle green, right blue, 3:1.
        let row = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]
            .map(|pixel: [u8; 4]| pixel.repeat(40))
            .concat();
        let frame = VideoFrame::packed(120, 40, PixelFormat::Rgba8, row.repeat(40), Duration::ZERO)
            .unwrap();
        let size = (80, 80);
        let green = [173, 42, 26];
        let cover = convert(&frame, size, Fit::Cover, OutputFormat::I420);
        for x in [6, 40, 73] {
            assert_eq!(sample(&cover, size, OutputFormat::I420, x, 40), green);
        }
        let stretch = convert(&frame, size, Fit::Stretch, OutputFormat::I420);
        assert_eq!(sample(&stretch, size, OutputFormat::I420, 6, 40)[0], 63);
        assert_eq!(sample(&stretch, size, OutputFormat::I420, 40, 40), green);
        assert_eq!(sample(&stretch, size, OutputFormat::I420, 73, 40)[0], 32);
    }

    #[test]
    fn scaling_before_and_after_conversion_agree() {
        // A smooth picture, so that the order only matters by rounding.
        let (width, height) = (96u32, 54u32);
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                data.extend([(x * 2) as u8, (y * 4) as u8, ((x + y) % 150) as u8 / 2, 255]);
            }
        }
        let rgb =
            VideoFrame::packed(width, height, PixelFormat::Bgra8, data, Duration::ZERO).unwrap();
        for size in [(192, 108), (48, 26), (640, 360)] {
            let a = convert(&rgb, size, Fit::Stretch, OutputFormat::I420);
            for format in [PixelFormat::I420, PixelFormat::Nv12] {
                let yuv = rgb.convert_to(format).unwrap();
                let b = convert(&yuv, size, Fit::Stretch, OutputFormat::I420);
                let mean = a
                    .iter()
                    .zip(&b)
                    .map(|(a, b)| u64::from(a.abs_diff(*b)))
                    .sum::<u64>() as f64
                    / a.len() as f64;
                assert!(mean < 1.0, "{size:?} {format:?}: {mean}");
            }
        }
    }

    #[test]
    fn odd_sizes_strides_and_extremes_work() {
        for format in FORMATS {
            let stride = format.min_stride(33) + 10;
            let len = format.buffer_len(33, 17, stride).unwrap();
            let frame =
                VideoFrame::new(33, 17, format, stride, vec![100; len], Duration::ZERO).unwrap();
            for size in [(2, 2), (33, 17), (1280, 720)] {
                let mut converter = Converter::new(size.0, size.1, Fit::Contain);
                let (width, height) = converter.size();
                assert_eq!((width % 2, height % 2), (0, 0));
                let mut out = Vec::new();
                for output in [OutputFormat::Yuyv, OutputFormat::Nv12, OutputFormat::I420] {
                    converter.convert(&frame, output, &mut out).unwrap();
                    assert_eq!(out.len(), output.frame_len(width, height));
                }
            }
            let tiny = VideoFrame::packed(1, 1, format, vec![50; 4], Duration::ZERO).unwrap();
            convert(&tiny, (640, 360), Fit::Cover, OutputFormat::Yuyv);
        }
    }

    #[test]
    fn one_converter_follows_changing_sources() {
        let mut converter = Converter::new(64, 64, Fit::Contain);
        let mut out = Vec::new();
        for (width, height, format) in [
            (128, 64, PixelFormat::Bgra8),
            (64, 128, PixelFormat::Nv12),
            (64, 64, PixelFormat::I420),
            (128, 64, PixelFormat::Bgra8),
        ] {
            let frame = solid(width, height, [255, 0, 0], format);
            converter
                .convert(&frame, OutputFormat::Yuyv, &mut out)
                .unwrap();
            let fresh = convert(&frame, (64, 64), Fit::Contain, OutputFormat::Yuyv);
            assert_eq!(out, fresh, "{width}x{height} {format:?}");
        }
    }

    #[test]
    fn bands_and_threads_leave_no_trace() {
        // Noise, so that a wrong row anywhere shows.
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        let data: Vec<u8> = (0..500 * 402 * 4).map(|_| noise()).collect();
        let rgb = VideoFrame::packed(500, 402, PixelFormat::Bgra8, data, Duration::ZERO).unwrap();
        for source in FORMATS {
            let frame = rgb.convert_to(source).unwrap();
            // The same size, bars at the top and bottom, bars at the sides, and more rows than one.
            for size in [(500, 402), (200, 300), (400, 130), (640, 516)] {
                let direct = (size == (500, 402)).then(|| match source {
                    PixelFormat::I420 => frame.clone(),
                    _ => frame.convert_to(PixelFormat::I420).unwrap(),
                });
                for format in [OutputFormat::Yuyv, OutputFormat::Nv12, OutputFormat::I420] {
                    let mut converter = Converter::new(size.0, size.1, Fit::Contain);
                    let (mut one, mut many) = (Vec::new(), vec![7; 9]);
                    converter.convert_with(&frame, format, &mut one, 1).unwrap();
                    converter
                        .convert_with(&frame, format, &mut many, 5)
                        .unwrap();
                    assert!(one == many, "{source:?} {size:?} {format}");
                    if let Some(direct) = &direct
                        && format == OutputFormat::I420
                    {
                        assert!(one == direct.data()[..], "{source:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn scaled_rows_are_the_same_across_band_borders() {
        // A vertical ramp: brightness only grows from row to row, also from band to band.
        let data: Vec<u8> = (0..720u32)
            .flat_map(|y| [(y * 255 / 719) as u8; 32 * 4])
            .collect();
        let frame = VideoFrame::packed(32, 720, PixelFormat::Rgba8, data, Duration::ZERO).unwrap();
        for height in [360, 720, 1080] {
            let out = convert(&frame, (16, height), Fit::Stretch, OutputFormat::Nv12);
            let column: Vec<u8> = out
                .chunks(16)
                .take(height as usize)
                .map(|row| row[8])
                .collect();
            assert!(column.is_sorted(), "{height}");
            for (y, value) in column.iter().enumerate() {
                let expected = 16.0 + 219.0 * (y as f64 + 0.5) / f64::from(height);
                assert!((f64::from(*value) - expected).abs() < 2.0, "{height} {y}");
            }
        }
    }
}
