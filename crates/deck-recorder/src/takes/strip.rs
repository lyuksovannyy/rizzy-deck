//! Small pictures of a whole video, kept in memory: what is seen while dragging, and the timeline.

use super::media::{KeyAsk, Media, Stopper};
use super::take::Tile;
use crate::error::RecorderError;
use crate::scene::CanvasSize;
use deck_core::media::VideoFrame;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

/// The longer side of a small picture is at most this.
pub(super) const SMALL: u32 = 320;

/// Pictures of one video at equal distances from the start of the take, without what the edit changes.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyPictures {
    /// The time between two of them.
    pub every: Duration,
    /// The pictures; the `n`th is at `n * every`. They end where the video does.
    pub pictures: Vec<VideoFrame>,
}

impl KeyPictures {
    /// The last one that is not later than this time.
    pub fn at(&self, at: Duration) -> Option<&VideoFrame> {
        let index = (at.as_micros()).checked_div(self.every.as_micros())?;
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        self.pictures.get(index).or(self.pictures.last())
    }

    /// Reads them. `halt` ends it from another thread, with [`RecorderError::Closed`].
    pub(super) fn read(
        media: &dyn Media,
        tile: &Tile,
        every: Duration,
        halt: &Halt,
    ) -> Result<Self, RecorderError> {
        let mut pictures: Vec<VideoFrame> = Vec::new();
        let time_of = |index: usize| every.saturating_mul(u32::try_from(index).unwrap_or(u32::MAX));
        let mut problem = None;
        for (n, part) in tile.parts.iter().enumerate() {
            let until = tile.parts.get(n + 1).map(|next| next.from);
            // There may be no picture at all within a short part.
            if until.is_some_and(|until| time_of(pictures.len()) >= until) {
                continue;
            }
            let Some(info) = part.picture else {
                continue;
            };
            let ask = KeyAsk {
                file: part.file.clone(),
                file_start: part.file_start,
                every,
                size: within((info.width, info.height), (SMALL, SMALL)),
            };
            let mut index = 0;
            let mut read = || -> Result<(), RecorderError> {
                let mut stream = media.key_pictures(&ask)?;
                halt.watch(stream.stopper());
                while until.is_none_or(|until| time_of(index) < until)
                    && let Some(picture) = stream.next()?
                {
                    // The last picture of a part stays on until the next part.
                    if index >= pictures.len() || time_of(index) >= part.from {
                        pictures.truncate(index);
                        pictures.push(picture);
                    }
                    index += 1;
                }
                Ok(())
            };
            let result = read();
            if halt.is_set() {
                return Err(RecorderError::Closed);
            }
            if let Err(error) = result {
                problem.get_or_insert(error);
            }
            // The next part has its own places.
            if let Some(until) = until
                && let Some(last) = pictures.last().cloned()
            {
                while time_of(pictures.len()) < until {
                    let at = time_of(pictures.len());
                    pictures.push(last.clone().with_pts(at));
                }
            }
        }
        match (pictures.is_empty(), problem) {
            (true, Some(error)) => Err(error),
            (true, None) => Err(RecorderError::NothingToPlay),
            (false, _) => Ok(Self { every, pictures }),
        }
    }
}

/// The largest size of this shape within a box, with even sides and never larger than it is.
pub(super) fn within((width, height): (u32, u32), (most_x, most_y): (u32, u32)) -> CanvasSize {
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = (f64::from(most_x) / width).min(f64::from(most_y) / height);
    let side = |len: f64| (((len * scale.min(1.0)) / 2.0).round() as u32).max(1) * 2;
    CanvasSize::new(side(width), side(height))
}

/// Ends what a thread reads, from another one, whatever that has open at the moment.
#[derive(Debug, Clone, Default)]
pub(super) struct Halt(Arc<Mutex<Halted>>);

#[derive(Debug, Default)]
struct Halted {
    is_set: bool,
    /// The streams that are open: two at most, as one is opened before the last one ends.
    open: Vec<Stopper>,
}

impl Halt {
    pub fn set(&self) {
        let mut state = self.0.lock();
        state.is_set = true;
        for stopper in state.open.drain(..) {
            stopper.stop();
        }
    }

    pub fn is_set(&self) -> bool {
        self.0.lock().is_set
    }

    /// This was opened just now.
    pub fn watch(&self, stopper: Stopper) {
        let mut state = self.0.lock();
        if state.is_set {
            stopper.stop();
        } else {
            if state.open.len() == 2 {
                state.open.remove(0);
            }
            state.open.push(stopper);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::takes::fake::{FakeFile, FakeMedia, picture_number, take};
    use deck_core::media::PixelFormat;

    const SECOND: Duration = Duration::from_secs(1);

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

    #[test]
    fn a_video_of_two_files_has_one_strip() {
        let mut take = take(&[(1920, 1080)], 0);
        let first = take.tiles[0].parts[0].clone();
        let mut second = first.clone();
        second.file = "/take/second.mkv".into();
        second.from = 5 * SECOND;
        take.tiles[0].parts.push(second.clone());
        let media = FakeMedia::of(&take);
        media.change(&first.file, |file| file.end = 3 * SECOND);
        // One that says whose picture it is.
        media.add(
            &second.file,
            FakeFile {
                start: 2 * SECOND,
                ..FakeFile::video(1920, 1080)
            },
        );
        let read = || KeyPictures::read(&media, &take.tiles[0], SECOND, &Halt::default());
        let strip = read().unwrap();
        let found: Vec<_> = strip.pictures.iter().map(picture_number).collect();
        let first_file = [0, 60, 120, 120, 120].map(Some);
        let second_file = [180, 240, 300, 360, 420].map(Some);
        assert_eq!(found, [first_file, second_file].concat());
        assert_eq!(strip.pictures[0].width(), SMALL);
        assert_eq!(strip.pictures[0].height(), 180);

        // One of the files is broken: the other one is still there. Both are: that is an error.
        media.change(&first.file, |file| file.broken = Some("Oh no".into()));
        assert_eq!(picture_number(&read().unwrap().pictures[9]), Some(420));
        media.change(&second.file, |file| file.broken = Some("Oh no".into()));
        assert!(matches!(read(), Err(RecorderError::Ffmpeg { .. })));
        let halt = Halt::default();
        halt.set();
        let stopped = KeyPictures::read(&media, &take.tiles[0], SECOND, &halt);
        assert!(matches!(stopped, Err(RecorderError::Closed)));
        assert_eq!(media.open_streams(), 0);
    }

    #[test]
    fn small_sizes_keep_the_shape() {
        let small = |width, height| {
            let size = within((width, height), (SMALL, SMALL));
            (size.width, size.height)
        };
        assert_eq!(small(3440, 1440), (320, 134));
        assert_eq!(small(1080, 1920), (180, 320));
        assert_eq!(small(64, 48), (64, 48));
        assert_eq!(small(5000, 1), (320, 2));
    }
}
