//! GIFs: what they are like for a player, and writing one with changes.
//!
//! ffmpeg reads a GIF for the player and for a film that is made of it. The new GIF is written here, without it: its
//! pictures are decoded one after the other, changed, and written with a palette of their own each. So
//!
//! - the time of every picture is what it was, and only those at the ends of what is kept are shorter,
//! - what is transparent stays transparent, for which ffmpeg's pictures and the canvas of a video have no room,
//! - every color that is only moved, cut or turned stays the same. A picture gets new colors only if a text or a
//!   smaller size leaves more than the 256 that it can have,
//! - no more than a few pictures are in the memory at once, however long it is.
//!
//! As in most GIFs, only what is different from the picture before is written.

use super::decode::READING;
use super::draw::VideoDrawer;
use super::edit::{Edit, TrackEdit, places};
use super::media::{Halt, PictureInfo};
use super::single::FileSave;
use super::take::FILE;
use super::write::{Written, reserve, sync};
use crate::error::RecorderError;
use crate::pacing::FrameRate;
use crate::scene::{CanvasSize, Crop};
use deck_core::media::VideoFrame;
use gif::{DecodeOptions, DisposalMethod, Encoder, Frame, Repeat};
use image::codecs::gif::GifDecoder;
use image::imageops::{self, FilterType};
use image::{AnimationDecoder as _, ImageDecoder as _, Limits, Rgba, RgbaImage};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

/// The most that one of the pictures may take, in bytes.
const MOST_OF_ONE: u64 = 128 << 20;
/// Times are counted in hundredths of a second. A shorter one than this is not meant by those who write it, and most
/// programs take [`USUAL`] in its place.
const SHORTEST: u32 = 2;
const USUAL: u32 = 10;
/// The most pictures per second that are looked at. More are not seen, and would only cost time.
const FASTEST: u32 = 50;
/// How well colors are chosen where there are too many, from 1 for the best to 30 for the quickest.
const HASTE: i32 = 3;

const CLEAR: Rgba<u8> = Rgba([0; 4]);

fn unreadable(error: impl std::fmt::Display) -> RecorderError {
    RecorderError::Ffmpeg {
        what: READING.to_owned(),
        message: error.to_string(),
    }
}

fn open(file: &Path) -> Result<BufReader<File>, RecorderError> {
    let failed = RecorderError::io(format!("reading {}", file.display()));
    Ok(BufReader::new(File::open(file).map_err(failed)?))
}

/// The times of the pictures of a GIF, as the file has them.
#[derive(Debug, Clone, PartialEq)]
struct Times {
    raw: Vec<u16>,
    /// How often it is played, if it says that.
    repeat: Option<Repeat>,
    /// What is wrong with the rest of it.
    damage: Option<String>,
}

impl Times {
    /// Reads them without decoding a picture.
    fn read(file: &Path) -> Result<Self, RecorderError> {
        let mut options = DecodeOptions::new();
        options.skip_frame_decoding(true);
        let decoder = options.read_info(open(file)?);
        let mut decoder = decoder.map_err(unreadable)?;
        let mut raw = Vec::new();
        let damage = loop {
            match decoder.next_frame_info() {
                Ok(Some(frame)) => raw.push(frame.delay),
                Ok(None) => break None,
                Err(error) => break Some(error.to_string()),
            }
        };
        if raw.is_empty() {
            let why = damage.unwrap_or_else(|| "there is no picture in it".to_owned());
            return Err(unreadable(why));
        }
        // Without a word about it, the library says "none".
        let repeat = Some(decoder.repeat()).filter(|repeat| *repeat != Repeat::Finite(0));
        Ok(Self {
            raw,
            repeat,
            damage,
        })
    }

    /// How long each is seen, in a file that ends at `end` for ffmpeg, whose clock the edits have. Its versions do not
    /// agree about the shortest time: some take it as it is.
    fn seen(&self, end: Option<Duration>) -> Vec<u32> {
        let of = |shortest: u32| -> Vec<u32> {
            let times = self.raw.iter().map(|raw| u32::from(*raw));
            times
                .map(|time| if time < shortest { USUAL } else { time })
                .collect()
        };
        let (usual, exact) = (of(SHORTEST), of(1));
        let Some(end) = end else {
            return usual;
        };
        let off = |times: &[u32]| length_of(times).abs_diff(end);
        match off(&exact) < off(&usual) {
            true => exact,
            false => usual,
        }
    }
}

