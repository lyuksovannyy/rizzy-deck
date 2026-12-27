//! Sources that need no OS: image files, a single color, and a test pattern.

use crate::convert::{Layout, Orientation, RawImage, to_bgra};
use crate::error::CaptureError;
use crate::source::{CaptureOptions, FrameRate, Size};
use crate::stream::{Backend, CaptureStream, Sink, spawn};
use deck_core::color::Rgb;
use deck_core::media::{MediaClock, premultiply_alpha};
use std::io::Cursor;
use std::path::Path;
use std::time::{Duration, Instant};
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// Pictures larger than this in either direction are refused rather than decoded.
const MAX_SIDE: u32 = 16384;

fn check_size(size: Size) -> Result<(), CaptureError> {
    if size.pixels() == 0 || size.width > MAX_SIDE || size.height > MAX_SIDE {
        return Err(CaptureError::Invalid(format!(
            "a picture of {size} is empty or too large"
        )));
    }
    Ok(())
}

/// A picture file as one frame.
pub(crate) fn open_image(
    path: &Path,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let path = path.to_owned();
    still(options, move |sink| {
        let (size, mut pixels, format) = load_image(&path)?;
        sink.describe(format, size);
        sink.draw(size, MediaClock::now(), |out| {
            std::mem::swap(out, &mut pixels);
            Ok(())
        })
    })
}

/// A single color as one frame.
pub(crate) fn open_color(
    color: Rgb,
    alpha: u8,
    size: Size,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    check_size(size)?;
    still(options, move |sink| {
        sink.describe("solid color", size);
        let mut pixel = [color.b, color.g, color.r, alpha];
        premultiply_alpha(&mut pixel);
        sink.draw(size, MediaClock::now(), |out| {
            out.clear();
            out.reserve(size.pixels() as usize * 4);
            for _ in 0..size.pixels() {
                out.extend_from_slice(&pixel);
            }
            Ok(())
        })
    })
}

fn still(
    options: &CaptureOptions,
    make: impl FnOnce(&Sink) -> Result<deck_core::media::VideoFrame, CaptureError> + Send + 'static,
) -> Result<CaptureStream, CaptureError> {
    spawn(Backend::Generator, options, move |sink, stop| {
        let frame = make(sink)?;
        sink.deliver(frame);
        sink.ready();
        stop.wait_forever();
        Ok(())
    })
}

/// The test pattern at the requested frame rate.
pub(crate) fn open_test_pattern(
    size: Size,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    check_size(size)?;
    let rate = options.frame_rate;
    spawn(Backend::Generator, options, move |sink, stop| {
        sink.describe(format!("test pattern {rate}"), size);
        sink.ready();
        let start = Instant::now();
        let mut number = 0u64;
        loop {
            let due = start + time_of(number, rate);
            if stop.wait_until(due) {
                return Ok(());
            }
            let frame = sink.draw(size, MediaClock::at(due), |out| {
                draw_test_pattern(size, number, rate, out);
                Ok(())
            })?;
            sink.deliver(frame);
            // After a stall, go on with the frame that is due now; the counter shows the gap.
            let elapsed = start.elapsed().as_secs_f64() * rate.fps();
            number = (number + 1).max(elapsed as u64);
        }
    })
}

fn time_of(number: u64, rate: FrameRate) -> Duration {
    Duration::from_secs_f64(number as f64 / rate.fps())
}

/// The seven bars of the usual pattern at 75 %, as BGRA.
const BARS: [[u8; 4]; 7] = [
    [191, 191, 191, 255],
    [0, 191, 191, 255],
    [191, 191, 0, 255],
    [0, 191, 0, 255],
    [191, 0, 191, 255],
    [0, 0, 191, 255],
    [191, 0, 0, 255],
];

