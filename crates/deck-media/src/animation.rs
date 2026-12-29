//! Pictures that follow each other: GIF, animated WebP and APNG.

use crate::levels::{Levels, Turn};
use crate::picture::{PictureError, check_size, limits};
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{
    AnimationDecoder as _, DynamicImage, Frames, ImageDecoder as _, ImageFormat, Limits, Rgba,
};
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

/// The most that the pictures of an animation may take together to be kept, in bytes. More of them are read again on
/// each round.
pub const MOST_KEPT: usize = 256 << 20;

/// The most that one of the pictures may take, in bytes.
const MOST_OF_ONE: u64 = 128 << 20;

/// A shorter time than this is not meant, and programs that show animations take [`USUAL`] in its place.
const SHORTEST: Duration = Duration::from_millis(20);
const USUAL: Duration = Duration::from_millis(100);

/// An animation that is not read yet.
#[derive(Debug, Clone)]
pub struct Animation {
    data: Arc<[u8]>,
    format: ImageFormat,
    size: (u32, u32),
}

/// One of its pictures.
#[derive(Debug)]
pub struct Frame {
    /// Its place, counted from 0.
    pub index: usize,
    /// What it shows. The size is that of the whole animation.
    pub picture: Levels,
    /// For how long.
    pub time: Duration,
    /// Whether none comes after it.
    pub is_last: bool,
}

impl Animation {
    pub(crate) fn new(data: Arc<[u8]>, format: ImageFormat) -> Result<Self, PictureError> {
        // The pictures of a GIF may be larger than the whole, and are only checked while it plays.
        let (width, height) = match format {
            ImageFormat::Gif => GifDecoder::new(Cursor::new(&data))?.dimensions(),
            ImageFormat::WebP => WebPDecoder::new(Cursor::new(&data))?.dimensions(),
            _ => PngDecoder::with_limits(Cursor::new(&data), limits())?.dimensions(),
        };
        check_size(width, height, MOST_OF_ONE)?;
        Ok(Self {
            data,
            format,
            size: (width, height),
        })
    }

    /// The size at which it is shown at 100 %.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Whether it is a GIF, the only one of them that can be edited.
    pub fn is_gif(&self) -> bool {
        self.format == ImageFormat::Gif
    }

    /// How much memory it takes before it is played: that of its file.
    pub fn bytes(&self) -> usize {
        self.data.len()
    }

    /// Hands out the pictures, turned, one after the other and round after round, beginning at the place `from`. It
    /// ends when `take` does not want another one, and after the first full round if whoever takes them can
    /// [keep](MOST_KEPT) them all. An error only comes if there is no picture at all.
    pub fn play(
        &self,
        turn: Turn,
        from: usize,
        mut take: impl FnMut(Frame) -> bool,
    ) -> Result<(), PictureError> {
        let mut first = from;
        loop {
            let mut frames = self.frames()?;
            let (mut index, mut bytes) = (0, 0);
            let mut next = frames.next().transpose()?;
            while let Some(frame) = next {
                // What is behind something damaged is left out, as if the animation ended there.
                next = frames.next().and_then(Result::ok);
                if index >= first {
                    let time = Duration::from(frame.delay());
                    let picture = match turn {
                        Turn::NONE => frame.into_buffer(),
                        turn => turned(frame.into_buffer(), turn),
                    };
                    let picture = Levels::cut(picture);
                    bytes += picture.bytes();
                    let frame = Frame {
                        index,
                        picture,
                        time: if time < SHORTEST { USUAL } else { time },
                        is_last: next.is_none(),
                    };
                    if !take(frame) {
                        return Ok(());
                    }
                }
                index += 1;
            }
            match index {
                0 => return Err(PictureError::Damaged("there is no picture in it".into())),
                _ if first == 0 && bytes <= MOST_KEPT => return Ok(()),
                _ => first = 0,
            }
        }
    }

    /// Room for what is seen so far and for the next picture, and for one part of a picture as the file has it, which
    /// may claim any size.
    fn limits_of_gif(&self) -> Limits {
        let whole = u64::from(self.size.0) * u64::from(self.size.1) * 4;
        let mut limits = limits();
        limits.max_alloc = Some(2 * whole + MOST_OF_ONE);
        limits
    }

    fn frames(&self) -> Result<Frames<'_>, PictureError> {
        let data = Cursor::new(&*self.data);
        Ok(match self.format {
            ImageFormat::Gif => {
                let mut decoder = GifDecoder::new(data)?;
                decoder.set_limits(self.limits_of_gif())?;
                decoder.into_frames()
            }
            ImageFormat::WebP => {
                let mut decoder = WebPDecoder::new(data)?;
                // As browsers do it: what the file says would hide what is transparent.
                decoder.set_background_color(Rgba([0; 4]))?;
                decoder.into_frames()
            }
            _ => PngDecoder::with_limits(data, limits())?
                .apng()?
                .into_frames(),
        })
    }
}

