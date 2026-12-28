//! The window that looks for a code in front of a camera; see [`CameraView`].
//!
//! The camera is open only as long as this window is. A thread of its own passes the pictures on and makes
//! them small enough to show; a few times a second the newest is looked at, away from the main thread as well.
//! No picture is kept but the one with the code, which the window with the result gets.

use super::view::{FoundCodes, Session};
use super::why;
use crate::bridge;
use crate::builtin_keys::{self, Where};
use crate::services::{Media, ScanError, Services, sentence};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::picker::{Choice, Picker, PickerEvent, picker_button};
use crate::ui::{EmptyState, ICON_GAP, Named as _, ROW_INSET, icon, key_button};
use deck_core::flume::{self, Receiver, Selector, Sender};
use deck_core::media::{PixelFormat, SourceId, SourceInfo, SourceKind, VideoFrame};
use deck_vision::codes::{Code, CodeError};
use deck_vision::picture::Picture;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long there is between two looks for a code.
const LOOK: Duration = Duration::from_millis(200);
/// How long there is at least between two pictures that are shown.
const PACE: Duration = Duration::from_millis(33);
/// The longest side of a picture that is shown, in pixels: enough for a display with twice the pixels.
const SIDE: u32 = 1280;

/// The camera that was used last, until the application quits.
#[derive(Default)]
struct LastCamera(Option<SourceId>);

impl Global for LastCamera {}

/// What the window around it needs to know.
#[derive(Clone)]
pub enum CameraEvent {
    /// The user is done; close the window.
    Dismiss,
    /// There was a code: show this, and close the window.
    Found(Box<Session>),
}

/// What the thread at the camera has to say.
enum Seen {
    Picture {
        frame: VideoFrame,
        shown: Option<Arc<RenderImage>>,
    },
    /// Why there are no more.
    Ended(String),
}

/// An open camera. It is closed when this is dropped.
struct Live {
    _stop: Sender<()>,
    _seen: Task<()>,
    _looks: Task<()>,
}

#[derive(Clone, PartialEq, Eq)]
enum State {
    /// It looks for cameras, or the one that it has found is starting.
    Starting,
    Showing,
    /// There is none, and nothing that hides one.
    NoCamera,
    /// It cannot be used, for this reason.
    Failed(SharedString),
}

/// What a camera sees, until there is a code in it.
pub struct CameraView {
    cameras: Vec<SourceInfo>,
    chosen: Option<SourceId>,
    live: Option<Live>,
    state: State,
    /// The newest picture, until it was looked at.
    newest: Option<VideoFrame>,
    /// The barcodes in the picture before.
    barcodes: Vec<Code>,
    picture: Option<Arc<RenderImage>>,
    /// Pictures that were shown. The window keeps them in memory until it is told.
    old: Vec<Arc<RenderImage>>,
    picker: Option<Entity<Picker>>,
    focus: FocusHandle,
}

impl EventEmitter<CameraEvent> for CameraView {}

