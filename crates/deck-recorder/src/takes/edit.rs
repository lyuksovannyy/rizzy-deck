//! What the user changes about a recording, and one video drawn with it.
//!
//! There is no canvas with all videos: each is saved as a file of its own, with its own crop, look and
//! texts. Only the trim and the fades are the same for all, so that the files stay in sync.
//!
//! How a video looks with its changes is up to [`VideoDrawer`](super::VideoDrawer), and how a sound sounds to
//! [`SoundChain`](super::SoundChain): the player and whoever saves use the same ones.

use super::media::PictureInfo;
use crate::builtin::letter_size;
use crate::drawing::{Affine, Mark};
use crate::pacing::FrameRate;
use crate::scene::{CanvasSize, Crop, TextAlign, TextSource};
use deck_core::color::Rgb;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::Range;
use std::time::Duration;

/// At this volume and below, a sound is silent.
pub const SILENT_DB: f32 = -60.0;
/// The loudest a sound can be made.
pub const MAX_DB: f32 = 12.0;
/// How long a new text is seen.
pub const NEW_TEXT: Duration = Duration::from_secs(5);

/// The shortest that a take can be trimmed to.
pub const MIN_LENGTH: Duration = Duration::from_millis(100);

/// The factor for a volume in decibels.
pub fn gain(volume_db: f32) -> f32 {
    if volume_db <= SILENT_DB || volume_db.is_nan() {
        0.0
    } else {
        10_f32.powf(volume_db.min(MAX_DB) / 20.0)
    }
}

/// Everything that is changed. All times are times of the take, so that moving the start moves no text.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Edit {
    /// Where every file begins.
    pub start_ms: u64,
    /// Where every file ends; `None` for the end of the take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
    /// The changes to single videos and sounds, by id; only of those that have some.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tracks: BTreeMap<String, TrackEdit>,
    /// The texts of all videos, from the bottom to the top.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<TextLayer>,
    /// What is drawn on all videos, from the bottom to the top. All of it is below the texts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<MarkLayer>,
    /// How long every video comes up from black, and every sound from silence.
    pub fade_in_ms: u32,
    /// The same at the end.
    pub fade_out_ms: u32,
}

/// The changes to one video or sound.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackEdit {
    /// Not in what is saved. Everything is saved unless this says otherwise, also what is not shown or heard
    /// at first.
    pub is_left_out: bool,
    /// What is cut off a video, before it is turned.
    pub crop: Crop,
    /// How many quarters a video is turned clockwise, from 0 to 3.
    #[serde(skip_serializing_if = "is_zero")]
    pub turn: u8,
    /// Whether left and right of a video change places, before it is turned.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_flipped: bool,
    /// How large it becomes, in percent of its size, as [`Self::percent`] has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u16>,
    /// How a video looks.
    pub look: Look,
    /// How a sound sounds.
    pub sound: SoundEdit,
}

// `serde` gives a reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(turn: &u8) -> bool {
    *turn == 0
}

/// Effects on a video.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// From -1 to 1; 0 changes nothing.
    pub brightness: f32,
    /// From -1 to 1; 0 changes nothing.
    pub contrast: f32,
    /// From -1, without color, to 1; 0 changes nothing.
    pub saturation: f32,
    /// From 0 to 1, which is 5 % of the height.
    pub blur: f32,
}

/// Effects on a sound.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundEdit {
    /// From [`SILENT_DB`] to [`MAX_DB`]; 0 changes nothing.
    pub volume_db: f32,
    /// Take out steady noise.
    pub reduce_noise: bool,
    /// Make soft parts louder and loud ones softer.
    pub even_volume: bool,
}

