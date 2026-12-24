//! From any [`VideoFrame`] to the format and size a camera has negotiated.

use crate::VcamError;
use crate::scale::{Axis, Siting, Work, scale_plane};
use deck_core::bytes::Bytes;
use deck_core::media::{PixelFormat, VideoFrame};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::Range;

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

/// Turns frames of any size and format into frames of one size.
///
/// Keeps its filters and buffers between frames, so use one per camera. A frame that already has the
/// right size only changes format.
#[derive(Debug)]
pub struct Converter {
    width: u32,
    height: u32,
    fit: Fit,
    plan: Option<Plan>,
    /// The buffer of the last scaled frame, to be used again.
    spare: Bytes,
    planar: Vec<u8>,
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

impl Converter {
    /// For cameras of `width` by `height`, which are rounded down to even numbers (at least 2),
    /// because the YUV formats cannot do otherwise.
    pub fn new(width: u32, height: u32, fit: Fit) -> Self {
        Self {
            width: even(width),
            height: even(height),
            fit,
            plan: None,
            spare: Bytes::new(),
            planar: Vec::new(),
            work: Work::default(),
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
        if (frame.width(), frame.height()) == self.size() {
            return self.pack(frame, format, out);
        }
        let scaled = self.scale(frame)?;
        self.pack(&scaled, format, out)?;
        self.spare = scaled.data().clone();
        Ok(())
    }

    fn pack(
        &mut self,
        frame: &VideoFrame,
        format: OutputFormat,
        out: &mut Vec<u8>,
    ) -> Result<(), VcamError> {
        let format = match format {
            OutputFormat::Nv12 => PixelFormat::Nv12,
            OutputFormat::I420 => PixelFormat::I420,
            OutputFormat::Yuyv => {
                // Programs that read YUYV mostly turn it into 4:2:0 again by averaging the chroma
                // of two rows. Repeating it for both gives them back exactly what was here.
                if matches!(frame.format(), PixelFormat::Nv12 | PixelFormat::I420) {
                    pack_yuyv(frame, out);
                } else {
                    frame.convert_into(PixelFormat::I420, &mut self.planar)?;
                    let data = Bytes::from(std::mem::take(&mut self.planar));
                    let planar = VideoFrame::packed(
                        frame.width(),
                        frame.height(),
                        PixelFormat::I420,
                        data,
                        frame.pts(),
                    )?;
                    pack_yuyv(&planar, out);
                    // Nothing else holds the data, so this takes the buffer back.
                    self.planar = Vec::from(planar.data().clone());
                }
                return Ok(());
            }
        };
        frame.convert_into(format, out)?;
        Ok(())
    }

    /// The frame at the size of the camera, in the format it had.
    fn scale(&mut self, frame: &VideoFrame) -> Result<VideoFrame, VcamError> {
        let source = (frame.width(), frame.height(), frame.format());
        if self.plan.as_ref().is_none_or(|plan| plan.source != source) {
            self.plan = Some(Plan::new(source, self.size(), self.fit));
        }
        let format = frame.format();
        let stride = format.min_stride(self.width);
        let len = format.buffer_len(self.width, self.height, stride)?;
        let mut data = Vec::from(std::mem::take(&mut self.spare));
        data.resize(len, 0);

        // Always there: made above.
        let Some(plan) = &self.plan else {
            return Err(VcamError::Internal("no scaling plan"));
        };
        let bars = plan.placement.columns != (0..self.width as usize)
            || plan.placement.rows != (0..self.height as usize);
        let luma_len = stride * self.height as usize;
        if bars {
            match format {
                PixelFormat::Bgra8 | PixelFormat::Rgba8 => {
                    data.as_chunks_mut().0.fill([0, 0, 0, 255]);
                }
                PixelFormat::Nv12 | PixelFormat::I420 => {
                    data[..luma_len].fill(16);
                    data[luma_len..].fill(128);
                }
            }
        }

        let (columns, rows) = (plan.placement.columns.start, plan.placement.rows.start);
        let plane = |index| frame.plane_data(index).unwrap_or_default();
        let source_stride = |index| frame.plane(index).map_or(0, |plane| plane.stride);
        let axes = (&plan.luma.0, &plan.luma.1);
        let work = &mut self.work;
        match (format, &plan.chroma) {
            (PixelFormat::Bgra8 | PixelFormat::Rgba8, _) => {
                let out = &mut data[rows * stride + columns * 4..];
                scale_plane::<4>(plane(0), source_stride(0), axes, out, stride, work);
            }
            (_, Some(chroma)) => {
                let (luma, rest) = data.split_at_mut(luma_len);
                let out = &mut luma[rows * stride + columns..];
                scale_plane::<1>(plane(0), source_stride(0), axes, out, stride, work);
                let axes = (&chroma.0, &chroma.1);
                if format == PixelFormat::Nv12 {
                    let out = &mut rest[rows / 2 * stride + columns..];
                    scale_plane::<2>(plane(1), source_stride(1), axes, out, stride, work);
                } else {
                    let half = stride / 2;
                    let (u, v) = rest.split_at_mut(half * (self.height as usize / 2));
                    for (index, out) in [(1, u), (2, v)] {
                        let out = &mut out[rows / 2 * half + columns / 2..];
                        scale_plane::<1>(plane(index), source_stride(index), axes, out, half, work);
                    }
                }
            }
            // `Plan::new` makes chroma filters for every YUV format.
            (_, None) => return Err(VcamError::Internal("no chroma filters")),
        }
        Ok(VideoFrame::packed(
            self.width,
            self.height,
            format,
            data,
            frame.pts(),
        )?)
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

/// Packs an NV12 or I420 frame of even size.
fn pack_yuyv(frame: &VideoFrame, out: &mut Vec<u8>) {
    let width = frame.width() as usize;
    // Every byte is overwritten below.
    out.resize(width * 2 * frame.height() as usize, 0);
    let chroma = |index| frame.plane_data(index).unwrap_or_default();
    let stride = frame.plane(1).map_or(0, |plane| plane.stride);
    let (first, second) = (chroma(1), chroma(2));
    for (y, (luma, out)) in frame
        .rows(0)
        .zip(out.chunks_exact_mut(width * 2))
        .enumerate()
    {
        let from = y / 2 * stride;
        let pairs = luma.as_chunks::<2>().0.iter();
        let out = out.as_chunks_mut::<4>().0.iter_mut();
        if frame.format() == PixelFormat::Nv12 {
            let uv = first[from..].as_chunks::<2>().0;
            for (([y0, y1], [u, v]), out) in pairs.zip(uv).zip(out) {
                *out = [*y0, *u, *y1, *v];
            }
        } else {
            let uv = first[from..].iter().zip(&second[from..]);
            for (([y0, y1], (u, v)), out) in pairs.zip(uv).zip(out) {
                *out = [*y0, *u, *y1, *v];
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
}
