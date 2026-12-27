//! The moving pictures in the list of recordings: every video of a recording in a cell of the same size,
//! which jumps on by a tenth of its length every second.
//!
//! The pictures are made once in the background and kept in the cache. Only what can be seen, or nearly, asks
//! for them, and only what can be seen moves. A step costs nothing but drawing the list once, so all rows
//! that are visible move, and not only the one under the pointer.

use super::RecorderPage;
use super::library::{Session, Sessions};
use super::picture::to_picture;
use crate::services::{Playback, PlaybackError, PreviewTask};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::icon;
use deck_recorder::takes::{Layout, PREVIEW_STEP, Preview, StageSize, layout};
use deck_recorder::{Manifest, RecorderError, TrackKind};
use gpui_kit::base::ElementExt as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// The size of the picture in a row, in design pixels.
pub const SIZE: StageSize = StageSize::new(112.0, 63.0);

/// Where a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// So far away that its pictures are not kept.
    Away,
    /// It may be scrolled to with the next turn of the wheel.
    Near,
    Seen,
}

/// Why there are no pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    NoVideo,
    NoFfmpeg,
    /// The recorder is not finished with the files.
    Written,
    Gone,
    Unreadable,
}

impl Why {
    fn of(error: &PlaybackError) -> Self {
        match error {
            PlaybackError::StillWritten => Self::Written,
            PlaybackError::Recorder(
                RecorderError::FfmpegMissing { .. } | RecorderError::FfmpegTooOld { .. },
            ) => Self::NoFfmpeg,
            PlaybackError::Recorder(RecorderError::NothingToPlay) => Self::Gone,
            PlaybackError::Recorder(_) | PlaybackError::Service(_) => Self::Unreadable,
        }
    }

    const fn sign(self) -> (&'static str, &'static str) {
        match self {
            Self::NoVideo => ("audio-lines", "Sound only"),
            Self::NoFfmpeg => ("video-off", "Needs ffmpeg"),
            Self::Written => ("video", "Being written"),
            Self::Gone => ("folder-x", "Files missing"),
            Self::Unreadable => ("video-off", "No preview"),
        }
    }
}

/// The pictures of one video.
struct Cell {
    size: (u32, u32),
    pictures: Vec<Arc<RenderImage>>,
}

enum State {
    /// Nobody has seen it yet, or not for a while.
    Resting,
    Making {
        _order: PreviewTask,
        _answer: Task<()>,
    },
    Ready(Vec<Cell>),
    Nothing(Why),
}

/// The moving picture of one recording.
pub struct MovingPreview {
    playback: Playback,
    folder: PathBuf,
    manifest: Manifest,
    place: Place,
    state: State,
    /// How often it has moved.
    steps: u32,
}

fn has_video(manifest: &Manifest) -> bool {
    let is_video = |kind| matches!(kind, TrackKind::StreamVideo | TrackKind::CameraVideo);
    manifest.program.is_some() || manifest.tracks.iter().any(|track| is_video(track.kind))
}

fn cells(preview: Preview) -> Vec<Cell> {
    let cells = preview.tiles.into_iter().filter_map(|tile| {
        let first = tile.pictures.first()?;
        Some(Cell {
            size: (first.width(), first.height()),
            pictures: tile.pictures.iter().filter_map(to_picture).collect(),
        })
    });
    cells.collect()
}

impl MovingPreview {
    fn new(playback: Playback, session: &Session) -> Self {
        Self {
            playback,
            folder: session.folder.clone(),
            manifest: session.manifest.clone(),
            place: Place::Away,
            state: State::Resting,
            steps: 0,
        }
    }

    /// Which of the ten pictures is on, if there are any.
    fn shown(&self) -> Option<usize> {
        match self.state {
            State::Ready(_) => Some(Preview::index_at(PREVIEW_STEP * self.steps)),
            _ => None,
        }
    }

    fn why(&self) -> Option<Why> {
        match self.state {
            State::Nothing(why) => Some(why),
            _ => None,
        }
    }

    fn move_to(&mut self, place: Place, cx: &mut Context<Self>) {
        if self.place == place {
            return;
        }
        self.place = place;
        if place == Place::Away {
            // Lets go of the pictures, or stops making them. The window notices that nobody has them any more.
            self.state = State::Resting;
        } else if matches!(self.state, State::Resting) {
            self.ask(cx);
        }
        cx.notify();
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        let order = self.playback.preview(&self.folder, &self.manifest);
        let result = order.result();
        let made = cx.background_spawn(async move {
            // The sender is only gone without an answer if the order was given up.
            result.recv_async().await.ok().map(|made| made.map(cells))
        });
        let answer = cx.spawn(async move |this, cx| {
            let Some(made) = made.await else { return };
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.state = match made {
                    Ok(cells) if cells.is_empty() => State::Nothing(Why::NoVideo),
                    Ok(cells) => State::Ready(cells),
                    Err(error) => {
                        log::debug!("no preview of {}: {error}", this.folder.display());
                        let why = match Why::of(&error) {
                            // Nobody has to install it for this one.
                            Why::NoFfmpeg if !has_video(&this.manifest) => Why::NoVideo,
                            why => why,
                        };
                        State::Nothing(why)
                    }
                };
                cx.notify();
            });
        });
        self.state = State::Making {
            _order: order,
            _answer: answer,
        };
    }

    /// Tries again if there was nothing to see.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if self.why().is_some() {
            self.state = State::Resting;
            if self.place != Place::Away {
                self.ask(cx);
            }
            cx.notify();
        }
    }

    fn step(&mut self, cx: &mut Context<Self>) {
        if self.place == Place::Seen && matches!(self.state, State::Ready(_)) {
            self.steps = self.steps.wrapping_add(1);
            cx.notify();
        }
    }
}