/// A text on a video. It is on from the picture that begins in the millisecond [`Self::start_ms`] to the one before
/// that of [`Self::end_ms`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLayer {
    /// Its id, different for every text of the edit.
    pub id: String,
    /// The id of the video it is on, and in whose file it is drawn: that of a [`Tile`](super::Tile).
    pub tile: String,
    /// The text; lines are split at line breaks.
    pub text: String,
    /// A font family; empty for the system's sans-serif font.
    #[serde(default)]
    pub font: String,
    /// Bold letters.
    #[serde(default)]
    pub bold: bool,
    /// Slanted letters.
    #[serde(default)]
    pub italic: bool,
    /// The color of the letters.
    pub color: Rgb,
    /// Where lines begin.
    #[serde(default)]
    pub align: TextAlign,
    /// Its center, from 0 at the left to 1 at the right of the cropped video.
    pub x: f32,
    /// Its center, from 0 at the top to 1 at the bottom.
    pub y: f32,
    /// The size of the letters as a part of the height of the video.
    pub height: f32,
    /// The width at which lines wrap, as a part of the width of the video; 0 for never.
    #[serde(default)]
    pub wrap: f32,
    /// What is behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Rgb>,
    /// When it appears.
    pub start_ms: u64,
    /// When it goes.
    pub end_ms: u64,
}

/// Something that is drawn on a video.
///
/// Its places are in pixels of the video as it was recorded, before cropping and turning. So it stays on what it is
/// about, whatever is changed afterwards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkLayer {
    /// Its id, different for every one of the edit.
    pub id: String,
    /// The id of the video it is on, as in [`TextLayer::tile`].
    pub tile: String,
    /// The size of the video whose pixels its places count.
    pub size: (u32, u32),
    /// What it is, and where.
    pub mark: Mark,
    /// When it appears; `None` if it is there from the beginning, wherever that is cut to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    /// When it goes; `None` if it stays to the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
}

impl Edit {
    /// The changes to a video or sound.
    pub fn track(&self, id: &str) -> TrackEdit {
        self.tracks.get(id).copied().unwrap_or_default()
    }

    /// Changes something about a video or sound. What is as recorded is not kept.
    pub fn change_track(&mut self, id: &str, change: impl FnOnce(&mut TrackEdit)) {
        let mut track = self.track(id);
        change(&mut track);
        if track == TrackEdit::default() {
            self.tracks.remove(id);
        } else {
            self.tracks.insert(id.to_owned(), track);
        }
    }

    /// Whether a video or a sound is a part of what is saved. A sound `inside` the file of a video goes with that.
    pub fn is_kept(&self, id: &str, inside: Option<&str>) -> bool {
        !self.track(id).is_left_out && inside.is_none_or(|video| !self.track(video).is_left_out)
    }

    /// Whether nothing is changed.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// What is left of a take of this length. Never outside of it, and empty if the end is before the start.
    pub fn range(&self, length: Duration) -> Range<Duration> {
        let end = self.end_ms.map_or(length, Duration::from_millis);
        let end = end.min(length);
        Duration::from_millis(self.start_ms).min(end)..end
    }

    /// Whether something of a take of this length is cut off.
    pub fn is_trimmed(&self, length: Duration) -> bool {
        self.range(length) != (Duration::ZERO..length)
    }

    /// Lets everything begin at this time, at least [`MIN_LENGTH`] before the end. Where it really begins is
    /// in [`Self::range`].
    pub fn set_start(&mut self, at: Duration, length: Duration) {
        let last = self.range(length).end.saturating_sub(MIN_LENGTH);
        // To the millisecond before, at which a picture that begins at `at` counts as begun.
        self.start_ms = millis(at.min(last));
    }

    /// Lets everything end at this time, at least [`MIN_LENGTH`] after the start.
    pub fn set_end(&mut self, at: Duration, length: Duration) {
        let at = at.max(self.range(length).start + MIN_LENGTH);
        self.end_ms = (at < length).then(|| millis(at));
    }

    /// Cuts nothing off any more.
    pub fn clear_trim(&mut self) {
        self.start_ms = 0;
        self.end_ms = None;
    }