/// Digits and a colon, five columns by seven rows, the leftmost column in bit 4.
const GLYPHS: [[u8; 7]; 11] = [
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
    [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
    [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
];

/// Draws frame `number`: color bars, a white block that crosses the picture every two seconds, and
/// the running time and frame number in the middle.
fn draw_test_pattern(size: Size, number: u64, rate: FrameRate, out: &mut Vec<u8>) {
    let (width, height) = (size.width as usize, size.height as usize);
    out.resize(width * height * 4, 0);
    let mut canvas = Canvas {
        pixels: out.as_chunks_mut::<4>().0,
        width,
        height,
    };
    for (index, bar) in BARS.iter().enumerate() {
        let x = width * index / BARS.len();
        let end = width * (index + 1) / BARS.len();
        canvas.fill(x, 0, end - x, height, *bar);
    }

    let block = (width.min(height) / 8).max(1);
    let seconds = number as f64 / rate.fps();
    let phase = (seconds / 2.0).fract();
    let x = (phase * width as f64) as usize;
    canvas.fill(x, height - block, block, block, [255; 4]);

    let whole = seconds as u64;
    let text = format!("{:02}:{:02}:{number:06}", whole / 60, whole % 60);
    // Six columns per glyph; two thirds of the width.
    let cell = (width * 2 / 3 / (text.len() * 6)).max(1);
    let (text_width, text_height) = (text.len() * 6 * cell, 7 * cell);
    let left = width.saturating_sub(text_width) / 2;
    let top = height.saturating_sub(text_height) / 2;
    canvas.fill(
        left.saturating_sub(cell),
        top.saturating_sub(cell),
        text_width + cell,
        text_height + 2 * cell,
        [0, 0, 0, 255],
    );
    for (index, character) in text.bytes().enumerate() {
        let glyph = GLYPHS[usize::from(character - b'0').min(10)];
        for (row, bits) in glyph.iter().enumerate() {
            for column in (0..5).filter(|column| bits >> (4 - column) & 1 == 1) {
                let x = left + (index * 6 + column) * cell;
                canvas.fill(x, top + row * cell, cell, cell, [255; 4]);
            }
        }
    }
}

struct Canvas<'a> {
    pixels: &'a mut [[u8; 4]],
    width: usize,
    height: usize,
}

impl Canvas<'_> {
    /// Fills a rectangle, clipped to the picture.
    fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, color: [u8; 4]) {
        let x = x.min(self.width);
        let end = (x + width).min(self.width);
        for row in y..(y + height).min(self.height) {
            self.pixels[row * self.width + x..row * self.width + end].fill(color);
        }
    }
}

/// Reads a PNG or JPEG file, recognized by its contents, as premultiplied BGRA.
fn load_image(path: &Path) -> Result<(Size, Vec<u8>, &'static str), CaptureError> {
    let bytes = std::fs::read(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            CaptureError::NotFound(format!("the image {}", path.display()))
        }
        _ => CaptureError::Image {
            path: path.to_owned(),
            reason: error.to_string(),
        },
    })?;
    decode_image(&bytes).map_err(|reason| CaptureError::Image {
        path: path.to_owned(),
        reason,
    })
}

/// Whether these are the contents of a file that [`decode_image`] is for.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn is_image(bytes: &[u8]) -> bool {
    is_png(bytes) || is_jpeg(bytes)
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG")
}

fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8])
}

/// The picture in the contents of a PNG or JPEG file as premultiplied BGRA, and which of the two it is.
pub(crate) fn decode_image(bytes: &[u8]) -> Result<(Size, Vec<u8>, &'static str), String> {
    if is_png(bytes) {
        decode_png(bytes).map(|(size, pixels)| (size, pixels, "PNG"))
    } else if is_jpeg(bytes) {
        decode_jpeg(bytes).map(|(size, pixels)| (size, pixels, "JPEG"))
    } else {
        Err("it is neither PNG nor JPEG".into())
    }
}

