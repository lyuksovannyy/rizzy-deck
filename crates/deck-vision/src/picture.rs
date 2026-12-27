//! Pictures to read from.

use crate::Area;
use deck_core::media::{MediaError, PixelFormat, VideoFrame};
use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, ImageDecoder as _, ImageFormat, ImageReader};
use std::fmt;
use std::fs::File;
use std::io::{Cursor, Read as _};
use std::path::Path;
use std::time::Duration;

/// The largest image file that is opened, in bytes.
pub const MOST_BYTES: u64 = 64 << 20;
/// The largest picture, in pixels.
pub const MOST_PIXELS: u64 = 50_000_000;

/// Why there is no picture to read.
#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    /// The file is larger than [`MOST_BYTES`].
    #[error("the file is too large: at most {} MB can be read", MOST_BYTES >> 20)]
    FileTooLarge,
    /// The picture has more than [`MOST_PIXELS`].
    #[error("the picture is too large: {width}x{height} pixels, and at most {} million can be read", MOST_PIXELS / 1_000_000)]
    TooLarge {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
    /// A drawing, which has no pixels.
    #[error("SVG drawings cannot be read: export it as PNG first")]
    Svg,
    /// Some other file.
    #[error("this is not a picture that can be read: PNG, JPEG, WebP, BMP, TIFF and GIF can")]
    NotAPicture,
    /// It looks like a picture, but is not a whole one.
    #[error("the picture is damaged: {0}")]
    Damaged(String),
    /// The file could not be opened.
    #[error("cannot open the picture: {0}")]
    Io(#[from] std::io::Error),
    /// The frame has no possible size.
    #[error(transparent)]
    Frame(#[from] MediaError),
}

/// A picture without transparency. Clones share the pixels.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture(VideoFrame);

// The pixels may show anything, also to somebody who reads a log.
impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Picture({}x{})", self.width(), self.height())
    }
}

impl Picture {
    /// A captured frame. What is transparent in it counts as black.
    pub fn from_frame(frame: &VideoFrame) -> Result<Self, PictureError> {
        check_size(frame.width(), frame.height())?;
        Ok(Self(frame.convert_to(PixelFormat::Bgra8)?))
    }

    /// The picture in this file, for which see [`Self::decode`].
    pub fn open(file: &Path) -> Result<Self, PictureError> {
        // Not a pipe or a device, which may never end.
        if !file.metadata()?.is_file() {
            return Err(PictureError::NotAPicture);
        }
        let mut bytes = Vec::new();
        File::open(file)?
            .take(MOST_BYTES + 1)
            .read_to_end(&mut bytes)?;
        Self::decode(&bytes)
    }

    /// The picture in the contents of a PNG, JPEG, WebP, BMP, TIFF or GIF file, upright and with the
    /// first frame of an animation. Something transparent gets a background it can be read on.
    pub fn decode(bytes: &[u8]) -> Result<Self, PictureError> {
        if bytes.len() as u64 > MOST_BYTES {
            return Err(PictureError::FileTooLarge);
        }
        if is_svg(bytes) {
            return Err(PictureError::Svg);
        }
        let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        use ImageFormat::{Bmp, Gif, Jpeg, Png, Tiff, WebP};
        if !matches!(reader.format(), Some(Bmp | Gif | Jpeg | Png | Tiff | WebP)) {
            return Err(PictureError::NotAPicture);
        }
        let damaged = |error: image::ImageError| PictureError::Damaged(error.to_string());
        let mut decoder = reader.into_decoder().map_err(damaged)?;
        let (width, height) = decoder.dimensions();
        check_size(width, height)?;
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let mut image = DynamicImage::from_decoder(decoder).map_err(damaged)?;
        image.apply_orientation(orientation);
        let (width, height) = (image.width(), image.height());
        let has_alpha = image.color().has_alpha();
        let mut pixels = image.into_rgba8().into_raw();
        if has_alpha {
            fill_background(&mut pixels);
        }
        let format = PixelFormat::Rgba8;
        let frame = VideoFrame::packed(width, height, format, pixels, Duration::ZERO)?;
        Self::from_frame(&frame)
    }

    /// Width in pixels, never zero.
    pub fn width(&self) -> u32 {
        self.0.width()
    }

    /// Height in pixels, never zero.
    pub fn height(&self) -> u32 {
        self.0.height()
    }

    /// The pixels, always as [`PixelFormat::Bgra8`], to show them.
    pub fn frame(&self) -> &VideoFrame {
        &self.0
    }

    /// The part of the picture that is in `area`. `None` if nothing is.
    pub fn crop(&self, area: Area) -> Option<Self> {
        let width = area.width.min(self.width().checked_sub(area.x)?);
        let height = area.height.min(self.height().checked_sub(area.y)?);
        let (from, to) = (area.x as usize * 4, (area.x + width) as usize * 4);
        let rows = self.0.rows(0).skip(area.y as usize).take(height as usize);
        let pixels: Vec<u8> = rows.flat_map(|row| &row[from..to]).copied().collect();
        // Fails for an area without pixels.
        let frame = VideoFrame::packed(width, height, self.0.format(), pixels, self.0.pts());
        frame.ok().map(Self)
    }

    /// The brightness of every pixel.
    pub(crate) fn grey(&self) -> GrayImage {
        let mut grey = Vec::with_capacity(self.width() as usize * self.height() as usize);
        for row in self.0.rows(0) {
            grey.extend(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&[b, g, r, _]| luma(r, g, b)),
            );
        }
        GrayImage::from_raw(self.width(), self.height(), grey).unwrap_or_default()
    }
}