    /// The texts of a video, from the bottom to the top, that say something.
    pub fn texts_of(&self, video: &str) -> impl Iterator<Item = &TextLayer> {
        let own = self.texts.iter().filter(move |text| text.tile == video);
        own.filter(|text| !text.text.trim().is_empty())
    }

    /// What is drawn on a video, from the bottom to the top.
    pub fn marks_of(&self, video: &str) -> impl Iterator<Item = &MarkLayer> {
        self.marks.iter().filter(move |mark| mark.tile == video)
    }

    /// Whether anything of a video looks different within this time of a take of this length, so that its pictures
    /// cannot be copied.
    pub fn is_drawn_on(&self, video: &str, range: &Range<Duration>, length: Duration) -> bool {
        let track = self.track(video);
        let is_within = |start: u64, end: Option<u64>| {
            let end = end.map_or(range.end, |end| Duration::from_millis(end).min(range.end));
            Duration::from_millis(start).max(range.start) < end
        };
        let mut texts = self.texts_of(video);
        let mut marks = self.marks_of(video);
        texts.any(|text| is_within(text.start_ms, Some(text.end_ms)))
            || marks.any(|mark| is_within(mark.start_ms.unwrap_or(0), mark.end_ms))
            || !track.is_seen_as_recorded()
            || self.fades(length).is_within(range)
    }

    /// Whether anything of a sound is different within this time, likewise.
    pub fn is_sound_changed(&self, sound: &str, range: &Range<Duration>, length: Duration) -> bool {
        !self.track(sound).sound.is_none() || self.fades(length).is_within(range)
    }

    /// How a take of this length fades in and out.
    pub(super) fn fades(&self, length: Duration) -> Fades {
        let Range { start, end } = self.range(length);
        let seconds = |millis: u32| f64::from(millis) / 1000.0;
        Fades {
            start: start.as_secs_f64(),
            end: end.as_secs_f64(),
            fade_in: seconds(self.fade_in_ms),
            fade_out: seconds(self.fade_out_ms),
        }
    }

    /// How much of the picture and the sound is there at this time, from 0 to 1, as it fades in and out.
    pub fn fade(&self, length: Duration, at: Duration) -> f32 {
        self.fades(length).at(at.as_secs_f64())
    }
}

/// How something fades in and out, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Fades {
    start: f64,
    end: f64,
    fade_in: f64,
    fade_out: f64,
}

impl Fades {
    /// How much is there at this time.
    pub fn at(self, at: f64) -> f32 {
        let share = |time: f64, fade: f64| match fade > 0.0 {
            true => (time / fade).clamp(0.0, 1.0) as f32,
            false => 1.0,
        };
        share(at - self.start, self.fade_in) * share(self.end - at, self.fade_out)
    }

    /// Whether everything is there all the time.
    pub fn is_none(self) -> bool {
        self.fade_in <= 0.0 && self.fade_out <= 0.0
    }

    /// Whether some of it is not there within this time.
    fn is_within(self, range: &Range<Duration>) -> bool {
        let (start, end) = (range.start.as_secs_f64(), range.end.as_secs_f64());
        (self.fade_in > 0.0 && start < self.start + self.fade_in)
            || (self.fade_out > 0.0 && end > self.end - self.fade_out)
    }
}

impl TrackEdit {
    /// The changes to a video, but whether it is saved.
    pub fn is_seen_as_recorded(&self) -> bool {
        self.crop.is_none() && self.look.is_none() && self.is_upright()
    }

    /// Whether a video is neither turned nor flipped.
    pub fn is_upright(&self) -> bool {
        self.turn.is_multiple_of(4) && !self.is_flipped
    }

    /// How large it becomes, in percent, from 1 to 100. Only [`save_file`](super::save_file) asks for it: whoever draws a
    /// video is told a size.
    pub fn percent(&self) -> u32 {
        u32::from(self.size.unwrap_or(100)).clamp(1, 100)
    }

    /// Makes it as large as this many percent of its size.
    pub fn set_percent(&mut self, percent: u16) {
        self.size = (percent < 100).then_some(percent.max(1));
    }