impl Render for MovingPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let ground = div()
            .size_full()
            .relative()
            .rounded(px(radius::SMALL))
            .bg(tokens.raised);
        let (sign, caption) = match (&self.state, self.why()) {
            (State::Ready(cells), _) => {
                let index = self.shown().unwrap_or_default();
                let sizes: Vec<_> = cells.iter().map(|cell| cell.size).collect();
                let cells = layout(&Layout::Grid, &sizes, SIZE)
                    .into_iter()
                    .filter_map(|place| {
                        let picture = cells[place.input].pictures.get(index)?.clone();
                        let rect = place.rect;
                        Some(
                            img(picture)
                                .absolute()
                                .left(u(rect.x))
                                .top(u(rect.y))
                                .w(u(rect.width))
                                .h(u(rect.height))
                                .rounded(px(radius::SMALL))
                                .object_fit(ObjectFit::Contain),
                        )
                    });
                return ground.children(cells);
            }
            (_, Some(why)) => why.sign(),
            _ => ("film", "Loading\u{2026}"),
        };
        ground
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(4.0))
            .child(icon(sign, 16.0, tokens.text_secondary))
            .child(
                div()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_secondary)
                    .child(caption),
            )
    }
}

/// The moving pictures of the whole list.
#[derive(Default)]
pub struct MovingPreviews {
    all: HashMap<PathBuf, Entity<MovingPreview>>,
    /// Runs while the list is on the screen.
    _clock: Option<Task<()>>,
}

impl RecorderPage {
    /// Starts or stops the clock of the previews. While the list is not on the screen nothing moves, and no
    /// pictures are kept.
    pub(super) fn follow_previews(&mut self, cx: &mut Context<Self>) {
        let is_seen = self.is_shown && self.view == super::View::Recordings;
        let previews = &mut self.recordings.previews;
        if !is_seen {
            previews._clock = None;
            for preview in previews.all.values() {
                preview.update(cx, |preview, cx| preview.move_to(Place::Away, cx));
            }
            return;
        }
        if previews._clock.is_none() {
            previews._clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(PREVIEW_STEP).await;
                    let stepped = this.update(cx, |this, cx| {
                        // The system or the user asked for things to stand still.
                        if cx.reduce_motion() {
                            return;
                        }
                        for preview in this.recordings.previews.all.values() {
                            preview.update(cx, MovingPreview::step);
                        }
                    });
                    if stepped.is_err() {
                        break;
                    }
                }
            }));
        }
    }

    /// Forgets the previews of what is gone or has changed, and tries those again that had none.
    pub(super) fn match_previews(&mut self, found: &Sessions, cx: &mut Context<Self>) {
        let all = &mut self.recordings.previews.all;
        all.retain(|folder, preview| {
            let session = found.list.iter().find(|session| session.folder == *folder);
            session.is_some_and(|session| session.manifest == preview.read(cx).manifest)
        });
        self.retry_previews(cx);
    }

    pub(super) fn retry_previews(&mut self, cx: &mut Context<Self>) {
        for preview in self.recordings.previews.all.values() {
            preview.update(cx, MovingPreview::retry);
        }
    }

    /// Stops reading the files of this recording.
    pub(super) fn drop_preview(&mut self, folder: &std::path::Path) {
        self.recordings.previews.all.remove(folder);
    }

    /// The preview of a row, which finds out by itself whether it can be seen.
    pub(super) fn render_preview(
        &mut self,
        session: &Session,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let playback = &self.services.playback;
        let all = &mut self.recordings.previews.all;
        let preview = all
            .entry(session.folder.clone())
            .or_insert_with(|| {
                let new = MovingPreview::new(playback.clone(), session);
                cx.new(|_| new)
            })
            .clone();
        let (weak, known) = (preview.downgrade(), preview.read(cx).place);
        let scroll = self.recordings.scroll.clone();
        div()
            .w(u(SIZE.width))
            .h(u(SIZE.height))
            .flex_none()
            .relative()
            .child(preview)
            .on_prepaint(move |bounds, window, cx| {
                let view = scroll.bounds();
                let far = view.size.height;
                let place = if bounds.top() < view.bottom() && bounds.bottom() > view.top() {
                    Place::Seen
                } else if bounds.top() < view.bottom() + far && bounds.bottom() > view.top() - far {
                    Place::Near
                } else {
                    Place::Away
                };
                if place != known {
                    window.defer(cx, move |_, cx| {
                        // Fails when the row is gone.
                        let _ = weak.update(cx, |preview, cx| preview.move_to(place, cx));
                    });
                }
            })
    }

    /// Which picture the preview of this recording shows, or why there is none, for tests.
    pub fn preview_of(
        &self,
        folder: &std::path::Path,
        cx: &App,
    ) -> Option<Result<usize, &'static str>> {
        let preview = self.recordings.previews.all.get(folder)?.read(cx);
        match (preview.shown(), preview.why()) {
            (Some(shown), _) => Some(Ok(shown)),
            (_, Some(why)) => Some(Err(why.sign().1)),
            _ => None,
        }
    }
}
