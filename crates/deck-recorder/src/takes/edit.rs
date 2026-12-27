//! What the user changes about a recording, and one video drawn with it.
//!
//! There is no canvas with all videos: each is saved as a file of its own, with its own crop, look and
//! texts. Only the trim and the fades are the same for all, so that the files stay in sync.
//!
//! What saving can do so far is the trim and leaving things out; [`Edit::not_yet_saved`] names the rest.
//!
//! To be written: texts and fades in [`scene`]. The signatures are final.

use super::take::Tile;
use crate::pacing::FrameRate;
use crate::scene::{
    CanvasSize, Crop, FitMode, ItemId, ItemSize, Position, Rotation, Scene, SceneId, SceneItem,
    SourceSpec, TextAlign,
};
use deck_core::color::Rgb;
use deck_core::media::SourceId;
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
    /// What is cut off a video.
    pub crop: Crop,
    /// How a video looks.
    pub look: Look,
    /// How a sound sounds.
    pub sound: SoundEdit,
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

/// A text on a video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLayer {
    /// Its id, different for every text of the edit.
    pub id: String,
    /// The id of the [`Tile`] it is on, and in whose file it is drawn.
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

    /// The first thing in it that cannot be saved in this version, for the user. Leaving it out of the files
    /// without a word would be wrong.
    pub fn not_yet_saved(&self) -> Option<&'static str> {
        let has = |test: fn(&TrackEdit) -> bool| {
            let mut kept = self.tracks.values().filter(|track| !track.is_left_out);
            kept.any(test)
        };
        let all = [
            (!self.texts.is_empty(), "saving texts"),
            (self.fade_in_ms > 0 || self.fade_out_ms > 0, "saving fades"),
            (has(|track| track.crop != Crop::default()), "saving a crop"),
            (
                has(|track| track.look != Look::default()),
                "saving effects on a video",
            ),
            (
                has(|track| track.sound != SoundEdit::default()),
                "saving effects on a sound",
            ),
        ];
        let mut found = all.into_iter().filter(|(is_there, _)| *is_there);
        found.next().map(|(_, what)| what)
    }

    /// How much of the picture and the sound is there at this time, from 0 to 1, as it fades in and out.
    pub fn fade(&self, length: Duration, at: Duration) -> f32 {
        let Range { start, end } = self.range(length);
        let share = |time: Duration, fade_ms: u32| match fade_ms {
            0 => 1.0,
            fade => (time.as_secs_f32() * 1000.0 / fade as f32).min(1.0),
        };
        let fade_in = share(at.saturating_sub(start), self.fade_in_ms);
        fade_in * share(end.saturating_sub(at), self.fade_out_ms)
    }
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

/// The size of a video after cropping, in its own pixels, as it is saved. Even, as encoders need it. `None`
/// if the size of the video is not known.
pub fn canvas(edit: &Edit, tile: &Tile) -> Option<CanvasSize> {
    let (width, height) = tile.size()?;
    let crop = edit.track(&tile.id).crop;
    let left = |size: u32, a: f32, b: f32| {
        let kept = 1.0 - f64::from(a.clamp(0.0, 1.0)) - f64::from(b.clamp(0.0, 1.0));
        // To the nearest even number.
        let half = (f64::from(size) * kept.max(0.0) / 2.0).round() as u32;
        half.max(1) * 2
    };
    Some(CanvasSize::new(
        left(width, crop.left, crop.right),
        left(height, crop.top, crop.bottom),
    ))
}

/// What a scene of [`scene`] calls the picture of a video. Only a key for the `frame_of` of
/// [`Compositor::render`](crate::Compositor::render); it is never opened or saved.
pub fn tile_source(id: &str) -> SourceSpec {
    SourceSpec::Window {
        id: SourceId::new(format!("take:{id}")),
        title: String::new(),
    }
}

/// One video as it is at this time, with its crop, its texts and the fades; for the player and for saving
/// alike, so that they cannot differ. `length` is that of the take. The look is not in it: that is applied to
/// the picture before ([`apply_look`](super::apply_look)).
///
/// The canvas is [`canvas`]. A smaller picture is made by rendering the scene in a smaller size, so that
/// lines of text break the same. The ids of the items are the same every time, as the compositor remembers
/// them.
///
/// `None` if the size of the video is not known.
///
/// So far without texts (package 6) and fades (package 4).
pub fn scene(edit: &Edit, tile: &Tile, length: Duration, at: Duration) -> Option<Scene> {
    let _ = (length, at);
    let canvas = canvas(edit, tile)?;
    let fps = tile.parts.iter().filter_map(|part| part.picture?.fps);
    let fps = fps.max_by(|a, b| a.as_f64().total_cmp(&b.as_f64()));
    let video = SceneItem {
        id: ItemId::new("video"),
        position: Position::default(),
        size: ItemSize {
            width: canvas.width as f32,
            height: canvas.height as f32,
        },
        crop: edit.track(&tile.id).crop,
        rotation: Rotation::None,
        // A part of another shape is not distorted.
        fit: FitMode::Contain,
        ..SceneItem::new(tile_source(&tile.id), 0.0, 0.0, 0.0, 0.0)
    };
    Some(Scene {
        id: SceneId::new("take"),
        name: String::new(),
        canvas,
        fps: fps.unwrap_or(FrameRate::FPS_60),
        background: Rgb::new(0, 0, 0),
        items: vec![video],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Compositor;
    use crate::takes::fake::take;
    use deck_core::media::{PixelFormat, VideoFrame};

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
    fn what_cannot_be_saved_is_named() {
        let mut edit = Edit {
            start_ms: 5,
            ..Edit::default()
        };
        edit.change_track("a", |track| track.is_left_out = true);
        assert_eq!(edit.not_yet_saved(), None);
        edit.change_track("b", |track| track.look.blur = 0.5);
        assert_eq!(edit.not_yet_saved(), Some("saving effects on a video"));
        // It is not in the files.
        edit.change_track("b", |track| track.is_left_out = true);
        assert_eq!(edit.not_yet_saved(), None);
        edit.fade_in_ms = 1;
        assert_eq!(edit.not_yet_saved(), Some("saving fades"));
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
    fn a_video_is_drawn_with_its_crop() {
        let take = take(&[(640, 480)], 0);
        let tile = &take.tiles[0];
        let mut edit = Edit::default();
        assert_eq!(canvas(&edit, tile), Some(CanvasSize::new(640, 480)));
        edit.change_track(&tile.id, |track| track.crop.right = 0.5);
        assert_eq!(canvas(&edit, tile), Some(CanvasSize::new(320, 480)));
        edit.change_track(&tile.id, |track| track.crop.left = 0.7);
        assert_eq!(canvas(&edit, tile), Some(CanvasSize::new(2, 480)));

        edit.change_track(&tile.id, |track| track.crop.left = 0.0);
        let scene = scene(&edit, tile, SECOND, Duration::ZERO).unwrap();
        // White at the left, black at the right.
        let row = [[255; 4 * 320], [0; 4 * 320]].concat();
        let whole = row.repeat(480);
        let whole = VideoFrame::packed(640, 480, PixelFormat::Bgra8, whole, Duration::ZERO);
        let whole = whole.unwrap();
        let source = tile_source(&tile.id);
        let size = CanvasSize::new(80, 120);
        let drawn = Compositor::new().render(&scene, size, Duration::ZERO, |asked| {
            (*asked == source).then(|| whole.clone())
        });
        assert_eq!((drawn.width(), drawn.height()), (80, 120));
        assert!(drawn.data().iter().all(|byte| *byte == 255));
    }
}