    /// Whether a video lies on its side, so that its width is its height.
    pub fn is_on_its_side(&self) -> bool {
        !self.turn.is_multiple_of(2)
    }

    /// Turns a video as it is seen by so many quarters, clockwise.
    pub fn turn_by(&mut self, quarters: i32) {
        let turn = i32::from(self.turn % 4) + quarters;
        // It is from 0 to 3.
        self.turn = turn.rem_euclid(4) as u8;
    }

    /// Lets left and right of a video change places as it is seen.
    pub fn flip(&mut self) {
        // A picture that is mirrored after it was turned is one that was turned the other way after it was mirrored.
        self.turn = (4 - self.turn % 4) % 4;
        self.is_flipped = !self.is_flipped;
    }
}

impl Look {
    /// Whether it changes nothing.
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

impl SoundEdit {
    /// Whether it changes nothing.
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

/// The part of a video that is left after cropping, in its own pixels. All of it is even, so that the colors of a
/// video, which are kept for two by two pixels, can be cut there as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptPart {
    /// Pixels cut off at the left.
    pub x: u32,
    /// Pixels cut off at the top.
    pub y: u32,
    /// Its size.
    pub size: CanvasSize,
}

/// The time at which a picture begins within the millisecond after this one, or else the same time. Edits count in
/// milliseconds, and pictures rarely begin with one.
pub(super) fn picture_within(at: Duration, rate: FrameRate) -> Duration {
    let last = at + Duration::from_millis(1) - Duration::from_nanos(1);
    rate.time_of(rate.index_at(last)).max(at)
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// A video as an [`Edit`] knows it, whatever it belongs to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditedVideo<'a> {
    /// What the edit calls it, in [`Edit::tracks`] and [`TextLayer::tile`].
    pub id: &'a str,
    /// Its own size and rate. Times are counted in its pictures.
    pub picture: PictureInfo,
}

impl EditedVideo<'_> {
    /// Its size before cropping. Even, as encoders need it.
    pub fn whole(&self) -> CanvasSize {
        let even = |side: u32| (side / 2).max(1) * 2;
        CanvasSize::new(even(self.picture.width), even(self.picture.height))
    }

    /// What is left of it after cropping. A crop falls on whole pixels, or what is left would be blurred.
    pub fn kept(&self, edit: &Edit) -> KeptPart {
        let crop = edit.track(self.id).crop;
        let whole = self.whole();
        let along = |size: u32, from: f32, to: f32| {
            // To the nearest even number. What is no number cuts nothing off.
            let cut = |part: f32| {
                let half = f64::from(size) * f64::from(part.clamp(0.0, 1.0)) / 2.0;
                half.round() as u32 * 2
            };
            let start = cut(from).min(size - 2);
            (start, (size - cut(to)).max(start + 2) - start)
        };
        let (x, width) = along(whole.width, crop.left, crop.right);
        let (y, height) = along(whole.height, crop.top, crop.bottom);
        KeptPart {
            x,
            y,
            size: CanvasSize::new(width, height),
        }
    }

    /// The crop that leaves exactly [`Self::kept`].
    pub(super) fn crop(&self, edit: &Edit) -> Crop {
        let (whole, kept) = (self.whole(), self.kept(edit));
        let part = |pixels: u32, all: u32| pixels as f32 / all as f32;
        Crop {
            left: part(kept.x, whole.width),
            top: part(kept.y, whole.height),
            right: part(whole.width - kept.x - kept.size.width, whole.width),
            bottom: part(whole.height - kept.y - kept.size.height, whole.height),
        }
    }

    /// Its size after cropping and turning, in its own pixels, as it is saved.
    pub fn canvas(&self, edit: &Edit) -> CanvasSize {
        let CanvasSize { width, height } = self.kept(edit).size;
        match edit.track(self.id).is_on_its_side() {
            true => CanvasSize::new(height, width),
            false => CanvasSize::new(width, height),
        }
    }