fn length_of(times: &[u32]) -> Duration {
    Duration::from_millis(times.iter().map(|time| u64::from(*time) * 10).sum())
}

/// The time between two pictures in a file whose pictures come this evenly, so that each of them falls on one.
fn step_of(times: &[u32]) -> u32 {
    fn common(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { common(b, a % b) }
    }
    let step = times.iter().fold(0, |step, time| common(*time, step));
    // At least one per second.
    let step = if step > 100 { common(step, 100) } else { step };
    step.max(100 / FASTEST)
}

/// Pictures per second with this time between them. Whole where it is, for whoever shows it.
fn rate_of(step: u32) -> Option<FrameRate> {
    match 100 % step {
        0 => FrameRate::new(100 / step, 1),
        _ => FrameRate::new(100, step),
    }
}

/// What a player and a film made of a GIF need to know about it. ffmpeg only guesses the rate where the times are
/// uneven.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct AboutGif {
    pub rate: Option<FrameRate>,
    pub end: Duration,
    /// Whether something of its first picture is transparent.
    pub is_see_through: bool,
    pub damage: Option<String>,
}

/// Looks into a GIF that ends at `end` for ffmpeg.
pub(super) fn look(file: &Path, end: Option<Duration>) -> Result<AboutGif, RecorderError> {
    let times = Times::read(file)?;
    let seen = times.seen(end);
    let mut is_see_through = false;
    let mut damage = times.damage.clone();
    let looked = each_picture(file, |picture, _| {
        is_see_through = picture.pixels().any(|pixel| pixel.0[3] == 0);
        Ok(false)
    })?;
    damage = damage.or(looked);
    Ok(AboutGif {
        rate: rate_of(step_of(&seen)),
        end: length_of(&seen),
        is_see_through,
        damage,
    })
}

/// Hands out the whole pictures and their places until there is none or `take` wants no more. What is behind something
/// damaged is left out, and the damage is returned.
fn each_picture(
    file: &Path,
    mut take: impl FnMut(RgbaImage, usize) -> Result<bool, RecorderError>,
) -> Result<Option<String>, RecorderError> {
    let decoder = GifDecoder::new(open(file)?);
    let mut decoder = decoder.map_err(unreadable)?;
    let (width, height) = decoder.dimensions();
    let whole = u64::from(width) * u64::from(height) * 4;
    if whole == 0 || whole > MOST_OF_ONE {
        let why = format!("a GIF with {width} \u{d7} {height} pixels is too large");
        return Err(unreadable(why));
    }
    // For what is seen so far, for the next picture, and for a part of one as the file has it, which may claim any size.
    let mut limits = Limits::default();
    limits.max_alloc = Some(2 * whole + MOST_OF_ONE);
    let limited = decoder.set_limits(limits);
    limited.map_err(unreadable)?;
    for (index, frame) in decoder.into_frames().enumerate() {
        match frame {
            Ok(frame) => {
                if !take(frame.into_buffer(), index)? {
                    break;
                }
            }
            Err(error) if index == 0 => return Err(unreadable(error)),
            Err(error) => return Ok(Some(error.to_string())),
        }
    }
    Ok(None)
}

/// A piece of a picture in the new file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Piece {
    /// The place of the picture in the old one.
    picture: usize,
    /// When it begins on the clock of the edit, in hundredths of a second.
    at: u32,
    /// What the new file says about its time.
    delay: u16,
}