fn check_size(width: u32, height: u32) -> Result<(), PictureError> {
    match u64::from(width) * u64::from(height) > MOST_PIXELS {
        true => Err(PictureError::TooLarge { width, height }),
        false => Ok(()),
    }
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8) as u8
}

/// Puts RGBA pixels with straight alpha on white, or on black if what is drawn is bright itself.
fn fill_background(pixels: &mut [u8]) {
    let (mut sum, mut weight) = (0_u64, 0_u64);
    for &[r, g, b, a] in pixels.as_chunks::<4>().0 {
        sum += u64::from(luma(r, g, b)) * u64::from(a);
        weight += u64::from(a);
    }
    let background: u16 = if sum > weight * 128 { 0 } else { 255 };
    for [r, g, b, a] in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(*a);
        for channel in [r, g, b] {
            *channel =
                ((u16::from(*channel) * alpha + background * (255 - alpha) + 127) / 255) as u8;
        }
        *a = 255;
    }
}

fn is_svg(bytes: &[u8]) -> bool {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    let start = start.trim_start_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
    start.starts_with('<') && start.contains("<svg")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;

    fn file(image: RgbaImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        let image = DynamicImage::from(image);
        let image = match format {
            ImageFormat::Jpeg => image.into_rgb8().into(),
            _ => image,
        };
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    fn grey_of(pixel: [u8; 4], x: u32, y: u32) -> u8 {
        let mut image = RgbaImage::new(4, 3);
        image.put_pixel(x, y, image::Rgba(pixel));
        let picture = Picture::decode(&file(image, ImageFormat::Png)).unwrap();
        picture.grey().get_pixel(x, y).0[0]
    }

    #[test]
    fn image_files_are_read() {
        use ImageFormat::{Bmp, Gif, Jpeg, Png, Tiff, WebP};
        for format in [Bmp, Gif, Jpeg, Png, Tiff, WebP] {
            let image = RgbaImage::from_pixel(5, 3, image::Rgba([250, 10, 10, 255]));
            let picture = Picture::decode(&file(image, format)).unwrap();
            assert_eq!((picture.width(), picture.height()), (5, 3), "{format:?}");
            let grey = picture.grey().get_pixel(2, 1).0[0];
            assert!(grey.abs_diff(luma(250, 10, 10)) < 6, "{format:?}: {grey}");
        }
    }

    #[test]
    fn what_is_transparent_gets_a_background_to_read_on() {
        // Black on nothing is on white, white on nothing is on black.
        let image = |v: u8| {
            let mut image = RgbaImage::new(2, 1);
            image.put_pixel(0, 0, image::Rgba([v, v, v, 255]));
            let picture = Picture::decode(&file(image, ImageFormat::Png)).unwrap();
            picture.grey().into_raw()
        };
        assert_eq!(image(0), [0, 255]);
        assert_eq!(image(255), [255, 0]);
        assert_eq!(grey_of([0, 0, 0, 128], 1, 1), 127);
    }

    #[test]
    fn other_files_are_refused_with_the_reason() {
        let error = |bytes: &[u8]| Picture::decode(bytes).unwrap_err();
        for svg in ["<svg xmlns='x'/>", "\u{feff}<?xml version='1.0'?>\n<svg/>"] {
            assert!(matches!(error(svg.as_bytes()), PictureError::Svg));
        }
        for other in [&b""[..], b"%PDF-1.7", b"<html></html>", b"P6 1 1 255 abc"] {
            assert!(matches!(error(other), PictureError::NotAPicture));
        }
        let mut cut = file(RgbaImage::new(90, 90), ImageFormat::Png);
        cut.truncate(60);
        assert!(matches!(error(&cut), PictureError::Damaged(_)));
        assert!(matches!(
            Picture::open(&std::env::temp_dir()),
            Err(PictureError::NotAPicture)
        ));
    }

    #[test]
    fn the_size_is_checked_before_the_pixels_are_read() {
        // A tiny file that claims to be 60000x60000.
        let mut bytes = file(RgbaImage::new(1, 1), ImageFormat::Bmp);
        bytes[18..22].copy_from_slice(&60000_u32.to_le_bytes());
        bytes[22..26].copy_from_slice(&60000_u32.to_le_bytes());
        let error = Picture::decode(&bytes).unwrap_err();
        assert!(
            matches!(error, PictureError::TooLarge { width: 60000, .. }),
            "{error}"
        );
    }

    #[test]
    fn a_part_is_cut_out_of_rows_with_padding() {
        // 3x3 pixels, two more bytes in each row; the blue byte is the number of the pixel.
        let mut data = vec![0; 14 * 3];
        for i in 0..9 {
            data[i / 3 * 14 + i % 3 * 4] = i as u8;
        }
        let frame = VideoFrame::new(3, 3, PixelFormat::Bgra8, 14, data, Duration::ZERO).unwrap();
        let picture = Picture::from_frame(&frame).unwrap();
        let area = |x, y, width, height| Area {
            x,
            y,
            width,
            height,
        };
        let part = picture.crop(area(1, 1, 9, 1)).unwrap();
        assert_eq!((part.width(), part.height()), (2, 1));
        let blue: Vec<u8> = part.frame().data().iter().copied().step_by(4).collect();
        assert_eq!(blue, [4, 5]);
        for outside in [area(3, 0, 1, 1), area(9, 9, 1, 1), area(0, 0, 0, 5)] {
            assert_eq!(picture.crop(outside), None);
        }
        assert_eq!(format!("{picture:?}"), "Picture(3x3)");
    }
}