fn decode_png(bytes: &[u8]) -> Result<(Size, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    // Palettes and low bit depths to 8 bits per channel, transparency to an alpha channel.
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
    let size = Size::new(reader.info().width, reader.info().height);
    check_size(size).map_err(|error| error.to_string())?;
    let len = reader
        .output_buffer_size()
        .ok_or("it is too large for memory")?;
    let mut data = vec![0; len];
    let info = reader
        .next_frame(&mut data)
        .map_err(|error| error.to_string())?;
    data.truncate(info.buffer_size());
    let mut pixels = Vec::new();
    match info.color_type {
        png::ColorType::Rgba => {
            premultiply_alpha(&mut data);
            convert(&data, size, Layout::Rgba, &mut pixels)?;
        }
        png::ColorType::Rgb => convert(&data, size, Layout::Rgb, &mut pixels)?,
        png::ColorType::Grayscale => convert(&data, size, Layout::Gray, &mut pixels)?,
        png::ColorType::GrayscaleAlpha => {
            for [gray, alpha] in data.as_chunks::<2>().0 {
                pixels.extend_from_slice(&[*gray, *gray, *gray, *alpha]);
            }
            premultiply_alpha(&mut pixels);
        }
        // The transformation above turns palettes into RGB.
        png::ColorType::Indexed => return Err("its palette is damaged".into()),
    }
    Ok((size, pixels))
}

fn convert(data: &[u8], size: Size, layout: Layout, out: &mut Vec<u8>) -> Result<(), String> {
    to_bgra(&RawImage::packed(data, size, layout), None, out)
        .map(drop)
        .map_err(|error| error.to_string())
}

/// Decodes a JPEG file and turns it upright as its EXIF data says.
fn decode_jpeg(bytes: &[u8]) -> Result<(Size, Vec<u8>), String> {
    let mut pixels = Vec::new();
    let (size, exif) = decode_jpeg_into(bytes, &mut pixels)?;
    let orientation = exif.as_deref().map(exif_orientation).unwrap_or_default();
    let size = orientation.undo(&mut pixels, size);
    Ok((size, pixels))
}

/// Decodes one JPEG picture, as in a file or an MJPEG stream, to BGRA. The EXIF block comes along
/// if there is one.
pub(crate) fn decode_jpeg_into(
    bytes: &[u8],
    out: &mut Vec<u8>,
) -> Result<(Size, Option<Vec<u8>>), String> {
    let options = DecoderOptions::new_fast()
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize)
        .jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder
        .decode_headers()
        .map_err(|error| format!("{error:?}"))?;
    let info = decoder.info().ok_or("it has no header")?;
    // The decoder turns gray pictures and those with printing colors into RGBA only.
    let as_rgba = matches!(
        decoder.input_colorspace(),
        Some(ColorSpace::Luma | ColorSpace::CMYK | ColorSpace::YCCK)
    );
    if as_rgba {
        decoder.set_options(options.jpeg_set_out_colorspace(ColorSpace::RGBA));
    }
    let len = decoder.output_buffer_size().ok_or("it has no size")?;
    out.resize(len, 0);
    decoder
        .decode_into(out)
        .map_err(|error| format!("{error:?}"))?;
    let size = Size::new(u32::from(info.width), u32::from(info.height));
    if len as u64 != size.pixels() * 4 {
        return Err("its colors are of an unknown kind".into());
    }
    if as_rgba {
        for [r, _, b, _] in out.as_chunks_mut::<4>().0 {
            std::mem::swap(r, b);
        }
    }
    let exif = decoder.exif().cloned();
    Ok((size, exif))
}