    /// Where the places of something that is drawn on it are on its [canvas](Self::canvas). They are counted in pixels
    /// of a video of this size.
    pub fn places(&self, edit: &Edit, size: (u32, u32)) -> Affine {
        let (whole, kept) = (self.whole(), self.kept(edit));
        places(
            size,
            whole,
            (kept.x, kept.y, kept.size),
            &edit.track(self.id),
        )
    }

    /// Pictures per second.
    pub fn rate(&self) -> FrameRate {
        self.picture.fps.unwrap_or(FrameRate::FPS_60)
    }

    /// When the picture begins that is on at this time.
    pub fn picture_time(&self, at: Duration) -> Duration {
        self.rate().time_of(self.rate().index_at(at))
    }
}

/// Where the pixels of a video of this `size` go when it is made as large as `whole`, and what is left of that after
/// cropping is flipped and turned.
pub(super) fn places(
    size: (u32, u32),
    whole: CanvasSize,
    (left, top, kept): (u32, u32, CanvasSize),
    track: &TrackEdit,
) -> Affine {
    let share = |whole: u32, size: u32| f64::from(whole) / f64::from(size.max(1));
    let (across, down) = (share(whole.width, size.0), share(whole.height, size.1));
    let (width, height) = (f64::from(kept.width), f64::from(kept.height));
    Affine::of(|(x, y)| {
        let (x, y) = (x * across - f64::from(left), y * down - f64::from(top));
        let x = if track.is_flipped { width - x } else { x };
        match track.turn % 4 {
            1 => (height - y, x),
            2 => (width - x, height - y),
            3 => (y, width - x),
            _ => (x, y),
        }
    })
}

impl MarkLayer {
    /// A new one on a video of this size, from the beginning to the end.
    pub fn new(video: &str, size: (u32, u32), mark: Mark) -> Self {
        Self {
            id: crate::scene::new_id("mark"),
            tile: video.to_owned(),
            size,
            mark,
            start_ms: None,
            end_ms: None,
        }
    }

    /// The same as another one.
    #[must_use]
    pub fn copied(&self) -> Self {
        Self {
            id: crate::scene::new_id("mark"),
            ..self.clone()
        }
    }

    /// Whether it is on in the picture that begins at this time.
    pub fn is_on(&self, picture: Duration) -> bool {
        let at = millis(picture);
        self.start_ms.is_none_or(|start| start <= at) && self.end_ms.is_none_or(|end| at < end)
    }

    /// When it is on in a take of this length.
    pub fn time(&self, length: Duration) -> Range<Duration> {
        let start = self.start_ms.map_or(Duration::ZERO, Duration::from_millis);
        let end = self.end_ms.map_or(length, Duration::from_millis);
        start.min(length)..end.min(length).max(start.min(length))
    }
}

impl TextLayer {
    /// A new one at this time, for [`NEW_TEXT`] or as long as there is something: white on black, in the middle
    /// near the bottom.
    pub fn new(video: &str, at: Duration, length: Duration) -> Self {
        Self {
            id: crate::scene::new_id("text"),
            tile: video.to_owned(),
            text: "Text".to_owned(),
            font: String::new(),
            bold: false,
            italic: false,
            color: Rgb::new(255, 255, 255),
            align: TextAlign::Center,
            x: 0.5,
            y: 0.9,
            height: 0.05,
            wrap: 0.0,
            background: Some(Rgb::new(0, 0, 0)),
            start_ms: millis(at),
            end_ms: millis((at + NEW_TEXT).min(length)),
        }
    }

    /// The same as another one.
    #[must_use]
    pub fn copied(&self) -> Self {
        Self {
            id: crate::scene::new_id("text"),
            ..self.clone()
        }
    }

    /// Whether it is on in the picture that begins at this time.
    pub fn is_on(&self, picture: Duration) -> bool {
        (self.start_ms..self.end_ms).contains(&millis(picture))
    }

