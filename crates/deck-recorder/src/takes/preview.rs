//! The moving preview of a recording in the list: ten small pictures of each of its videos, a tenth of
//! its length apart, made once and kept in the cache folder.
//!
//! To be written (package 2): [`preview`] and [`cached_preview`]. The signatures are final.

use super::media::Media;
use super::take::Take;
use crate::error::RecorderError;
use deck_core::media::VideoFrame;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// How many pictures a preview has per video: at 0 %, 10 % and so on up to 90 % of the length.
pub const PREVIEW_PICTURES: usize = 10;
/// How long each is shown.
pub const PREVIEW_STEP: Duration = Duration::from_secs(1);

/// The pictures of one video.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewTile {
    /// The id of the [`Tile`](super::Tile).
    pub id: String,
    /// [`PREVIEW_PICTURES`] of them, BGRA, with the longer side at most 320 pixels.
    pub pictures: Vec<VideoFrame>,
}

/// The pictures of a recording.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Preview {
    /// The videos that are on at first, in the order of the take, without those that cannot be read. They
    /// go into the cells of [`Layout::Grid`](super::Layout::Grid). Empty for a recording of sounds only.
    pub tiles: Vec<PreviewTile>,
}

impl Preview {
    /// Which picture is on after this time.
    pub fn index_at(shown_for: Duration) -> usize {
        let steps = shown_for.as_millis() / PREVIEW_STEP.as_millis();
        (steps % PREVIEW_PICTURES as u128) as usize
    }
}

/// What was made before and still fits the files. `None` if it has to be made. It reads files, so it
/// blocks, but needs no ffmpeg.
///
/// To be written by package 2.
pub fn cached_preview(take: &Take, cache: &Path) -> Option<Preview> {
    let _ = (take, cache);
    None
}

/// Makes the pictures and keeps them in the folder `cache`. It may take seconds; `stop` ends it early,
/// with [`RecorderError::Closed`] and nothing kept.
///
/// To be written by package 2.
pub fn preview(
    media: &dyn Media,
    take: &Take,
    cache: &Path,
    stop: &AtomicBool,
) -> Result<Preview, RecorderError> {
    let _ = (media, take, cache, stop);
    Err(RecorderError::NotYet("a preview of a recording"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_on_every_second_and_starts_over() {
        let at = |ms| Preview::index_at(Duration::from_millis(ms));
        assert_eq!(
            [at(0), at(999), at(1000), at(9999), at(10_000)],
            [0, 0, 1, 9, 0]
        );
    }
}
