//! Small pictures of what can be recorded apart.
//!
//! What is chosen is shown live, a few times a second: it is open for the recording anyway. Of
//! everything else there is one picture, taken one after the other, so that a page with thirty windows
//! does not capture thirty windows.

use crate::bridge;
use crate::services::{Media, MediaError};
use deck_core::flume::{self, RecvTimeoutError, Sender};
use deck_core::media::{PixelFormat, SourceId, VideoFrame};
use gpui_kit::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The larger side of a picture, in pixels. Twice what a card has.
const SIDE: u32 = 400;
/// How often a live picture changes.
const PACE: Duration = Duration::from_millis(300);
/// How long a source that is opened for one picture may take for it.
const PATIENCE: Duration = Duration::from_secs(4);
/// How long to wait before a source that ended is opened again.
const RETRY: Duration = Duration::from_secs(2);

/// Those that only take one picture wait for each other.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// What a thread has to say about its source.
enum Seen {
    Picture {
        picture: Arc<RenderImage>,
        size: (u32, u32),
    },
    /// Why there is none, unless the card says it: the source is not shared.
    Nothing(Option<String>),
}

/// The picture of one source, as long as this lives.
pub struct Thumb {
    picture: Option<Arc<RenderImage>>,
    /// Pictures that were shown. The window keeps them in memory until it is told.
    old: Vec<Arc<RenderImage>>,
    /// The size of the source itself.
    pub size: Option<(u32, u32)>,
    pub error: Option<String>,
    pub is_live: bool,
    ended: Arc<AtomicBool>,
    _seen: Task<()>,
}

impl Thumb {
    pub fn new(media: &Media, id: &SourceId, is_live: bool, cx: &mut Context<Self>) -> Self {
        let (sender, seen) = flume::bounded(1);
        let ended = Arc::<AtomicBool>::default();
        let (media, id, until) = (media.clone(), id.clone(), ended.clone());
        let spawned = std::thread::Builder::new()
            .name("recorder thumbnail".into())
            .spawn(move || watch(&media, &id, is_live, &sender, &until));
        if let Err(error) = spawned {
            log::error!("no thread for a thumbnail: {error}");
        }
        Self {
            picture: None,
            old: Vec::new(),
            size: None,
            error: None,
            is_live,
            ended,
            _seen: bridge::deliver(seen, cx, |this: &mut Self, seen, cx| {
                match seen.into_iter().last() {
                    Some(Seen::Picture { picture, size }) => {
                        this.old.extend(this.picture.replace(picture));
                        this.size = Some(size);
                        this.error = None;
                    }
                    Some(Seen::Nothing(error)) => this.error = error,
                    None => return,
                }
                cx.notify();
            }),
        }
    }

    /// Takes over the picture of the one before, so that nothing flickers when it goes live.
    pub fn inherit(&mut self, other: &mut Self) {
        self.picture = other.picture.take();
        self.old.append(&mut other.old);
        self.size = other.size;
    }

    pub fn has_picture(&self) -> bool {
        self.picture.is_some()
    }
}

impl Drop for Thumb {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Relaxed);
    }
}

impl Render for Thumb {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        for old in self.old.drain(..) {
            if let Err(error) = window.drop_image(old) {
                log::warn!("a thumbnail stays in memory: {error}");
            }
        }
        div().size_full().children(
            self.picture
                .clone()
                .map(|picture| img(picture).size_full().object_fit(ObjectFit::Contain)),
        )
    }
}

/// Opens the source again and again for as long as that can help. What the user or the system refused is not
/// tried again: that takes a new [`Thumb`], after the user has asked for the source.
fn watch(media: &Media, id: &SourceId, is_live: bool, seen: &Sender<Seen>, ended: &AtomicBool) {
    const TICK: Duration = Duration::from_millis(100);
    let is_over = || ended.load(Ordering::Relaxed);
    let _turn = (!is_live).then(|| ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner));
    while !is_over() {
        let error = match media.open_video(id) {
            Ok(stream) => {
                let (items, why, _open) = stream.into_parts();
                let opened = Instant::now();
                let mut last: Option<Instant> = None;
                while !is_over() {
                    match items.recv_timeout(TICK) {
                        Ok(frame) if last.is_none_or(|last| last.elapsed() >= PACE) => {
                            last = Some(Instant::now());
                            let Some(picture) = small(&frame) else {
                                continue;
                            };
                            let size = (frame.width(), frame.height());
                            // The page is gone if nobody takes it.
                            if seen.send(Seen::Picture { picture, size }).is_err() || !is_live {
                                return;
                            }
                        }
                        Ok(_) => {}
                        Err(RecvTimeoutError::Timeout) => {
                            if !is_live && opened.elapsed() > PATIENCE {
                                return;
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                // One that has ended may come back, and keeps its last picture until then.
                why().filter(|error| !error.may_pass())
            }
            Err(error) => Some(error),
        };
        if let Some(error) = &error {
            let text = (!is_told(error)).then(|| error.to_string());
            if seen.send(Seen::Nothing(text)).is_err() {
                return;
            }
        }
        if !is_live || error.is_some_and(|error| !error.may_pass()) {
            return;
        }
        let until = Instant::now() + RETRY;
        while Instant::now() < until && !is_over() {
            std::thread::sleep(TICK);
        }
    }
}

/// Whether [`Media::sharing`] says why there is no picture.
fn is_told(error: &MediaError) -> bool {
    match error {
        MediaError::Capture(error) => error.refusal().is_some(),
        error => error.is_unshared(),
    }
}

/// The frame with every so many pixels, which is enough for this size and takes no time.
fn small(frame: &VideoFrame) -> Option<Arc<RenderImage>> {
    let converted;
    let frame = if frame.format() == PixelFormat::Bgra8 {
        frame
    } else {
        converted = frame.convert_to(PixelFormat::Bgra8).ok()?;
        &converted
    };
    let step = (frame.width().max(frame.height()).div_ceil(SIDE)).max(1) as usize;
    let (width, height) = (
        (frame.width() as usize).div_ceil(step),
        (frame.height() as usize).div_ceil(step),
    );
    let mut pixels = Vec::with_capacity(width * height * 4);
    for row in frame.rows(0).step_by(step) {
        let (row, _) = row.as_chunks::<4>();
        pixels.extend(row.iter().step_by(step).flatten());
    }
    let picture = image::RgbaImage::from_raw(width as u32, height as u32, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_large_picture_gets_small() {
        for (width, height) in [(3440, 1440), (100, 60), (1080, 1920), (401, 3)] {
            let data = vec![0; (width * height * 4) as usize];
            let frame = VideoFrame::packed(width, height, PixelFormat::Bgra8, data, Duration::ZERO);
            let picture = small(&frame.unwrap()).unwrap();
            let size = picture.size(0);
            let side = size.width.0.max(size.height.0) as u32;
            assert!(side <= SIDE && side > 0, "{width} x {height}: {size:?}");
        }
    }
}