    /// How large its letters are on a video of this size, in pixels.
    pub fn letters(&self, canvas: CanvasSize) -> u32 {
        // What is no number becomes zero.
        letter_size((self.height * canvas.height as f32).round() as u32)
    }

    /// The space between its letters and the edge of its box.
    pub(super) fn padding(letters: u32) -> f32 {
        (letters as f32 / 4.0).round()
    }

    /// Lets its lines wrap so that its box has this width, in pixels of a video of this size.
    pub fn wrap_box(&mut self, width: f32, canvas: CanvasSize) {
        let letters = self.letters(canvas);
        // Narrower than a letter it would be a column.
        let inner = (width - 2.0 * Self::padding(letters)).max(letters as f32);
        self.wrap = inner / canvas.width.max(1) as f32;
    }

    /// What is drawn on a video of this size. Its lines break the same in every picture of the video, as one of
    /// another size is made from it.
    pub(super) fn source(&self, canvas: CanvasSize) -> TextSource {
        TextSource {
            text: self.text.clone(),
            font: self.font.clone(),
            size: self.letters(canvas),
            bold: self.bold,
            italic: self.italic,
            color: self.color,
            align: self.align,
            wrap_width: match self.wrap > 0.0 {
                true => ((self.wrap * canvas.width as f32).round() as u32).max(1),
                false => 0,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn the_range_stays_in_the_take() {
        let mut edit = Edit::default();
        assert_eq!(edit.range(9 * SECOND), Duration::ZERO..9 * SECOND);
        edit.start_ms = 2000;
        edit.end_ms = Some(20_000);
        assert_eq!(edit.range(9 * SECOND), 2 * SECOND..9 * SECOND);
        edit.end_ms = Some(1000);
        assert!(edit.range(9 * SECOND).is_empty());
    }

    #[test]
    fn a_trim_keeps_its_order_and_a_shortest_length() {
        let mut edit = Edit::default();
        assert!(!edit.is_trimmed(9 * SECOND));
        edit.set_start(SECOND + SECOND / 60, 9 * SECOND);
        edit.set_end(4 * SECOND, 9 * SECOND);
        assert_eq!((edit.start_ms, edit.end_ms), (1016, Some(4000)));
        assert!(edit.is_trimmed(9 * SECOND));
        // One cannot pass the other.
        edit.set_start(8 * SECOND, 9 * SECOND);
        assert_eq!(edit.start_ms, 3900);
        edit.set_end(Duration::ZERO, 9 * SECOND);
        assert_eq!(edit.end_ms, Some(4000));
        // The end of the take is no trim, however it is reached.
        edit.set_end(20 * SECOND, 9 * SECOND);
        assert_eq!(edit.end_ms, None);
        edit.clear_trim();
        assert!(edit.is_empty());
        // One that is shorter than the shortest is left as it is.
        edit.set_start(SECOND, SECOND / 20);
        edit.set_end(SECOND / 40, SECOND / 20);
        assert!(edit.is_empty());
    }

    #[test]
    fn a_picture_begins_within_its_millisecond() {
        let film = FrameRate::new(24_000, 1001).unwrap();
        for rate in [FrameRate::FPS_60, FrameRate::FPS_30, film] {
            for index in 0..5000 {
                let at = rate.time_of(index);
                let kept = Duration::from_millis(millis(at));
                assert_eq!(picture_within(kept, rate), at, "{index} of {rate}");
            }
        }
        // None does here.
        let at = Duration::from_millis(1010);
        assert_eq!(picture_within(at, FrameRate::FPS_60), at);
    }

    #[test]
    fn what_is_changed_cannot_be_copied() {
        const ALL: Range<Duration> = Duration::ZERO..Duration::from_secs(9);
        let length = 9 * SECOND;
        let mut edit = Edit::default();
        let drawn = |edit: &Edit, range| edit.is_drawn_on("a", &range, length);
        let sound = |edit: &Edit, range| edit.is_sound_changed("a/0", &range, length);
        assert!(!drawn(&edit, ALL) && !sound(&edit, ALL));
        edit.change_track("a", |track| track.look.blur = 0.1);
        assert!(drawn(&edit, ALL) && !sound(&edit, ALL));
        assert!(!edit.is_drawn_on("b", &ALL, length));
        edit.change_track("a", |track| *track = TrackEdit::default());
        edit.change_track("a", |track| track.crop.top = 0.1);
        assert!(drawn(&edit, ALL) && !edit.track("a").is_seen_as_recorded());
        edit.change_track("a", |track| track.crop.top = 0.0);
        edit.change_track("a/0", |track| track.sound.volume_db = -3.0);
        assert!(!drawn(&edit, ALL) && sound(&edit, ALL));
        // A fade is on everything, but only where it is.
        edit = Edit {
            start_ms: 1000,
            fade_in_ms: 500,
            ..Edit::default()
        };
        assert!(drawn(&edit, SECOND..2 * SECOND) && sound(&edit, SECOND..2 * SECOND));
        assert!(!drawn(&edit, 2 * SECOND..length));
        (edit.fade_in_ms, edit.fade_out_ms) = (0, 500);
        assert!(!drawn(&edit, SECOND..8 * SECOND) && sound(&edit, 2 * SECOND..length));
    }

    #[test]
    fn fades_begin_and_end_with_the_range() {
        let edit = Edit {
            start_ms: 1000,
            end_ms: Some(9000),
            fade_in_ms: 1000,
            fade_out_ms: 2000,
            ..Edit::default()
        };
        let fade = |ms| edit.fade(10 * SECOND, Duration::from_millis(ms));
        let found = [1000, 1500, 2000, 7000, 8000, 9000].map(fade);
        assert_eq!(found, [0.0, 0.5, 1.0, 1.0, 0.5, 0.0]);
        assert_eq!(Edit::default().fade(SECOND, Duration::ZERO), 1.0);
    }

    #[test]
    fn volumes() {
        assert_eq!(
            [gain(0.0), gain(SILENT_DB), gain(f32::NAN)],
            [1.0, 0.0, 0.0]
        );
        assert!((gain(-6.0) - 0.501).abs() < 0.001);
        assert_eq!(gain(90.0), gain(MAX_DB));
    }

    #[test]
    fn only_what_was_changed_is_kept() {
        let mut edit = Edit::default();
        edit.change_track("Game", |track| track.sound.reduce_noise = true);
        assert!(!edit.is_empty());
        let text = serde_json::to_string(&edit).unwrap();
        assert_eq!(serde_json::from_str::<Edit>(&text).unwrap(), edit);
        edit.change_track("Game", |track| track.sound.reduce_noise = false);
        assert!(edit.is_empty());
    }

    #[test]
    fn a_sound_goes_with_its_video() {
        let mut edit = Edit::default();
        assert!(edit.is_kept("Game/0", Some("Game")));
        edit.change_track("Game", |track| track.is_left_out = true);
        assert!(!edit.is_kept("Game", None) && !edit.is_kept("Game/0", Some("Game")));
        assert!(edit.is_kept("Music", None));
        edit.change_track("Game", |track| track.is_left_out = false);
        edit.change_track("Game/0", |track| track.is_left_out = true);
        assert!(edit.is_kept("Game", None) && !edit.is_kept("Game/0", Some("Game")));
    }

    #[test]
    fn a_cropped_video_is_even() {
        let video = EditedVideo {
            id: "a",
            picture: PictureInfo {
                width: 640,
                height: 480,
                fps: None,
            },
        };
        let mut edit = Edit::default();
        assert_eq!(video.canvas(&edit), CanvasSize::new(640, 480));
        edit.change_track("a", |track| track.crop.right = 0.5);
        assert_eq!(video.canvas(&edit), CanvasSize::new(320, 480));
        edit.change_track("a", |track| track.crop.left = 0.7);
        assert_eq!(video.canvas(&edit), CanvasSize::new(2, 480));
        // It falls on whole pixels, two by two.
        let crop = Crop {
            left: 0.1003,
            top: 0.33,
            right: 0.0,
            bottom: f32::NAN,
        };
        edit.change_track("a", |track| track.crop = crop);
        let kept = video.kept(&edit);
        assert_eq!((kept.x, kept.y), (64, 158));
        assert_eq!(kept.size, CanvasSize::new(576, 322));
        assert_eq!(video.crop(&edit).left, 0.1);
        let odd = EditedVideo {
            picture: PictureInfo {
                width: 641,
                height: 1,
                fps: None,
            },
            ..video
        };
        assert_eq!(odd.canvas(&Edit::default()), CanvasSize::new(640, 2));
    }

    #[test]
    fn a_text_is_on_from_its_first_picture_to_its_last() {
        let rate = FrameRate::FPS_60;
        let mut text = TextLayer::new("a", rate.time_of(61), 9 * SECOND);
        assert_eq!((text.start_ms, text.end_ms), (1016, 6016));
        let on: Vec<_> = (0..500).filter(|n| text.is_on(rate.time_of(*n))).collect();
        assert_eq!((on[0], on.len()), (61, 300));
        // It is not longer than what it is on.
        text = TextLayer::new("a", 8 * SECOND, 9 * SECOND);
        assert_eq!((text.start_ms, text.end_ms), (8000, 9000));
        assert_ne!(text.id, text.copied().id);

        let mut edit = Edit::default();
        edit.texts.push(text);
        let on = |edit: &Edit, video, range| edit.is_drawn_on(video, &range, 9 * SECOND);
        assert!(on(&edit, "a", Duration::ZERO..9 * SECOND));
        assert!(!on(&edit, "b", Duration::ZERO..9 * SECOND));
        assert!(!on(&edit, "a", Duration::ZERO..8 * SECOND));
        edit.texts[0].text = " \n".into();
        assert!(!on(&edit, "a", Duration::ZERO..9 * SECOND));
    }

    #[test]
    fn a_text_has_the_size_of_its_video() {
        let mut text = TextLayer::new("a", Duration::ZERO, SECOND);
        let (small, large) = (CanvasSize::new(640, 360), CanvasSize::new(1280, 720));
        assert_eq!((text.letters(small), text.letters(large)), (18, 36));
        assert_eq!(text.source(large).wrap_width, 0);
        text.wrap_box(658.0, large);
        assert_eq!(text.source(large).wrap_width, 640);
        // Nonsense from a file does no harm.
        (text.height, text.wrap) = (f32::MAX, -5.0);
        assert_eq!(text.source(small).size, 1000);
        assert_eq!(text.source(small).wrap_width, 0);
        text.height = -1.0;
        assert_eq!(text.letters(small), 4);
    }

    #[test]
    fn an_edit_of_the_version_before_is_read() {
        let old = r##"{"start_ms": 1016, "end_ms": 9000, "fade_in_ms": 0, "fade_out_ms": 0,
            "tracks": {"Game": {"is_left_out": true}}}"##;
        let edit: Edit = serde_json::from_str(old).unwrap();
        assert!(edit.texts.is_empty() && edit.track("Game").is_left_out);
        // One with as little as a text can have.
        let old = r##"{"texts": [{"id": "1", "tile": "Game", "text": "Hi", "color": "#ffffff",
            "x": 0.5, "y": 0.5, "height": 0.1, "start_ms": 0, "end_ms": 5}]}"##;
        let edit: Edit = serde_json::from_str(old).unwrap();
        assert_eq!((edit.texts[0].wrap, edit.texts[0].background), (0.0, None));
        let text = serde_json::to_string(&edit).unwrap();
        assert_eq!(serde_json::from_str::<Edit>(&text).unwrap(), edit);
    }
}