/// Which pictures the new file has: those within the range, cut where a text comes or goes.
fn pieces(times: &Times, seen: &[u32], range: &Range<u32>, cuts: &[u32]) -> Vec<Piece> {
    let mut all: Vec<Piece> = Vec::new();
    let mut from = 0;
    // What was too short to be seen, which the next one gets.
    let mut owed = 0;
    for (picture, (raw, time)) in times.raw.iter().zip(seen).enumerate() {
        let to = from + time;
        let kept = from.max(range.start)..to.min(range.end);
        let is_whole = kept == (from..to);
        from = to;
        if kept.is_empty() {
            continue;
        }
        let inside = cuts
            .iter()
            .filter(|cut| kept.start < **cut && **cut < kept.end);
        let mut edges: Vec<u32> = vec![kept.start];
        edges.extend(inside);
        edges.push(kept.end);
        edges.sort_unstable();
        edges.dedup();
        if is_whole && edges.len() == 2 {
            // As the file has it, also if every program takes another time in its place.
            let delay = match owed {
                0 => *raw,
                owed => u16::try_from(time + owed).unwrap_or(u16::MAX),
            };
            owed = 0;
            all.push(Piece {
                picture,
                at: kept.start,
                delay,
            });
            continue;
        }
        for edge in edges.windows(2) {
            let time = edge[1] - edge[0] + owed;
            if time < SHORTEST {
                owed = time;
                continue;
            }
            owed = 0;
            all.push(Piece {
                picture,
                // The end of a short one is with this now, but it is this that is seen.
                at: edge[0],
                delay: u16::try_from(time).unwrap_or(u16::MAX),
            });
        }
    }
    if let Some(last) = all.last_mut() {
        last.delay = last.delay.saturating_add(owed as u16);
    }
    all
}

/// The new size after a [resize](TrackEdit::percent).
pub(super) fn resized(size: CanvasSize, track: &TrackEdit) -> CanvasSize {
    let of = |side: u32| ((side * track.percent() + 50) / 100).max(1);
    CanvasSize::new(of(size.width), of(size.height))
}

/// The columns and rows that a crop leaves of a picture, to the nearest pixel.
fn kept(crop: &Crop, width: u32, height: u32) -> (Range<u32>, Range<u32>) {
    let along = |size: u32, from: f32, to: f32| {
        // What is no number cuts nothing off.
        let cut = |part: f32| (f64::from(size) * f64::from(part.clamp(0.0, 1.0))).round() as u32;
        let start = cut(from).min(size - 1);
        start..(size - cut(to)).max(start + 1)
    };
    (
        along(width, crop.left, crop.right),
        along(height, crop.top, crop.bottom),
    )
}

/// The size of a GIF of this size with the changes to it, before it is made smaller.
fn canvas(track: &TrackEdit, width: u32, height: u32) -> CanvasSize {
    let (columns, rows) = kept(&track.crop, width, height);
    let (across, down) = (columns.end - columns.start, rows.end - rows.start);
    match track.is_on_its_side() {
        true => CanvasSize::new(down, across),
        false => CanvasSize::new(across, down),
    }
}

/// The size that a GIF of this size gets with the changes to it.
pub fn gif_size(edit: &Edit, picture: PictureInfo) -> CanvasSize {
    let track = edit.track(FILE);
    resized(canvas(&track, picture.width, picture.height), &track)
}

/// The picture cropped, flipped and turned, with every pixel as it was.
fn moved(picture: RgbaImage, track: &TrackEdit) -> RgbaImage {
    let (width, height) = picture.dimensions();
    let (columns, rows) = kept(&track.crop, width, height);
    let mut picture = match (columns == (0..width), rows == (0..height)) {
        (true, true) => picture,
        _ => {
            let (across, down) = (columns.end - columns.start, rows.end - rows.start);
            imageops::crop_imm(&picture, columns.start, rows.start, across, down).to_image()
        }
    };
    if track.is_flipped {
        imageops::flip_horizontal_in_place(&mut picture);
    }
    match track.turn % 4 {
        1 => imageops::rotate90(&picture),
        2 => imageops::rotate180(&picture),
        3 => imageops::rotate270(&picture),
        _ => picture,
    }
}

/// Every pixel is there or not, as nothing in between can be written.
fn whole_pixel([r, g, b, a]: [u8; 4]) -> Rgba<u8> {
    if a < 128 {
        return CLEAR;
    }
    let own = |value: u8| (u32::from(value) * 255 / u32::from(a)).min(255) as u8;
    Rgba([own(r), own(g), own(b), 255])
}