impl CameraView {
    /// Opens the camera that was used last, or the first one.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let media = Services::global(cx).media.clone();
        bridge::deliver(media.subscribe(), cx, |this: &mut Self, _, cx| {
            this.follow_list(true, cx);
        })
        .detach();
        cx.on_release(|this, cx| {
            for picture in this.old.drain(..).chain(this.picture.take()) {
                // The graphics card has it as well.
                cx.drop_image(picture, None);
            }
        })
        .detach();
        let mut this = Self {
            cameras: Vec::new(),
            chosen: None,
            live: None,
            state: State::Starting,
            newest: None,
            barcodes: Vec::new(),
            picture: None,
            old: Vec::new(),
            picker: None,
            focus: cx.focus_handle(),
        };
        this.follow_list(false, cx);
        media.refresh();
        this
    }

    /// Gives it the keyboard.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// Whether there is a picture of the camera.
    pub fn is_showing(&self) -> bool {
        self.state == State::Showing
    }

    /// Takes over which cameras there are. `is_known` says whether they were looked for since this opened.
    fn follow_list(&mut self, is_known: bool, cx: &mut Context<Self>) {
        let sources = Services::global(cx).media.sources().into_iter();
        self.cameras = sources
            .map(|source| source.info)
            .filter(|info| info.kind == SourceKind::Camera)
            .collect();
        cx.notify();
        if self.chosen.is_some() {
            return;
        }
        let last = cx.default_global::<LastCamera>().0.clone();
        let mut ids = self.cameras.iter().map(|camera| &camera.id);
        let first = ids.clone().next();
        match ids.find(|id| Some(*id) == last.as_ref()).or(first).cloned() {
            Some(id) => self.open(id, cx),
            None if is_known => {
                let problem = Services::global(cx).media.camera_problem();
                self.state = problem.map_or(State::NoCamera, |problem| {
                    State::Failed(sentence(&problem.to_string()).into())
                });
            }
            None => {}
        }
    }

    fn open(&mut self, id: SourceId, cx: &mut Context<Self>) {
        // The one before closes first.
        self.close();
        self.chosen = Some(id.clone());
        self.state = State::Starting;
        cx.notify();
        let media = Services::global(cx).media.clone();
        let (stop, stopped) = flume::bounded(0);
        let (sender, seen) = flume::bounded(1);
        let spawned = std::thread::Builder::new()
            .name("code camera".into())
            .spawn(move || watch(&media, &id, &sender, &stopped));
        if let Err(error) = spawned {
            self.state = State::Failed(sentence(&error.to_string()).into());
            return;
        }
        self.live = Some(Live {
            _stop: stop,
            _seen: bridge::deliver(seen, cx, |this: &mut Self, seen, cx| {
                for seen in seen {
                    this.take(seen, cx);
                }
            }),
            _looks: cx.spawn(async move |this, cx| look(&this, cx).await),
        });
    }

    fn close(&mut self) {
        self.live = None;
        self.newest = None;
        self.barcodes.clear();
        self.old.extend(self.picture.take());
    }

    fn take(&mut self, seen: Seen, cx: &mut Context<Self>) {
        match seen {
            Seen::Picture { frame, shown } => {
                if self.state != State::Showing {
                    self.state = State::Showing;
                    // Not one that does not work.
                    cx.set_global(LastCamera(self.chosen.clone()));
                    cx.notify();
                }
                self.newest = Some(frame);
                if let Some(shown) = shown {
                    self.old.extend(self.picture.replace(shown));
                    cx.notify();
                }
            }
            Seen::Ended(reason) => self.fail(reason, cx),
        }
    }

    fn fail(&mut self, reason: String, cx: &mut Context<Self>) {
        self.close();
        self.state = State::Failed(reason.into());
        cx.notify();
    }

    /// Looks for cameras again, and opens the one that was chosen, or another one if it is gone.
    fn try_again(&mut self, cx: &mut Context<Self>) {
        self.close();
        self.state = State::Starting;
        self.chosen = None;
        // Its answer opens one.
        Services::global(cx).media.refresh();
        cx.notify();
    }

    /// Whether these are to be shown. A barcode has little to tell it from other stripes, and a camera sees
    /// many of them in a minute, so it has to be there twice in a row.
    fn is_sure(&mut self, codes: &[Code]) -> bool {
        let is_known = |code: &Code| {
            let mut before = self.barcodes.iter();
            before.any(|other| other.format == code.format && other.text == code.text)
        };
        let is_sure = (codes.iter()).any(|code| !code.format.is_barcode() || is_known(code));
        self.barcodes = codes.to_vec();
        is_sure
    }

    fn found(&mut self, picture: Picture, found: FoundCodes, cx: &mut Context<Self>) {
        self.close();
        let languages = Services::global(cx).scan.languages();
        let session = Session::of_codes(picture, found, languages);
        cx.emit(CameraEvent::Found(Box::new(session)));
    }

    fn open_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if !open || self.cameras.len() < 2 {
            if self.picker.take().is_some() {
                self.focus(window, cx);
            }
            return;
        }
        let choices = self.cameras.iter().map(|camera| Choice {
            id: camera.id.as_str().to_owned(),
            title: camera.name.clone().into(),
            detail: camera.detail.clone().into(),
            ..Choice::default()
        });
        let choices = choices.collect();
        let picker = cx.new(|cx| Picker::new("Search cameras", choices, window, cx));
        cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            this.open_picker(false, window, cx);
            if let PickerEvent::Chosen(id) = event {
                this.open(SourceId::new(id.as_str()), cx);
            }
        })
        .detach();
        self.picker = Some(picker);
    }

    fn key_pressed(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // It has keys of its own.
        if self.picker.is_some() {
            return;
        }
        let key = &event.keystroke;
        if builtin_keys::CLOSE_CAMERA.pressed(key) {
            cx.emit(CameraEvent::Dismiss);
        } else if builtin_keys::CHOOSE_CAMERA.pressed(key) {
            self.open_picker(true, window, cx);
        } else if builtin_keys::RESTART_CAMERA.pressed(key) {
            self.try_again(cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let chosen = self.chosen.as_ref();
        let camera = self
            .cameras
            .iter()
            .find(|camera| Some(&camera.id) == chosen);
        let name = SharedString::from(camera.map_or_else(String::new, |it| it.name.clone()));
        let view = cx.weak_entity();
        let choose = (self.cameras.len() > 1).then(|| {
            picker_button(
                "scan-cameras",
                Button::new("choose-camera")
                    .outline()
                    .small()
                    .named("Another Camera\u{2026}"),
                self.picker.clone(),
                move |open, window, cx| {
                    // Fails when the window closes.
                    let _ = view.update(cx, |view, cx| view.open_picker(open, window, cx));
                },
                cx,
            )
        });
        div()
            .h(u(48.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .pl(u(20.0))
            .pr(u(12.0))
            .child(icon("webcam", 16.0, tokens.text_secondary))
            .child(
                div()
                    .id("camera-title")
                    .role(Role::Heading)
                    .aria_label("Scan a Code")
                    .test_support()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Scan a Code"),
            )
            .child(
                div()
                    .id("camera-name")
                    .role(Role::Label)
                    .aria_label(name.clone())
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.text_secondary)
                    .child(name),
            )
            .children(choose)
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let again = |cx: &mut Context<Self>| {
            Button::new("camera-again")
                .outline()
                .small()
                .named("Try Again")
                .on_click(cx.listener(|this, _, _, cx| this.try_again(cx)))
        };
        let tokens = cx.tokens();
        match &self.state {
            State::Starting => div()
                .id("camera-starting")
                .role(Role::Status)
                .aria_label("Starting the camera\u{2026}")
                .test_support()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(u(ICON_GAP))
                .text_color(tokens.text_secondary)
                .child(Spinner::new().small().color(tokens.text_secondary))
                .child("Starting the camera\u{2026}")
                .into_any_element(),
            State::NoCamera => {
                EmptyState::new("webcam", "No camera found", "Connect one and try again.")
                    .action(again(cx))
                    .into_any_element()
            }
            State::Failed(reason) => {
                EmptyState::new("circle-alert", "The camera does not work", reason.clone())
                    .action(again(cx))
                    .into_any_element()
            }
            State::Showing => div()
                .id("camera-picture")
                .role(Role::Image)
                .aria_label("What the camera sees")
                .test_support()
                .size_full()
                .bg(tokens.raised)
                .children(
                    (self.picture.clone())
                        .map(|picture| img(picture).size_full().object_fit(ObjectFit::Contain)),
                )
                .into_any_element(),
        }
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let quiet = cx.tokens().text_secondary;
        let words = match self.state {
            State::Showing => "Hold a QR code or barcode in front of the camera.",
            _ => "",
        };
        let keys = builtin_keys::CLOSE_CAMERA.keys;
        div()
            .h(u(40.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .pl(u(20.0))
            .pr(u(ROW_INSET))
            .child(
                div()
                    .id("camera-message")
                    .role(Role::Status)
                    .aria_label(words)
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(quiet)
                    .child(words),
            )
            .child(
                key_button("close-camera", "Close", keys, quiet, Where::ScanCamera, cx).on_click(
                    cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(CameraEvent::Dismiss)),
                ),
            )
    }
}

/// Looks for a code in the newest picture again and again, one after the other.
async fn look(this: &WeakEntity<CameraView>, cx: &mut AsyncApp) {
    loop {
        cx.background_executor().timer(LOOK).await;
        // Fails when the window was closed.
        let Ok(frame) = this.update(cx, |this, _| this.newest.take()) else {
            return;
        };
        let Some(frame) = frame else {
            continue;
        };
        let picture = cx.background_spawn(async move { Picture::from_frame(&frame) });
        let Ok(picture) = picture.await else {
            // It is larger than any camera has it.
            continue;
        };
        let scan = cx.update(|cx| Services::global(cx).scan.clone());
        let reading = scan.glance(picture.clone(), |picture, codes| {
            FoundCodes::of(picture, codes)
        });
        let found = match reading {
            Ok(reading) => reading.wait().await,
            Err(error) => Err(error.into()),
        };
        let is_done = this.update(cx, |this, cx| match found {
            Ok(found) => {
                let is_sure = this.is_sure(&found.codes);
                if is_sure {
                    this.found(picture, found, cx);
                }
                is_sure
            }
            // The next picture is another chance, also after a picture that nobody can read.
            Err(ScanError::Lost | ScanError::Code(CodeError::Busy | CodeError::TimedOut)) => false,
            Err(error) => {
                this.fail(why(&error), cx);
                true
            }
        });
        if is_done.unwrap_or(true) {
            return;
        }
    }
}

/// Opens the camera and passes on what it sees, until the view has gone or takes another camera.
fn watch(media: &Media, id: &SourceId, seen: &Sender<Seen>, stopped: &Receiver<()>) {
    let stream = match media.open_video(id) {
        Ok(stream) => stream,
        Err(error) => {
            // Nobody listens any more if the window has closed.
            let _ = seen.send(Seen::Ended(sentence(&error.to_string())));
            return;
        }
    };
    let (frames, why, _open) = stream.into_parts();
    let mut last: Option<Instant> = None;
    loop {
        let next = Selector::new()
            .recv(stopped, |_| None)
            .recv(&frames, |frame| Some(frame.ok()))
            .wait();
        let frame = match next {
            None => return,
            Some(None) => break,
            Some(Some(frame)) => frame,
        };
        let is_due = last.is_none_or(|last| last.elapsed() >= PACE);
        if is_due {
            last = Some(Instant::now());
        }
        let shown = is_due.then(|| mirrored(&frame)).flatten();
        if seen.send(Seen::Picture { frame, shown }).is_err() {
            return;
        }
    }
    let reason = why().map_or_else(|| "it ended".to_owned(), |error| error.to_string());
    let _ = seen.send(Seen::Ended(sentence(&reason)));
}

/// The picture as it is shown: like a mirror, as nobody finds the camera with a code in their hand otherwise.
fn mirrored(frame: &VideoFrame) -> Option<Arc<RenderImage>> {
    let frame = frame.convert_to(PixelFormat::Bgra8).ok()?;
    let (width, height) = (frame.width(), frame.height());
    let step = width.max(height).div_ceil(SIDE).max(1) as usize;
    let mut pixels = Vec::new();
    for row in frame.rows(0).step_by(step) {
        let row = row.as_chunks::<4>().0.iter().step_by(step).rev();
        pixels.extend(row.flat_map(|&[b, g, r, _]| [b, g, r, 255]));
    }
    let side = |side: u32| side.div_ceil(step as u32);
    let picture = image::RgbaImage::from_raw(side(width), side(height), pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

impl Focusable for CameraView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CameraView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.old.drain(..) {
            if let Err(error) = window.drop_image(old) {
                log::warn!("a picture of the camera stays in memory: {error}");
            }
        }
        let header = self.render_header(cx);
        let body = self.render_body(cx);
        let footer = self.render_footer(cx);
        let tokens = cx.tokens();
        let separator = tokens.separator;
        let line = || div().h(px(1.0)).flex_none().bg(separator);
        div()
            .id("scan-camera")
            .role(Role::Group)
            .aria_label("Scan a code with the camera")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_pressed))
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(header)
            .child(line())
            .child(div().flex_1().min_h_0().child(body))
            .child(line())
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn shown(width: u32, height: u32) -> (u32, u32, Vec<u8>) {
        let pixels = (0..width * height).flat_map(|at| [(at % width) as u8, 0, 0, 7]);
        let pixels: Vec<u8> = pixels.collect();
        let format = PixelFormat::Bgra8;
        let frame = VideoFrame::packed(width, height, format, pixels, Duration::ZERO).unwrap();
        let picture = mirrored(&frame).unwrap();
        let size = picture.size(0);
        let blue = picture.as_bytes(0).unwrap().iter().copied().step_by(4);
        let row = blue.take(size.width.0 as usize).collect();
        (size.width.0 as u32, size.height.0 as u32, row)
    }

    #[test]
    fn the_picture_is_a_mirror_and_not_too_large() {
        assert_eq!(shown(4, 2), (4, 2, vec![3, 2, 1, 0]));
        let (width, height, row) = shown(2561, 3);
        assert_eq!((width, height), (854, 1));
        assert_eq!(row[row.len() - 1], 0);
    }
}
