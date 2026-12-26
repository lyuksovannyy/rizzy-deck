//! Small pictures of a whole video, kept in memory: what is seen while dragging, and the timeline.
//!
//! To be written (package 2): making them, with [`Media::key_pictures`](super::Media::key_pictures).

use deck_core::media::VideoFrame;
use std::time::Duration;

/// Pictures of one video at equal distances from the start of the take, without what the edit changes.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyPictures {
    /// The time between two of them.
    pub every: Duration,
    /// The pictures; the `n`th is at `n * every`.
    pub pictures: Vec<VideoFrame>,
}

impl KeyPictures {
    /// The last one that is not later than this time.
    pub fn at(&self, at: Duration) -> Option<&VideoFrame> {
        let index = (at.as_micros()).checked_div(self.every.as_micros())?;
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        self.pictures.get(index).or(self.pictures.last())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::media::PixelFormat;

    #[test]
    fn the_closest_one_before() {
        let picture = |n: u8| {
            let data = vec![n; 4];
            VideoFrame::packed(1, 1, PixelFormat::Bgra8, data, Duration::ZERO).unwrap()
        };
        let mut strip = KeyPictures {
            every: Duration::from_secs(2),
            pictures: vec![picture(0), picture(1), picture(2)],
        };
        for (ms, wanted) in [(0, 0), (1999, 0), (2000, 1), (5000, 2), (90_000, 2)] {
            let found = strip.at(Duration::from_millis(ms)).unwrap();
            assert_eq!(found, &picture(wanted), "{ms}");
        }
        strip.every = Duration::ZERO;
        assert_eq!(strip.at(Duration::ZERO), None);
    }
}