/// Puts texts and marks, premultiplied BGRA of the same size, onto a picture.
fn put_on(picture: &mut RgbaImage, over: &VideoFrame) {
    let (width, stride) = (over.width() as usize * 4, over.stride());
    for (y, row) in picture.rows_mut().enumerate() {
        let over = &over.data()[y * stride..][..width];
        for (pixel, new) in row.zip(over.as_chunks::<4>().0) {
            let [b, g, r, a] = *new;
            if a == 0 {
                continue;
            }
            // What is there or not has the same colors premultiplied.
            let below = pixel.0;
            let left = 255 - u32::from(a);
            let mix = |new: u8, below: u8| {
                (u32::from(new) + (u32::from(below) * left + 127) / 255).min(255) as u8
            };
            *pixel = whole_pixel([
                mix(r, below[0]),
                mix(g, below[1]),
                mix(b, below[2]),
                mix(a, below[3]),
            ]);
        }
    }
}

/// The picture in another size. What is there or not has the same colors premultiplied, so that no color of what is
/// not there comes in.
fn made_as_large(picture: RgbaImage, size: CanvasSize) -> RgbaImage {
    if picture.dimensions() == (size.width, size.height) {
        return picture;
    }
    let mut made = imageops::resize(&picture, size.width, size.height, FilterType::Triangle);
    for pixel in made.pixels_mut() {
        *pixel = whole_pixel(pixel.0);
    }
    made
}

/// How a text comes and goes for a GIF whose pictures are looked at every `step`: with the first of them that begins
/// when it is on, as in the player.
fn cut_of(at_ms: u64, step: u32) -> u32 {
    let step = u64::from(step);
    u32::try_from(at_ms.div_ceil(step * 10) * step).unwrap_or(u32::MAX)
}

