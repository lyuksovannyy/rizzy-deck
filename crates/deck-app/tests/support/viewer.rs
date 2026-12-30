//! A viewer with made-up files, for the tests of it.
#![allow(dead_code, reason = "each user needs a part of it")]

use deck_clipboard::content::PNG;
use deck_core::flume;
use deck_recorder::takes::fake::FakeFile;
use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ClipboardEntry, Entity, ScrollDelta, TestAppContext,
    Window,
};
use image::codecs::gif::GifEncoder;
use image::{Delay, Frame, Rgba, RgbaImage};
use rizzy_deck::cli::{RemoteCommand, SentPath};
use rizzy_deck::pages::media::RecordingPlayer;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, Request, ServiceError};
use rizzy_deck::shell;
use rizzy_deck::viewer::ViewerView;
use std::path::PathBuf;
use std::time::Duration;

pub const SECOND: Duration = Duration::from_secs(1);

pub type Viewer = (Entity<ViewerView>, AnyWindowHandle);

pub struct Stage<'a> {
    pub cx: &'a mut TestAppContext,
    pub app: Headless,
    pub folder: tempfile::TempDir,
}

pub fn views<V: 'static>(cx: &mut TestAppContext) -> Vec<(Entity<V>, AnyWindowHandle)> {
    let windows = cx.windows().into_iter();
    let views = windows.filter_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<V>().ok()?, window))
    });
    views.collect()
}

impl<'a> Stage<'a> {
    pub fn new(cx: &'a mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        std::fs::create_dir(folder.path().join("pictures")).unwrap();
        Self { cx, app, folder }
    }

    /// Only the viewer, as when nothing ran before a file was opened. The rest starts these back ends once it is
    /// wanted.
    pub fn alone(cx: &'a mut TestAppContext, change: impl FnOnce(&mut Backends)) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::prepare(folder.path()).unwrap();
        app.install(cx);
        let mut backends = app.backends();
        change(&mut backends);
        app.services.start_viewing(&mut backends);
        assert!(app.services.wait_started(SECOND * 20));
        let services = app.services.clone();
        cx.update(|cx| shell::run_viewer_alone(move |_| services.start_rest(backends), cx));
        std::fs::create_dir(folder.path().join("pictures")).unwrap();
        Self { cx, app, folder }
    }

    /// Whether more than the viewer was started, as far as the shortcuts show it, which come last.
    pub fn runs_all(&self) -> bool {
        let shortcuts = self.app.services.shortcuts.system_status();
        !matches!(shortcuts, Err(ServiceError::Off(_)))
    }

    /// Has a command of a second process carried out. `None` if this one is about to end and does not answer.
    pub fn send(&mut self, command: RemoteCommand) -> Option<Result<(), String>> {
        let (reply, answer) = flume::bounded(1);
        self.app.services.request(Request::Remote(command, reply));
        self.until("the answer", |_| {
            !answer.is_empty() || answer.is_disconnected()
        });
        answer.try_recv().ok()
    }

    /// Whether the process is about to end.
    pub fn is_ending(&mut self) -> bool {
        self.send(RemoteCommand::Settings {
            id: Some("not.there".into()),
        })
        .is_none()
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join("pictures").join(name)
    }

    pub fn file(&self, name: &str, contents: &[u8]) -> PathBuf {
        let file = self.path(name);
        std::fs::write(&file, contents).unwrap();
        file
    }