fn turned(picture: image::RgbaImage, turn: Turn) -> image::RgbaImage {
    crate::picture::turned(DynamicImage::from(picture), turn).into_rgba8()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::tests::memory;
    use crate::picture::{Opened, open};
    use image::codecs::gif::GifEncoder;
    use image::{Delay, RgbaImage};

    /// Pictures of 6 x 4 pixels with these colors and times in milliseconds. The left half is transparent.
    fn gif(frames: &[([u8; 3], u32)]) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = GifEncoder::new(&mut data);
        for (color, time) in frames {
            let picture = RgbaImage::from_fn(6, 4, |x, _| {
                let [r, g, b] = *color;
                Rgba(if x < 3 { [0; 4] } else { [r, g, b, 255] })
            });
            let time = Delay::from_numer_denom_ms(*time, 1);
            let frame = image::Frame::from_parts(picture, 0, 0, time);
            encoder.encode_frame(frame).unwrap();
        }
        drop(encoder);
        data
    }

    fn animation(data: Vec<u8>) -> Animation {
        match open(&memory(data), Turn::NONE) {
            Ok(Opened::Animation(animation)) => animation,
            other => panic!("{other:?}"),
        }
    }

    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    fn played(animation: &Animation, from: usize, most: usize) -> Vec<(usize, u128, bool)> {
        let mut seen = Vec::new();
        let taken = animation.play(Turn::NONE, from, |frame| {
            seen.push((frame.index, frame.time.as_millis(), frame.is_last));
            seen.len() < most
        });
        taken.unwrap();
        seen
    }

    #[test]
    fn times_are_kept_unless_they_are_too_short() {
        let animation = animation(gif(&[(RED, 0), (GREEN, 20), (BLUE, 500)]));
        assert_eq!(animation.size(), (6, 4));
        let once = [(0, 100, false), (1, 20, false), (2, 500, true)];
        // It is small, so one round is enough.
        assert_eq!(played(&animation, 0, 99), once);
        assert_eq!(played(&animation, 0, 2), once[..2]);
        // To keep all of them, one needs those that were left out.
        assert_eq!(played(&animation, 2, 99), [&once[2..], &once].concat());
        // Past the end it begins anew.
        assert_eq!(played(&animation, 7, 99), once);
    }

    #[test]
    fn the_pictures_are_whole() {
        let animation = animation(gif(&[(RED, 50), (GREEN, 50)]));
        let mut colors = Vec::new();
        let taken = animation.play(Turn::quarters(1), 0, |frame| {
            assert_eq!(frame.picture.size, (4, 6));
            assert!(frame.picture.is_transparent);
            let whole = frame.picture.whole(|pixels| pixels);
            assert_eq!(whole.get_pixel(1, 1)[3], 0);
            colors.push(whole.get_pixel(1, 4).0);
            true
        });
        taken.unwrap();
        assert_eq!(colors, [[255, 0, 0, 255], [0, 255, 0, 255]]);
    }

    #[test]
    fn one_picture_stands_still() {
        let animation = animation(gif(&[(RED, 50)]));
        assert_eq!(played(&animation, 0, 99), [(0, 50, true)]);
        assert_eq!(played(&animation, 3, 99), [(0, 50, true)]);
    }

    #[test]
    fn a_part_that_is_far_larger_than_the_whole_is_not_read() {
        let side = 19_000_u16.to_le_bytes();
        let start = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\0\x2c\0\0\0\0";
        let end = b"\0\x02\x02\x4c\x01\0\x3b";
        let large = animation([&start[..], &side, &side, end].concat());
        assert_eq!(large.size(), (1, 1));
        let Err(PictureError::Damaged(why)) = large.play(Turn::NONE, 0, |_| true) else {
            panic!("it was read");
        };
        assert!(why.to_lowercase().contains("limit"), "{why}");
    }

    #[test]
    fn what_is_whole_of_a_damaged_one_is_shown() {
        let mut data = gif(&[(RED, 50), (GREEN, 50), (BLUE, 50)]);
        data.truncate(data.len() - 12);
        let count = played(&animation(data.clone()), 0, 99).len();
        assert!((1..3).contains(&count), "{count}");
        data.truncate(20);
        let nothing = open(&memory(data), Turn::NONE);
        assert!(matches!(nothing, Err(PictureError::Damaged(_))));
    }
}