/// Writes the GIF of the job with its changes to `to`, as [`super::save_file`] says. `end` is where the old one ends for
/// ffmpeg.
pub(super) fn save(
    job: &FileSave,
    end: Option<Duration>,
    to: &Path,
    halt: &Halt,
    progress: &mut dyn FnMut(f32),
) -> Result<Written, RecorderError> {
    let part = reserve(to, "gif")?;
    let result = (|| {
        let written = write(job, end, &part, halt, progress)?;
        if halt.is_set() {
            return Err(RecorderError::Closed);
        }
        sync(&part)?;
        let failed = RecorderError::io(format!("cannot write {}", to.display()));
        fs::rename(&part, to).map_err(failed)?;
        progress(1.0);
        Ok(written)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

fn write(
    job: &FileSave,
    end: Option<Duration>,
    part: &Path,
    halt: &Halt,
    progress: &mut dyn FnMut(f32),
) -> Result<Written, RecorderError> {
    let times = Times::read(&job.file)?;
    let seen = times.seen(end);
    let range = job.edit.range(length_of(&seen));
    // The ends are set in milliseconds, before or at the time of a picture.
    let hundredths =
        |time: Duration| u32::try_from((time.as_millis() + 5) / 10).unwrap_or(u32::MAX);
    let range = hundredths(range.start)..hundredths(range.end);
    let step = step_of(&seen);
    let texts = job.edit.texts_of(FILE);
    let marks = job.edit.marks_of(FILE);
    let ends = (texts.flat_map(|text| [Some(text.start_ms), Some(text.end_ms)]))
        .chain(marks.flat_map(|mark| [mark.start_ms, mark.end_ms]))
        .flatten();
    let cuts: Vec<u32> = ends.map(|at| cut_of(at, step)).collect();
    let pieces = pieces(&times, &seen, &range, &cuts);
    let Some(last) = pieces.last().map(|piece| piece.picture) else {
        return Err(RecorderError::NothingToSave);
    };

    let failed = |error: gif::EncodingError| {
        let error = match error {
            gif::EncodingError::Io(error) => error,
            error => std::io::Error::other(error),
        };
        RecorderError::io(format!("cannot write {}", part.display()))(error)
    };
    let track = job.edit.track(FILE);
    let mut drawer = VideoDrawer::new();
    let mut new = None;
    let mut left = pieces.iter().peekable();
    let damage = each_picture(&job.file, |picture, index| {
        if halt.is_set() {
            return Err(RecorderError::Closed);
        }
        if left.peek().is_none_or(|piece| piece.picture != index) {
            // Before what is kept.
            return Ok(index < last);
        }
        let (width, height) = picture.dimensions();
        let canvas = canvas(&track, width, height);
        let (columns, rows) = kept(&track.crop, width, height);
        let left_over = CanvasSize::new(columns.end - columns.start, rows.end - rows.start);
        let places = |size| {
            let whole = CanvasSize::new(width, height);
            places(size, whole, (columns.start, rows.start, left_over), &track)
        };
        let mut picture = moved(picture, &track);
        for pixel in picture.pixels_mut().filter(|pixel| pixel.0[3] == 0) {
            *pixel = CLEAR;
        }
        let size = resized(canvas, &track);
        while let Some(piece) = left.next_if(|piece| piece.picture == index) {
            let mut picture = picture.clone();
            // As it is seen in the player, where every picture begins on a step.
            let at = Duration::from_millis(u64::from(piece.at) * 10);
            let over = drawer.draw_over_nothing(&job.edit, FILE, canvas, places, at);
            if let Some(over) = over {
                put_on(&mut picture, &over);
            }
            let picture = made_as_large(picture, size);
            let new = match &mut new {
                Some(new) => new,
                None => {
                    let file = File::create(part);
                    let file = file.map_err(|error| failed(error.into()))?;
                    let made = NewGif::new(BufWriter::new(file), size, times.repeat);
                    new.insert(made.map_err(failed)?)
                }
            };
            new.push(picture, piece.delay).map_err(failed)?;
        }
        progress((index + 1) as f32 / (last + 1) as f32 * 0.99);
        Ok(index < last)
    })?;
    let Some(new) = new else {
        // Nothing of what is kept can be read.
        return Err(unreadable(damage.unwrap_or_default()));
    };
    let count = new.finish().map_err(failed)?;
    let found = Times::read(part)?;
    let is_all = found.raw.len() == count && (damage.is_some() || count == pieces.len());
    if !is_all || found.damage.is_some() {
        return Err(RecorderError::BadFile {
            file: part.to_owned(),
            problem: "the pictures are not there as they should be".to_owned(),
        });
    }
    Ok(Written {
        damage: damage.or(times.damage),
        ..Written::default()
    })
}

/// A GIF that is being written. It keeps the last picture until the next one is known, as it says itself whether it is
/// taken away before that.
struct NewGif<W: Write> {
    encoder: Encoder<W>,
    /// What is seen before the picture that waits.
    canvas: RgbaImage,
    waits: Option<(RgbaImage, u16)>,
    count: usize,
}

impl<W: Write> NewGif<W> {
    fn new(to: W, size: CanvasSize, repeat: Option<Repeat>) -> Result<Self, gif::EncodingError> {
        let side = |side: u32| {
            u16::try_from(side).map_err(|_| std::io::Error::other("the picture is too large"))
        };
        let mut encoder = Encoder::new(to, side(size.width)?, side(size.height)?, &[])?;
        if let Some(repeat) = repeat {
            encoder.set_repeat(repeat)?;
        }
        Ok(Self {
            encoder,
            canvas: RgbaImage::new(size.width, size.height),
            waits: None,
            count: 0,
        })
    }

    /// Adds a picture of the size of the whole, whose pixels are there or [`CLEAR`].
    fn push(&mut self, picture: RgbaImage, delay: u16) -> Result<(), gif::EncodingError> {
        if let Some((last, delay)) = self.waits.take() {
            // A picture can only add to the one before. Where something goes, all of that has to go first.
            let mut pixels = last.pixels().zip(picture.pixels());
            let goes = pixels.any(|(old, new)| old.0[3] != 0 && new.0[3] == 0);
            self.write(last, delay, goes)?;
        }
        self.waits = Some((picture, delay));
        Ok(())
    }

    fn finish(mut self) -> Result<usize, gif::EncodingError> {
        if let Some((last, delay)) = self.waits.take() {
            self.write(last, delay, false)?;
        }
        // It writes the end of the file, and says if that does not work.
        self.encoder.into_inner()?.flush()?;
        Ok(self.count)
    }

    fn write(
        &mut self,
        picture: RgbaImage,
        delay: u16,
        goes: bool,
    ) -> Result<(), gif::EncodingError> {
        let is_new = |x: u32, y: u32, pixel: &Rgba<u8>| pixel != self.canvas.get_pixel(x, y);
        let mut area: Option<(Range<u32>, Range<u32>)> = None;
        for (x, y, pixel) in picture.enumerate_pixels() {
            // What is taken away is what this covers.
            if is_new(x, y, pixel) || (goes && pixel.0[3] != 0) {
                let (columns, rows) = area.get_or_insert((x..x + 1, y..y + 1));
                *columns = columns.start.min(x)..columns.end.max(x + 1);
                *rows = rows.start.min(y)..rows.end.max(y + 1);
            }
        }
        // If nothing is new, it still takes its time.
        let (columns, rows) = area.unwrap_or((0..1, 0..1));
        let (width, height) = (columns.end - columns.start, rows.end - rows.start);
        let part = imageops::crop_imm(&picture, columns.start, rows.start, width, height);
        let part = part.to_image();
        let mut change = part.clone();
        for (x, y, pixel) in change.enumerate_pixels_mut() {
            if !is_new(columns.start + x, rows.start + y, pixel) {
                *pixel = CLEAR;
            }
        }
        // With what is not new left out it is smaller. But that takes one of the colors, and all of them may be needed.
        let has_holes = part.pixels().any(|pixel| pixel.0[3] == 0);
        let pixels = match fits(&change) || has_holes || !fits(&part) {
            true => change,
            false => part,
        };
        let mut frame = frame_of(pixels);
        // The sides were checked with the size of the whole.
        (frame.left, frame.top) = (columns.start as u16, rows.start as u16);
        frame.delay = delay;
        frame.dispose = match goes {
            true => DisposalMethod::Background,
            false => DisposalMethod::Keep,
        };
        self.encoder.write_frame(&frame)?;
        self.count += 1;
        self.canvas = match goes {
            true => RgbaImage::new(picture.width(), picture.height()),
            false => picture,
        };
        Ok(())
    }
}

/// Whether a palette has room for all colors of a picture.
fn fits(picture: &RgbaImage) -> bool {
    let mut colors = HashSet::new();
    let mut last = None;
    picture.pixels().all(|pixel| {
        if last.replace(pixel.0) != Some(pixel.0) {
            colors.insert(pixel.0);
        }
        colors.len() <= 256
    })
}

/// The picture with a palette of its own. With no more than 256 colors it keeps them.
fn frame_of(mut picture: RgbaImage) -> Frame<'static> {
    let (width, height) = (picture.width() as u16, picture.height() as u16);
    let mut frame = Frame::from_rgba_speed(width, height, &mut picture, HASTE);
    let (Some(clear), Some(palette)) = (frame.transparent, frame.palette.clone()) else {
        return frame;
    };
    // Where colors had to be chosen, one that is there may have got the place of what is not there.
    let wrong = |(index, pixel): (&u8, &Rgba<u8>)| *index == clear && pixel.0[3] != 0;
    if frame.buffer.iter().zip(picture.pixels()).any(wrong) {
        let nearest = |pixel: &Rgba<u8>| {
            let away = |color: &[u8]| -> u32 {
                let sides = color.iter().zip(pixel.0);
                sides.map(|(a, b)| u32::from(a.abs_diff(b)).pow(2)).sum()
            };
            let colors = palette.as_chunks::<3>().0.iter().zip(0..=255_u8);
            let colors = colors.filter(|(_, index)| *index != clear);
            colors
                .min_by_key(|(color, _)| away(&color[..]))
                .map(|(_, index)| index)
        };
        for (index, pixel) in frame.buffer.to_mut().iter_mut().zip(picture.pixels()) {
            if *index == clear && pixel.0[3] != 0 {
                *index = nearest(pixel).unwrap_or(clear);
            }
        }
    }
    frame
}

#[cfg(test)]
mod tests;