    /// Pictures with these names and widths, all 300 high.
    pub fn pictures(&self, all: &[(&str, u32)]) -> Vec<PathBuf> {
        let all = all.iter();
        all.map(|(name, width)| self.file(name, &png(*width, 300)))
            .collect()
    }

    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        settle(self.cx, what, |cx| {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
            done(cx)
        });
    }

    /// A film or a song as this says, which the stand-in for ffmpeg reads.
    pub fn media(&self, name: &str, about: FakeFile) -> PathBuf {
        // How a file begins says what it is.
        let start: &[u8] = match name.rsplit('.').next() {
            Some("mp4") => b"\0\0\0\x18ftypisom\0\0\0\0isommp41",
            Some("mkv" | "webm") => b"\x1a\x45\xdf\xa3",
            Some("flac") => b"fLaC",
            _ => b"ID3\x04\0\0\0\0\0\0",
        };
        let file = self.file(name, start);
        self.app.media.add(file.clone(), about);
        file
    }

    /// Waits until the video or the sound is on the stage.
    pub fn player(&mut self, viewer: &Viewer) -> Entity<RecordingPlayer> {
        let view = viewer.0.clone();
        self.until("the player", |cx| {
            view.read_with(cx, |view, _| view.player().is_some())
        });
        view.read_with(self.cx, |view, _| view.player().unwrap())
    }

    /// Whether it plays, and where it is in seconds.
    pub fn now(&mut self, player: &Entity<RecordingPlayer>) -> (bool, f64) {
        player.read_with(self.cx, |player, _| {
            (player.is_playing(), player.position().as_secs_f64())
        })
    }

    pub fn until_player(
        &mut self,
        what: &str,
        player: &Entity<RecordingPlayer>,
        done: impl Fn(&RecordingPlayer) -> bool,
    ) {
        self.until(what, |cx| player.read_with(cx, |player, _| done(player)));
    }

    /// Opens files as a second process asks for it.
    pub fn ask(&mut self, files: &[PathBuf]) {
        let files = files.iter().cloned().map(SentPath).collect();
        let command = RemoteCommand::Open {
            files,
            activation: Some("a token".into()),
        };
        let (reply, answer) = flume::bounded(1);
        self.app.services.request(Request::Remote(command, reply));
        self.until("the answer", |_| !answer.is_empty());
        assert_eq!(answer.recv().unwrap(), Ok(()));
    }

    /// Opens files, and waits for what they show.
    pub fn open(&mut self, files: &[PathBuf]) -> Viewer {
        if cfg!(windows) {
            // Those that come together get one window there.
            std::thread::sleep(Duration::from_millis(300));
        }
        let before = views::<ViewerView>(self.cx).len();
        self.ask(files);
        self.until("the viewer", |cx| views::<ViewerView>(cx).len() > before);
        let viewer = views(self.cx).pop().unwrap();
        self.act(viewer.1, |window, _| window.activate_window());
        self.read(&viewer);
        viewer
    }

    pub fn read(&mut self, (view, _): &Viewer) {
        self.until("reading", |cx| {
            view.read_with(cx, |view, _| !view.is_reading())
        });
    }

    pub fn act<T>(
        &mut self,
        window: AnyWindowHandle,
        act: impl FnOnce(&mut Window, &mut App) -> T,
    ) -> T {
        let result = self.cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        });
        // It may have closed.
        let _ = (self.cx).update_window(window, |_, window, cx| window.render_frame(cx));
        self.cx.run_until_parked();
        result.unwrap()
    }

    pub fn press(&mut self, viewer: &Viewer, keys: &str) {
        self.act(viewer.1, |window, cx| window.press(keys, cx));
        if self.cx.windows().contains(&viewer.1) {
            self.read(viewer);
        }
    }

    /// The name of the file, its place, and how many there are.
    pub fn at(&mut self, (view, _): &Viewer) -> (String, usize, usize) {
        view.read_with(self.cx, |view, _| {
            let name = view.file().and_then(|file| file.file_name());
            let name = name.map(|name| name.to_string_lossy().into_owned());
            (
                name.unwrap_or_default(),
                view.position().unwrap_or(0),
                view.count(),
            )
        })
    }

    pub fn zoom(&mut self, (view, _): &Viewer) -> String {
        view.read_with(self.cx, |view, _| view.zoom_label())
    }

    pub fn size(&mut self, (view, _): &Viewer) -> Option<(u32, u32)> {
        view.read_with(self.cx, |view, _| view.picture_size())
    }

    /// What an element says.
    pub fn says(&mut self, viewer: &Viewer, id: &'static str) -> Option<String> {
        self.act(viewer.1, |window, _| {
            let found = window.try_find(id)?;
            found.label().map(str::to_owned)
        })
    }

    pub fn click(&mut self, viewer: &Viewer, id: &'static str) {
        self.act(viewer.1, |window, cx| window.click(id, cx));
        self.read(viewer);
    }

    pub fn scroll(&mut self, viewer: &Viewer, delta: ScrollDelta) {
        self.act(viewer.1, |window, cx| window.scroll("stage", delta, cx));
        self.read(viewer);
    }

    pub fn toolkit_copied(&mut self) -> Option<Vec<u8>> {
        toolkit_copied(self.cx)
    }

    /// The size of the picture that other programs get now.
    pub fn copied(&mut self) -> (u32, u32) {
        let mut copied = None;
        let clipboard = self.app.clipboard.clone();
        self.until("the picture", |cx| {
            copied = match cfg!(target_os = "linux") {
                true => clipboard.paste().get(PNG).map(|png| png.to_vec()),
                false => toolkit_copied(cx),
            };
            copied.is_some()
        });
        let copied = image::load_from_memory(&copied.unwrap()).unwrap();
        (copied.width(), copied.height())
    }

    /// Whether this has the keyboard.
    pub fn is_focused(&mut self, viewer: &Viewer, id: &'static str) -> bool {
        self.act(viewer.1, |window, _| {
            window
                .try_find(id)
                .is_some_and(|it| it.focused() == Some(true))
        })
    }

    /// Presses Tab until this has the keyboard.
    pub fn tab_to(&mut self, viewer: &Viewer, id: &'static str) {
        for _ in 0..30 {
            if self.is_focused(viewer, id) {
                return;
            }
            self.act(viewer.1, |window, cx| window.press("tab", cx));
        }
        panic!("Tab does not come to {id}");
    }

    pub fn wait(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }
}