/// The orientation tag of an EXIF block; upright if there is none or it makes no sense.
fn exif_orientation(exif: &[u8]) -> Orientation {
    let tag = || {
        let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
        let big = match tiff.get(..2)? {
            b"MM" => true,
            b"II" => false,
            _ => return None,
        };
        let u16_at = |at: usize| {
            let bytes = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
            Some(if big {
                u16::from_be_bytes(bytes)
            } else {
                u16::from_le_bytes(bytes)
            })
        };
        let (first, second) = (u16_at(4)?, u16_at(6)?);
        let directory = if big {
            usize::from(first) << 16 | usize::from(second)
        } else {
            usize::from(second) << 16 | usize::from(first)
        };
        (0..usize::from(u16_at(directory)?))
            .map(|index| directory + 2 + index * 12)
            .find(|entry| u16_at(*entry) == Some(0x0112))
            .and_then(|entry| u16_at(entry + 8))
    };
    // The tag names the turn that makes the picture upright; `Orientation` the one to undo.
    let (quarter_turns, flipped) = match tag() {
        Some(2) => (0, true),
        Some(3) => (2, false),
        Some(4) => (2, true),
        Some(5) => (1, true),
        Some(6) => (1, false),
        Some(7) => (3, true),
        Some(8) => (3, false),
        _ => (0, false),
    };
    Orientation {
        quarter_turns,
        flipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const WAIT: Duration = Duration::from_secs(10);

    fn write_png(
        directory: &Path,
        name: &str,
        color: png::ColorType,
        depth: png::BitDepth,
        data: &[u8],
        (width, height): (u32, u32),
        palette: Option<(&[u8], &[u8])>,
    ) -> PathBuf {
        let path = directory.join(name);
        let mut encoder = png::Encoder::new(std::fs::File::create(&path).unwrap(), width, height);
        encoder.set_color(color);
        encoder.set_depth(depth);
        if let Some((colors, alpha)) = palette {
            encoder.set_palette(colors);
            encoder.set_trns(alpha);
        }
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(data).unwrap();
        path
    }

    #[test]
    fn png_files_of_every_kind_become_premultiplied_bgra() {
        use png::{BitDepth, ColorType};
        let dir = tempfile::tempdir().unwrap();
        let cases: [(_, _, &[u8], [u8; 4], _); 6] = [
            (
                ColorType::Rgba,
                BitDepth::Eight,
                &[255, 0, 51, 128],
                [26, 0, 128, 128],
                None,
            ),
            (
                ColorType::Rgb,
                BitDepth::Eight,
                &[1, 2, 3],
                [3, 2, 1, 255],
                None,
            ),
            (ColorType::Grayscale, BitDepth::One, &[0x80], [255; 4], None),
            (
                ColorType::GrayscaleAlpha,
                BitDepth::Eight,
                &[255, 51],
                [51; 4],
                None,
            ),
            (
                ColorType::Rgb,
                BitDepth::Sixteen,
                &[9, 0, 8, 0, 7, 0],
                [7, 8, 9, 255],
                None,
            ),
            (
                ColorType::Indexed,
                BitDepth::Eight,
                &[1],
                [0, 0, 51, 51],
                Some((&[0u8, 0, 0, 255, 0, 0][..], &[255u8, 51][..])),
            ),
        ];
        for (index, (color, depth, data, expected, palette)) in cases.into_iter().enumerate() {
            let name = format!("{index}.png");
            let path = write_png(dir.path(), &name, color, depth, data, (1, 1), palette);
            let stream = open_image(&path, &CaptureOptions::default()).unwrap();
            let frame = stream.next_frame(WAIT).unwrap();
            assert_eq!(frame.data()[..], expected, "{color:?} {depth:?}");
        }
    }

    #[test]
    fn still_pictures_send_one_scaled_frame_and_stay_open() {
        let dir = tempfile::tempdir().unwrap();
        let data = [10, 20, 30].repeat(40 * 20);
        let kind = (png::ColorType::Rgb, png::BitDepth::Eight);
        let path = write_png(dir.path(), "a.png", kind.0, kind.1, &data, (40, 20), None);
        let options = CaptureOptions {
            max_size: Some(Size::new(10, 10)),
            ..CaptureOptions::default()
        };
        let stream = open_image(&path, &options).unwrap();
        let frame = stream.next_frame(WAIT).unwrap();
        assert_eq!((frame.width(), frame.height()), (10, 5));
        assert!(frame.data().chunks(4).all(|p| p == [30, 20, 10, 255]));
        assert!(stream.next_frame(Duration::from_millis(50)).is_err());
        assert!(stream.is_running());
        assert_eq!(stream.info().source_size, Some(Size::new(40, 20)));
    }

    /// A 16x8 JPEG whose left half is red and right half blue, made with ffmpeg.
    const JPEG: &[u8] = include_bytes!("../tests/red-blue.jpg");

    #[test]
    fn jpeg_files_and_their_orientation() {
        let near = |pixel: &[u8], bgra: [u8; 4]| {
            assert!(
                pixel.iter().zip(bgra).all(|(a, b)| a.abs_diff(b) < 24),
                "{pixel:?} is not {bgra:?}"
            );
        };
        let (red, blue) = ([0, 0, 255, 255], [255, 0, 0, 255]);
        let (size, pixels) = decode_jpeg(JPEG).unwrap();
        assert_eq!(size, Size::new(16, 8));
        near(&pixels[..4], red);
        near(&pixels[60..64], blue);

        // Tag 6: the camera was turned, the picture must be rotated clockwise. Left becomes top.
        let mut exif = b"\xFF\xE1\x00\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        exif.splice(0..0, [0xFF, 0xD8]);
        exif.extend(&JPEG[2..]);
        let (size, pixels) = decode_jpeg(&exif).unwrap();
        assert_eq!(size, Size::new(8, 16));
        near(&pixels[..4], red);
        near(&pixels[28..32], red);
        near(&pixels[pixels.len() - 4..], blue);
    }

    #[test]
    fn gray_and_cmyk_jpeg_files() {
        let files: [(&[u8], [[u8; 4]; 2]); 3] = [
            // Black and light gray.
            (
                include_bytes!("../tests/gray.jpg"),
                [[0, 0, 0, 255], [200, 200, 200, 255]],
            ),
            // Inverted, as all programs write it. The colors are what ImageMagick reads.
            (
                include_bytes!("../tests/cmyk.jpg"),
                [[84, 237, 61, 255], [142, 20, 142, 255]],
            ),
            // Red and blue.
            (
                include_bytes!("../tests/ycck.jpg"),
                [[0, 0, 255, 255], [255, 0, 0, 255]],
            ),
        ];
        for (index, (file, [left, right])) in files.into_iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("a.jpg");
            std::fs::write(&path, file).unwrap();
            let stream = open_image(&path, &CaptureOptions::default()).unwrap();
            let frame = stream.next_frame(WAIT).unwrap();
            assert_eq!((frame.width(), frame.height()), (17, 8));
            for (x, color) in [(0, left), (16, right)] {
                let pixel = &frame.data()[x * 4..x * 4 + 4];
                let near = pixel.iter().zip(color).all(|(a, b)| a.abs_diff(b) < 24);
                assert!(near, "file {index}, column {x}: {pixel:?} is not {color:?}");
            }
        }
    }

    #[test]
    fn exif_orientations() {
        let block = |value: u8| {
            let mut exif = b"II*\0\x08\0\0\0\x02\0".to_vec();
            exif.extend([0x0F, 0x01, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
            exif.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, value, 0, 0, 0]);
            exif
        };
        let get = |value| {
            let found = exif_orientation(&block(value));
            (found.quarter_turns, found.flipped)
        };
        assert_eq!(get(1), (0, false));
        assert_eq!(get(8), (3, false));
        assert_eq!(get(77), (0, false));
        for damaged in [&b""[..], b"MM", b"II*\0\xFF\xFF\xFF\xFF", &block(6)[..20]] {
            assert_eq!(exif_orientation(damaged), Orientation::default());
        }
        // Every tag, on a picture 1 2 / 3 4 / 5 6, against the definition of the standard.
        for (tag, upright, size) in [
            (2, [2, 1, 4, 3, 6, 5], Size::new(2, 3)),
            (3, [6, 5, 4, 3, 2, 1], Size::new(2, 3)),
            (4, [5, 6, 3, 4, 1, 2], Size::new(2, 3)),
            (5, [1, 3, 5, 2, 4, 6], Size::new(3, 2)),
            (6, [5, 3, 1, 6, 4, 2], Size::new(3, 2)),
            (7, [6, 4, 2, 5, 3, 1], Size::new(3, 2)),
            (8, [2, 4, 6, 1, 3, 5], Size::new(3, 2)),
        ] {
            let mut pixels: Vec<u8> = (1..=6).flat_map(|v| [v; 4]).collect();
            let turned = exif_orientation(&block(tag)).undo(&mut pixels, Size::new(2, 3));
            let values: Vec<u8> = pixels.chunks(4).map(|p| p[0]).collect();
            assert_eq!((turned, &values[..]), (size, &upright[..]), "tag {tag}");
        }
    }

    #[test]
    fn unreadable_images_say_why() {
        let dir = tempfile::tempdir().unwrap();
        let open = |name: &str| open_image(&dir.path().join(name), &CaptureOptions::default());
        assert!(matches!(open("no.png"), Err(CaptureError::NotFound(_))));
        for (name, contents) in [
            ("text.png", &b"hello"[..]),
            ("cut.png", b"\x89PNG\r\n\x1a\n\0\0"),
            ("cut.jpg", &JPEG[..60]),
        ] {
            std::fs::write(dir.path().join(name), contents).unwrap();
            assert!(
                matches!(open(name), Err(CaptureError::Image { .. })),
                "{name}"
            );
        }
    }

    #[test]
    fn colors_are_premultiplied() {
        let options = CaptureOptions::default();
        let stream = open_color(Rgb::new(255, 0, 100), 51, Size::new(3, 2), &options).unwrap();
        let frame = stream.next_frame(WAIT).unwrap();
        assert_eq!(frame.data()[..], [20, 0, 51, 51].repeat(6));
        assert!(open_color(Rgb::BLACK, 255, Size::new(0, 2), &options).is_err());
    }

    #[test]
    fn the_test_pattern_moves_and_counts() {
        let size = Size::new(320, 180);
        let draw = |number| {
            let mut out = Vec::new();
            draw_test_pattern(size, number, FrameRate::FPS_30, &mut out);
            out
        };
        let (first, second) = (draw(0), draw(1));
        assert_eq!(first.len(), 320 * 180 * 4);
        assert_eq!(first[..4], BARS[0]);
        assert_eq!(first[319 * 4..320 * 4], BARS[6]);
        assert!(first.chunks(4).all(|pixel| pixel[3] == 255));
        // The block at the bottom moves by 320 / 60 pixels, and the digits change.
        let bottom = 179 * 320 * 4;
        assert_eq!(first[bottom..][..4], [255; 4]);
        assert_ne!(second[bottom..][..4], [255; 4]);
        let middle = 60 * 320 * 4..120 * 320 * 4;
        assert_ne!(first[middle.clone()], second[middle]);
        // Tiny pictures do not panic.
        for (width, height) in [(1, 1), (3, 200), (200, 3)] {
            let mut out = Vec::new();
            draw_test_pattern(Size::new(width, height), 99, FrameRate::FPS_60, &mut out);
        }
    }

    #[test]
    fn the_test_pattern_keeps_its_rate() {
        let options = CaptureOptions {
            frame_rate: FrameRate::new(50, 1),
            ..CaptureOptions::default()
        };
        let stream = open_test_pattern(Size::new(64, 36), &options).unwrap();
        let frames: Vec<_> = (0..6).map(|_| stream.next_frame(WAIT).unwrap()).collect();
        for pair in frames.windows(2) {
            let step = (pair[1].pts() - pair[0].pts()).as_micros() as u64;
            // A busy machine may skip some, but frames stay on the 20 ms grid.
            assert!(step >= 19_990 && (step + 10) % 20_000 < 20, "{step}");
        }
    }
}