/// The picture that the toolkit has handed to the system, as it does everywhere but on Linux; see
/// `services::copying`.
fn toolkit_copied(cx: &TestAppContext) -> Option<Vec<u8>> {
    let item = cx.read_from_clipboard()?;
    item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::Image(image) => Some(image.bytes.clone()),
        _ => None,
    })
}

pub fn png(width: u32, height: u32) -> Vec<u8> {
    let picture = RgbaImage::from_pixel(width, height, Rgba([200, 120, 40, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// Pictures of 40 x 30 pixels, each shown for so many milliseconds.
pub fn gif(times: &[u32]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut encoder = GifEncoder::new(&mut data);
    for (index, time) in times.iter().enumerate() {
        let picture = RgbaImage::from_pixel(40, 30, Rgba([index as u8 * 60, 0, 0, 255]));
        let time = Delay::from_numer_denom_ms(*time, 1);
        encoder
            .encode_frame(Frame::from_parts(picture, 0, 0, time))
            .unwrap();
    }
    drop(encoder);
    data
}

impl Stage<'_> {
    pub fn names(&self) -> Vec<String> {
        let files = self.folder.path().join("pictures").read_dir().unwrap();
        let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    pub fn until_named(&mut self, viewer: &Viewer, name: &str) {
        let view = viewer.0.clone();
        self.until(name, |cx| {
            view.read_with(cx, |view, _| {
                let now = view.file().and_then(|file| file.file_name());
                now.map_or(name.is_empty(), |now| now == name)
            })
        });
        self.read(viewer);
    }

    pub fn until_said(&mut self, viewer: &Viewer, words: &str) {
        for _ in 0..500 {
            let said = self.says(viewer, "viewer-note");
            if said.as_ref().is_some_and(|said| said.contains(words)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
            self.cx.run_until_parked();
        }
        panic!("{words}: {:?}", self.says(viewer, "viewer-note"));
    }

    /// Waits until a dialog is not even fading any more.
    pub fn until_closed(&mut self, viewer: &Viewer) {
        assert!(!self.has_dialog(viewer));
        let window = viewer.1;
        self.until("the end of the dialog", |cx| {
            let gone = cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("ok").is_none()
            });
            gone.unwrap()
        });
    }

    pub fn has_dialog(&mut self, viewer: &Viewer) -> bool {
        self.act(viewer.1, |window, cx| window.has_active_dialog(cx))
    }
}

/// Makes a folder that of a recording with this file.
pub fn manifest(folder: &std::path::Path, file: &str) {
    let text = format!(
        r#"{{ "kind": "recording", "date": "2026-12-26", "created_unix_ms": 1, "duration_ms": 1,
        "full_audio": null,
        "tracks": [{{ "id": "a", "kind": "stream_video", "label": "", "user_id": null,
        "file": "{file}", "start_offset_ms": 0, "duration_ms": 1, "bytes": 1 }}] }}"#
    );
    std::fs::write(folder.join("manifest.json"), text).unwrap();
}

/// An animated WebP: two still ones, each within a frame.
pub fn webp() -> Vec<u8> {
    let chunk = |name: &[u8; 4], inside: &[u8]| {
        let length = (inside.len() as u32).to_le_bytes();
        let padding = vec![0; inside.len() % 2];
        [&name[..], &length, inside, &padding].concat()
    };
    let small = |number: u32| number.to_le_bytes()[..3].to_vec();
    let (width, height) = (small(39), small(29));
    let frame = |red: u8| {
        let picture = RgbaImage::from_pixel(40, 30, Rgba([red, 0, 0, 255]));
        let mut still = std::io::Cursor::new(Vec::new());
        let format = image::ImageFormat::WebP;
        picture.write_to(&mut still, format).unwrap();
        let still = still.into_inner();
        // Behind the head of the file is the one chunk with its pixels.
        let at = still.windows(4).position(|name| name == b"VP8L").unwrap();
        let place = [
            small(0),
            small(0),
            width.clone(),
            height.clone(),
            small(50),
            vec![0],
        ];
        chunk(b"ANMF", &[place.concat(), still[at..].to_vec()].concat())
    };
    let about = [vec![0b10, 0, 0, 0], width.clone(), height.clone()].concat();
    let inside = [
        b"WEBP".to_vec(),
        chunk(b"VP8X", &about),
        chunk(b"ANIM", &[0; 6]),
        frame(50),
        frame(200),
    ];
    chunk(b"RIFF", &inside.concat())
}
