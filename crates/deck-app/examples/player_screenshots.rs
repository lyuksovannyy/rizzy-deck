//! Renders the list of recordings and their player to PNG files without opening a window. The recordings and
//! their pictures are made up, no ffmpeg runs and nothing is heard.
//!
//! ```sh
//! cargo run -p rizzy-deck --example player_screenshots -- docs/screenshots
//! ```
//!
//! With a second folder, a copy of recordings, it shows those instead, read by the real ffmpeg and still
//! without sound: one picture at the start and one after half a minute, or at the end. The layout is written
//! beside them, so it has to be a copy.

#[path = "../tests/support/playing.rs"]
mod support;

use deck_core::accent::Accent;
use deck_core::media::{PixelFormat, VideoFrame};
use deck_core::settings::{Appearance, Theme};
use deck_recorder::takes::fake::{FakeFile, FakeMedia};
use deck_recorder::takes::{
    Halt, KeyAsk, LayoutMode, Media, PictureAsk, PictureStream, Probe, SoundAsk, SoundStream,
    Stopper,
};
use deck_recorder::{Phase, RecorderError, RecorderSettings, RecorderState};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, HeadlessAppContext, Modifiers, MouseButton,
    Pixels, Role, Size, Window, point, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::media::MediaPage;
use rizzy_deck::pages::media::player::RecordingPlayer;
use rizzy_deck::pages::media::player::keys::Press;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{
    Backends, Diagnostic, PlaybackSettings, PlaybackSystem, ServiceId, SilentOutput,
};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{Made, write};

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const LARGE: Size<Pixels> = size(px(1720.0), px(1000.0));
const SMALLEST: Size<Pixels> = size(px(820.0), px(520.0));

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The files of the tests, with something to look at in them.
struct Drawn(FakeMedia);

struct Drawing {
    inner: Box<dyn PictureStream>,
    kind: u64,
}

fn kind_of(file: &Path) -> u64 {
    // Not by the folder of this run, which is another one every time.
    let folder = file.parent().and_then(Path::file_name).unwrap_or_default();
    let name = Path::new(folder).join(file.file_name().unwrap_or_default());
    let name = name.to_string_lossy();
    name.bytes()
        .fold(7, |sum, byte| (sum * 31 + u64::from(byte)) % 1009)
}

impl PictureStream for Drawing {
    fn next(&mut self) -> std::result::Result<Option<VideoFrame>, RecorderError> {
        let Some(frame) = self.inner.next()? else {
            return Ok(None);
        };
        Ok(Some(draw(&frame, self.kind)?))
    }

    fn stopper(&self) -> Stopper {
        self.inner.stopper()
    }
}

impl Media for Drawn {
    fn probe(&self, file: &Path, halt: &Halt) -> std::result::Result<Probe, RecorderError> {
        self.0.probe(file, halt)
    }

    fn pictures(
        &self,
        ask: &PictureAsk,
    ) -> std::result::Result<Box<dyn PictureStream>, RecorderError> {
        let kind = kind_of(&ask.file);
        let inner = self.0.pictures(ask)?;
        Ok(Box::new(Drawing { inner, kind }))
    }

    fn key_pictures(
        &self,
        ask: &KeyAsk,
    ) -> std::result::Result<Box<dyn PictureStream>, RecorderError> {
        let kind = kind_of(&ask.file);
        let inner = self.0.key_pictures(ask)?;
        Ok(Box::new(Drawing { inner, kind }))
    }

    fn sounds(&self, ask: &SoundAsk) -> std::result::Result<Box<dyn SoundStream>, RecorderError> {
        self.0.sounds(ask)
    }
}

/// Hills under a sun that goes down: another place for every file.
fn draw(frame: &VideoFrame, kind: u64) -> std::result::Result<VideoFrame, RecorderError> {
    let (width, height) = (frame.width(), frame.height());
    let time = frame.pts().as_secs_f32();
    let shift = kind as f32;
    let sky = [
        ([98.0, 52.0, 40.0], [112.0, 148.0, 236.0]),
        ([90.0, 70.0, 26.0], [190.0, 190.0, 120.0]),
        ([70.0, 34.0, 62.0], [150.0, 120.0, 220.0]),
    ][(kind % 3) as usize];
    let ground = [[34.0, 22.0, 16.0], [30.0, 34.0, 18.0], [38.0, 20.0, 26.0]];
    let ground: [f32; 3] = ground[(kind % 3) as usize];
    let across = width as f32 / height as f32;
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let (x, y) = (x as f32 / height as f32, y as f32 / height as f32);
            let sun = (x - across * 0.62).hypot(y - 0.35 - time * 0.02);
            let hill = |level: f32, wave: f32, off: f32| {
                level - (x / wave + shift + off).sin() * 0.06 - (x / wave * 2.7).sin() * 0.02
            };
            let shade = |by: f32| ground.map(|color| color * by);
            let color = if y > hill(0.86, 0.2, 1.0) {
                shade(1.0)
            } else if y > hill(0.72, 0.31, 4.0) {
                shade(1.9)
            } else if y > hill(0.6, 0.43, 2.0) {
                shade(2.8)
            } else if sun < 0.08 {
                [170.0, 226.0, 255.0]
            } else {
                let at = (y / 0.7).clamp(0.0, 1.0);
                [0, 1, 2].map(|c| sky.0[c] + (sky.1[c] - sky.0[c]) * at)
            };
            data.extend(color.map(|color| color as u8));
            data.push(255);
        }
    }
    let format = PixelFormat::Bgra8;
    Ok(VideoFrame::packed(
        width,
        height,
        format,
        data,
        frame.pts(),
    )?)
}

fn main() -> Result<()> {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    if let Some(recordings) = std::env::args_os().nth(2) {
        return real(&out, Path::new(&recordings));
    }

    let hd = (1920, 1080);
    let folder = tempfile::tempdir()?;
    let split = Made {
        videos: &[
            ("Left Screen", (3440, 1440)),
            ("Right Screen", hd),
            ("Desk Camera", hd),
        ],
        sounds: &["Microphone Mix", "Spotify", "Game", "Voice chat"],
        seconds: 754,
        marks: &[95, 412],
        ..Made::default()
    };
    let one = Made {
        program: Some(hd),
        videos: &[("Desk Camera", (1280, 720))],
        sounds: &["Microphone Mix"],
        seconds: 3725,
        people: &["Ada", "Grace", "Linus"],
        ..Made::default()
    };
    let five = Made {
        videos: &[
            ("Left Screen", (3840, 2160)),
            ("Right Screen", (3440, 1440)),
            ("Release notes", hd),
            ("Desk Camera", hd),
            ("Phone Camera", (1080, 1920)),
        ],
        sounds: &["Microphone Mix", "Spotify"],
        seconds: 81,
        ..Made::default()
    };
    let sounds = Made {
        sounds: &["Microphone Mix", "Spotify", "Voice chat"],
        seconds: 1804,
        ..Made::default()
    };
    let gone = Made {
        videos: &[("Left Screen", hd)],
        seconds: 12,
        ..Made::default()
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let own = folder.path().join("recordings");
    for (name, hours, made) in [
        ("split", 1, &split),
        ("one", 9, &one),
        ("five", 30, &five),
        ("sounds", 52, &sounds),
        ("gone", 77, &gone),
    ] {
        write(&own.join(name), now - hours * 3_600_000, made);
    }
    std::fs::remove_file(own.join("gone/Left Screen.mkv"))?;

    let mut app = Headless::prepare(folder.path())?;
    app.media.set_others(FakeFile {
        sounds: 1,
        end: Duration::from_secs(3725),
        ..FakeFile::video(1920, 1080)
    });
    let (media, writer) = (app.media.clone(), app.writer.clone());
    let sound = app.speaker.maker();
    let backends = Backends {
        playback: Some(PlaybackSystem {
            media: Arc::new(move || Ok(Arc::new(Drawn(media.clone())))),
            writer: Arc::new(move || Ok(Arc::new(writer.clone()))),
            sound,
            still: Arc::new(|_, _, _| Err(RecorderError::Closed.into())),
        }),
        ..app.backends()
    };
    app.run(backends)?;
    let mut shots = Shots {
        cx: context(&app),
        out,
        app: &app,
        state: None,
    };
    shots.look(Theme::Dark, 1.0)?;
    let still = |_: &mut Window, _: &mut App, _: &Entity<RecordingPlayer>| {};
    shots.take("media", WINDOW, 0, still)?;
    shots.state = Some(RecorderState {
        phase: Phase::Recording,
        elapsed: Duration::from_secs(754),
        bytes_written: 184_000_000,
        ..RecorderState::default()
    });
    shots.take("media-recording", WINDOW, 0, still)?;
    shots.state = None;
    shots.take("media-large", LARGE, 0, |window, cx, player| {
        player.update(cx, |player, cx| {
            player.press(Press::Skip(260), false, window, cx);
        });
    })?;
    for (name, mode) in [
        ("rows", LayoutMode::Rows),
        ("grid", LayoutMode::Grid),
        ("side-by-side", LayoutMode::SideBySide),
        ("spiral", LayoutMode::Spiral),
    ] {
        let pick = move |_: &mut Window, cx: &mut App, player: &Entity<RecordingPlayer>| {
            player.update(cx, |player, cx| player.pick_layout(mode, cx));
        };
        shots.take(&format!("player-five-{name}"), LARGE, 2, pick)?;
        shots.take(&format!("player-three-{name}"), WINDOW, 0, pick)?;
    }
    shots.take("player-one", WINDOW, 1, still)?;
    shots.take("player-alone", WINDOW, 0, |window, cx, player| {
        player.update(cx, |player, cx| {
            player.press(Press::Video(1), false, window, cx);
        });
    })?;
    shots.take("player-sound-only", WINDOW, 3, still)?;
    shots.take("player-missing", WINDOW, 4, still)?;
    shots.take("player-full-screen", LARGE, 0, |window, cx, player| {
        player.update(cx, |player, cx| {
            player.press(Press::FullScreen, false, window, cx);
        });
    })?;
    shots.take("player-layouts", WINDOW, 0, |window, cx, _| {
        window.click("layout", cx);
    })?;
    shots.take("player-video-menu", WINDOW, 0, |window, cx, _| {
        window.right_click("video-Desk Camera", cx);
    })?;
    shots.take("player-recording-menu", WINDOW, 0, |window, cx, _| {
        let at = window.find_all("header")[1].bounds().center();
        window.pointer_down(at, MouseButton::Right, cx);
        window.pointer_up(at, MouseButton::Right, cx);
    })?;
    shots.take("player-arrange-keys", WINDOW, 0, |window, cx, player| {
        player.update(cx, |player, cx| {
            player.pick_layout(LayoutMode::Custom, cx);
        });
        window.render_frame(cx);
        window.hover("arrange-hint", cx);
    })?;
    shots.take("player-custom", WINDOW, 0, |window, cx, player| {
        player.update(cx, |player, cx| {
            player.pick_layout(LayoutMode::Custom, cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);
        // Held in the middle of a drag, in line with another one.
        let from = window.find("video-Desk Camera").bounds().center();
        let to = from + point(px(-20.0), px(-70.0));
        window.change_modifiers(Modifiers::default(), cx);
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(
            from + point(px(-8.0), px(-30.0)),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(to, Some(MouseButton::Left), cx);
    })?;
    app.services.settings.set(&PlaybackSettings::default())?;
    let _ = std::fs::remove_file(own.join("split").join("view.json"));
    shots.take("player-smallest", SMALLEST, 0, still)?;
    shots.look(Theme::Light, 1.0)?;
    shots.take("player-light", WINDOW, 0, still)?;
    shots.look(Theme::Dark, 2.0)?;
    shots.take("media-narrow", SMALLEST, usize::MAX, still)?;
    shots.take("player-narrow", size(px(820.0), px(1300.0)), 0, still)?;
    shots.look(Theme::Dark, 1.0)?;
    shots.take("player-stacked", size(px(820.0), px(900.0)), 0, still)?;
    editor(&mut shots, &own)?;
    let out = shots.out.clone();
    drop(shots);
    drop(app);

    let mut app = Headless::prepare(folder.path())?;
    let missing = || RecorderError::FfmpegMissing {
        hint: String::new(),
    };
    let backends = Backends {
        playback: Some(PlaybackSystem {
            media: Arc::new(move || Err(missing())),
            writer: Arc::new(move || Err(missing())),
            sound: Arc::new(|| Box::new(SilentOutput::new("Nothing is played here."))),
            still: Arc::new(|_, _, _| Err(RecorderError::Closed.into())),
        }),
        ..app.backends()
    };
    app.run(backends)?;
    // Without what was made before.
    let _ = std::fs::remove_dir_all(app.services.paths.cache_dir.join("recording-previews"));
    let problem = "Recording needs ffmpeg, which was not found.";
    let problem = Diagnostic::warning(ServiceId::Recorder, "ffmpeg", problem);
    app.services.diagnostics.report(problem);
    let mut shots = Shots {
        cx: context(&app),
        out,
        app: &app,
        state: None,
    };
    shots.look(Theme::Dark, 1.0)?;
    shots.take("media-no-ffmpeg", WINDOW, 0, still)?;
    println!("{}", shots.out.display());
    Ok(())
}

/// Trimming, saving and versions.
fn editor(shots: &mut Shots<'_>, own: &Path) -> Result<()> {
    let split = own.join("split");
    for (index, name) in ["Microphone Mix", "Spotify", "Game", "Voice chat"]
        .into_iter()
        .enumerate()
    {
        std::fs::write(split.join(format!("{name}.flac")), sound(754, index as f32))?;
    }
    let edit = |window: &mut Window, cx: &mut App, player: &Entity<RecordingPlayer>| {
        player.read(cx).focus_handle().focus(window, cx);
        presses(window, cx, player, &[Press::Edit]);
    };
    let trim = |window: &mut Window, cx: &mut App, player: &Entity<RecordingPlayer>| {
        let skip = Press::Skip;
        presses(window, cx, player, &[skip(95), Press::SetStart, skip(317)]);
        presses(window, cx, player, &[Press::SetEnd, skip(-140)]);
    };
    let keys = |keys: &'static [&'static str]| {
        move |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            for key in keys {
                window.press(key, cx);
                window.render_frame(cx);
            }
        }
    };
    let click = |id: &'static str| {
        move |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| window.click(id, cx)
    };
    shots.steps("player-edit", WINDOW, 0, vec![Box::new(edit)])?;
    shots.steps(
        "player-trim",
        WINDOW,
        0,
        vec![Box::new(edit), Box::new(trim)],
    )?;
    shots.steps(
        "player-trim-large",
        LARGE,
        0,
        vec![
            Box::new(edit),
            Box::new(trim),
            Box::new(keys(&["=", "=", "="])),
        ],
    )?;
    for (name, key) in [
        ("player-save-menu", None),
        ("player-unsaved", Some("escape")),
    ] {
        let last: Step = match key {
            Some(key) => {
                Box::new(move |window: &mut Window, cx: &mut App, _: &_| window.press(key, cx))
            }
            None => Box::new(click("save-menu")),
        };
        shots.steps(name, WINDOW, 0, vec![Box::new(edit), Box::new(trim), last])?;
    }
    for (name, size) in [
        ("player-trim-smallest", SMALLEST),
        ("player-trim-stacked", size(px(820.0), px(900.0))),
    ] {
        shots.steps(name, size, 0, vec![Box::new(edit), Box::new(trim)])?;
    }

    effects(shots, &edit)?;
    texts(shots, &edit)?;

    // Something that is written takes a while.
    shots.app.writer.take_time(Duration::from_secs(4));
    let save: Vec<Step> = vec![Box::new(edit), Box::new(trim), Box::new(keys(&["ctrl-s"]))];
    shots.steps("player-saving", WINDOW, 0, save)?;
    let finish = |shots: &mut Shots<'_>| {
        while shots.app.services.exports.is_busy() {
            settle_closed(&mut shots.cx);
        }
    };
    finish(shots);
    shots.app.writer.take_time(Duration::ZERO);
    let shorter = |window: &mut Window, cx: &mut App, player: &Entity<RecordingPlayer>| {
        let keys = [Press::Skip(40), Press::SetStart];
        presses(window, cx, player, &keys);
    };
    let save: Vec<Step> = vec![
        Box::new(edit),
        Box::new(shorter),
        Box::new(keys(&["ctrl-s"])),
        Box::new(|_, _, _| std::thread::sleep(Duration::from_millis(500))),
        Box::new(keys(&["escape"])),
    ];
    shots.steps("player-versions", WINDOW, 0, save)?;
    finish(shots);
    let menu = |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
        window.right_click(("version", 2_u32), cx);
    };
    shots.steps("player-version-menu", WINDOW, 0, vec![Box::new(menu)])?;
    let chosen = |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
        window.click(("version", 3_u32), cx);
    };
    shots.steps(
        "player-version-delete",
        WINDOW,
        0,
        vec![Box::new(chosen), Box::new(keys(&["delete"]))],
    )?;
    let replace = |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
        let elements = window.elements().into_iter();
        let mut items = elements.filter(|item| item.role() == Some(Role::MenuItem));
        let item = items.find(|item| item.label().is_some_and(|label| label.contains("in place")));
        if let Some(at) = item.map(|item| item.bounds().center()) {
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        }
    };
    let steps: Vec<Step> = vec![
        Box::new(edit),
        Box::new(trim),
        Box::new(click("save-menu")),
        Box::new(replace),
    ];
    shots.steps("player-replace", WINDOW, 0, steps)?;
    shots.steps("player-versions-smallest", SMALLEST, usize::MAX, vec![])?;
    shots.look(Theme::Light, 1.0)?;
    shots.steps(
        "player-trim-light",
        WINDOW,
        0,
        vec![Box::new(edit), Box::new(trim)],
    )?;
    shots.look(Theme::Dark, 2.0)?;
    shots.steps(
        "player-trim-narrow",
        size(px(820.0), px(1300.0)),
        0,
        vec![Box::new(edit), Box::new(trim)],
    )?;
    shots.look(Theme::Dark, 1.0)
}

/// Texts on a video, being typed, chosen and pulled.
fn texts(
    shots: &mut Shots<'_>,
    edit: &(impl Fn(&mut Window, &mut App, &Entity<RecordingPlayer>) + Copy + 'static),
) -> Result<()> {
    let add = |window: &mut Window, cx: &mut App, player: &Entity<RecordingPlayer>| {
        presses(window, cx, player, &[Press::Skip(120), Press::AddText]);
    };
    let write = |words: &'static str| {
        move |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            window.input(words, cx);
        }
    };
    let look = |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
        window.click("text-bold", cx);
        window.press("escape", cx);
    };
    let begun = || -> Vec<Step> {
        vec![
            Box::new(*edit),
            Box::new(add),
            Box::new(write("The new menu opens at the pointer")),
        ]
    };
    let two = || -> Vec<Step> {
        let mut steps = begun();
        steps.push(Box::new(look));
        steps.push(Box::new(add));
        steps.push(Box::new(write("Release 2.0")));
        steps.push(Box::new(
            |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
                window.press("escape", cx);
                for _ in 0..30 {
                    window.press("shift-up", cx);
                }
            },
        ));
        steps
    };
    shots.steps("player-text", WINDOW, 0, begun())?;
    shots.steps("player-texts-large", LARGE, 0, two())?;

    let mut menu = two();
    menu.push(Box::new(
        |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            window.right_click(("text", 0_usize), cx);
        },
    ));
    shots.steps("player-text-menu", WINDOW, 0, menu)?;
    let mut held = two();
    held.push(Box::new(
        |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            let at = window.find(("text-box", 1_usize)).bounds().center();
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.render_frame(cx);
            let to = at + point(px(3.0), px(20.0));
            window.pointer_move(to, Some(MouseButton::Left), cx);
        },
    ));
    shots.steps("player-text-held", WINDOW, 0, held)?;
    shots.steps("player-text-smallest", SMALLEST, 0, begun())
}

/// Effects on a video and a sound, one of which is left out.
fn effects(
    shots: &mut Shots<'_>,
    edit: &(impl Fn(&mut Window, &mut App, &Entity<RecordingPlayer>) + Copy + 'static),
) -> Result<()> {
    let open = |window: &mut Window, cx: &mut App, player: &Entity<RecordingPlayer>| {
        presses(window, cx, player, &[Press::Skip(120)]);
        click_label(window, "Effects", cx);
    };
    let row = |row: usize| {
        move |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            window.click(("effect", row), cx);
        }
    };
    let slide = |label: &'static str, share: f32| {
        move |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            let all = window.elements().into_iter();
            let mut found = all.filter(|element| element.label() == Some(label));
            if let Some(slider) = found.next_back() {
                let bounds = slider.bounds();
                let at = point(bounds.left() + bounds.size.width * share, bounds.center().y);
                window.pointer_move(at, None, cx);
                window.pointer_down(at, MouseButton::Left, cx);
                window.pointer_up(at, MouseButton::Left, cx);
            }
        }
    };
    let click = |id: &'static str| {
        move |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            window.click(id, cx);
        }
    };
    // Some rows are out of view, where the keys go as well.
    let keys = |key: &'static str, times: usize| {
        move |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            for _ in 0..times {
                window.press(key, cx);
            }
        }
    };
    let look = || -> Vec<Step> {
        vec![
            Box::new(*edit),
            Box::new(open),
            Box::new(row(3)),
            Box::new(click("include")),
            Box::new(row(2)),
            Box::new(slide("Saturation", 0.0)),
            Box::new(slide("Blur", 0.4)),
        ]
    };
    let heard = || -> Vec<Step> {
        let mut steps = look();
        steps.push(Box::new(row(2)));
        steps.push(Box::new(keys("down", 2)));
        steps.push(Box::new(slide("Volume", 0.9)));
        steps.push(Box::new(click("reducenoise")));
        steps
    };
    let mut whole = heard();
    whole.push(Box::new(row(4)));
    whole.push(Box::new(keys("up", 4)));
    whole.push(Box::new(slide("Fade in", 0.2)));
    shots.steps("player-effects", WINDOW, 0, look())?;
    shots.steps("player-effects-large", LARGE, 0, look())?;
    shots.steps("player-effects-sound", WINDOW, 0, heard())?;
    shots.steps("player-effects-whole", WINDOW, 0, whole)?;
    let begun: Vec<Step> = vec![Box::new(*edit), Box::new(open)];
    shots.steps("player-effects-smallest", SMALLEST, 0, begun)?;
    let mut tracks = heard();
    tracks.push(Box::new(
        |window: &mut Window, cx: &mut App, _: &Entity<RecordingPlayer>| {
            click_label(window, "Tracks", cx);
        },
    ));
    shots.steps("player-effects-tracks", WINDOW, 0, tracks)
}

fn click_label(window: &mut Window, label: &str, cx: &mut App) {
    let mut all = window.elements().into_iter();
    let Some(found) = all.rfind(|element| element.label() == Some(label)) else {
        return;
    };
    let at = found.bounds().center();
    window.pointer_move(at, None, cx);
    window.pointer_down(at, MouseButton::Left, cx);
    window.pointer_up(at, MouseButton::Left, cx);
}

fn presses(window: &mut Window, cx: &mut App, player: &Entity<RecordingPlayer>, presses: &[Press]) {
    player.update(cx, |player, cx| {
        for press in presses {
            player.press(*press, false, window, cx);
        }
    });
}

/// So many seconds of something that rises and falls, as a WAV file. What reads it looks at the content and not at
/// the name.
fn sound(seconds: u32, kind: f32) -> Vec<u8> {
    const RATE: u32 = 4000;
    let bytes = seconds * RATE * 2;
    let mut file = Vec::with_capacity(bytes as usize + 44);
    file.extend(b"RIFF");
    file.extend((bytes + 36).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    file.extend([1_u16, 1].map(u16::to_le_bytes).concat());
    file.extend([RATE, RATE * 2].map(u32::to_le_bytes).concat());
    file.extend([2_u16, 16].map(u16::to_le_bytes).concat());
    file.extend(b"data");
    file.extend(bytes.to_le_bytes());
    for at in 0..seconds * RATE {
        let time = at as f32 / RATE as f32;
        let words = (time * (0.7 + kind * 0.2)).sin().max(0.0);
        let parts = (time * 0.021 + kind * 2.0).sin() * 0.5 + 0.5;
        let level = words * parts * (0.7 + 0.3 * (time * 3.1).sin());
        let sample = level * (time * 1300.0).sin() * 30_000.0;
        file.extend((sample as i16).to_le_bytes());
    }
    file
}

/// Shows the newest recording of a folder with the real ffmpeg.
fn real(out: &Path, recordings: &Path) -> Result<()> {
    let folder = tempfile::tempdir()?;
    let mut app = Headless::prepare(folder.path())?;
    let mut settings: RecorderSettings = app.services.settings.get();
    settings.output_dir = recordings.display().to_string();
    app.services.settings.set(&settings)?;
    let backends = Backends {
        playback: Some(PlaybackSystem {
            sound: app.speaker.maker(),
            ..PlaybackSystem::system(&app.services)
        }),
        ..app.backends()
    };
    app.run(backends)?;
    let mut shots = Shots {
        cx: context(&app),
        out: out.to_owned(),
        app: &app,
        state: None,
    };
    shots.look(Theme::Dark, 1.0)?;
    shots.take("real-start", LARGE, 0, |_, _, _| {})?;
    shots.take("real-later", LARGE, 0, |window, cx, player| {
        player.update(cx, |player, cx| {
            player.press(Press::Skip(30), false, window, cx);
        });
    })?;
    Ok(())
}

fn context(app: &Headless) -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    // The services work on threads of their own.
    cx.allow_parking();
    let (services, requests) = (app.services.clone(), app.requests.clone());
    cx.update(|cx: &mut App| app::install(services, requests, cx));
    cx
}

type Step = Box<dyn FnOnce(&mut Window, &mut App, &Entity<RecordingPlayer>)>;

struct Shots<'a> {
    cx: HeadlessAppContext,
    out: PathBuf,
    app: &'a Headless,
    /// What the recorder does meanwhile.
    state: Option<RecorderState>,
}

impl Shots<'_> {
    fn look(&mut self, theme: Theme, ui_scale: f64) -> Result<()> {
        self.app.services.settings.set(&Appearance {
            theme,
            accent: Accent::Green,
            glass: false,
            ui_scale,
            ..Default::default()
        })?;
        self.cx.run_until_parked();
        Ok(())
    }

    /// Opens the list and the recording in this row, does something with its player, and saves what that
    /// looks like.
    fn take(
        &mut self,
        name: &str,
        size: Size<Pixels>,
        row: usize,
        act: impl FnOnce(&mut Window, &mut App, &Entity<RecordingPlayer>) + 'static,
    ) -> Result<()> {
        self.steps(name, size, row, vec![Box::new(act)])
    }

    /// The same with several things to do, each when what the one before has started is over.
    fn steps(
        &mut self,
        name: &str,
        size: Size<Pixels>,
        row: usize,
        steps: Vec<Step>,
    ) -> Result<()> {
        if !is_wanted(name) {
            return Ok(());
        }
        let cx = &mut self.cx;
        let entry = pages::find("media").ok_or("no such page")?;
        let mut main = None;
        let window = cx.open_window(size, |window, cx| {
            let view = cx.new(|cx| MainWindow::new(entry, window, cx));
            main = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        let main: Entity<MainWindow> = main.ok_or("the window has no view")?;
        let window: AnyWindowHandle = window.into();
        let page = cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let page = main.read(cx).current_view()?.downcast::<MediaPage>();
            page.ok()
        })?;
        let page = page.ok_or("not the page Media")?;
        if let Some(state) = self.state.clone() {
            page.update(cx, |page, cx| page.pretend(state, cx));
        }
        settle(cx, window, 10)?;
        cx.update_window(window, |_, window, cx| {
            if let Some(row) = window.find_all("header").get(row) {
                let at = row.bounds().center();
                window.pointer_down(at, MouseButton::Left, cx);
                window.pointer_up(at, MouseButton::Left, cx);
                window.pointer_move(point(px(1.0), px(1.0)), None, cx);
            }
        })?;
        ready(cx, window, &page)?;
        for act in steps {
            let player = page.read_with(cx, |page, _| page.recording_player().cloned());
            let Some(player) = player else {
                break;
            };
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                act(window, cx, &player);
                window.render_frame(cx);
            })?;
            drop(player);
            settle(cx, window, 10)?;
            ready(cx, window, &page)?;
        }
        let picture = cx.capture_screenshot(window)?;
        picture.save(self.out.join(format!("{name}.png")))?;
        cx.update_window(window, |_, window, _| window.remove_window())?;
        // Or the page would live on, with its player.
        drop((main, page));
        settle_closed(cx);
        // Every picture starts from the usual layout.
        self.app
            .services
            .settings
            .set(&PlaybackSettings::default())?;
        for recording in ["split", "five"] {
            let root = self.app.services.settings.get::<RecorderSettings>();
            let folder = root.output_folder().join(recording);
            let _ = std::fs::remove_file(folder.join("view.json"));
            // Neither does a draft stay.
            if !folder.join("versions").exists() {
                let _ = std::fs::remove_file(folder.join("edits.json"));
            }
        }
        Ok(())
    }
}

/// Whether this picture is asked for: with `ONLY=media,player-trim` only those are made.
fn is_wanted(name: &str) -> bool {
    std::env::var("ONLY").map_or(true, |only| only.split(',').any(|one| one == name))
}

/// Pictures come from threads, and timers from the clock.
fn settle(cx: &mut HeadlessAppContext, window: AnyWindowHandle, times: usize) -> Result<()> {
    for _ in 0..times {
        std::thread::sleep(Duration::from_millis(20));
        cx.advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
    }
    Ok(())
}

fn settle_closed(cx: &mut HeadlessAppContext) {
    for _ in 0..5 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits for the pictures of the player, if it will have any.
fn ready(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    page: &Entity<MediaPage>,
) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        settle(cx, window, 3)?;
        let is_done = page.read_with(cx, |page, cx| {
            let session = |player: &RecordingPlayer| player.folder().to_owned();
            let folder = page
                .recording_player()
                .map(|player| session(player.read(cx)));
            // The one that takes longest.
            let five = folder.map(|folder| folder.with_file_name("five"));
            let is_there = |five: &PathBuf| five.is_dir();
            if (five.filter(is_there)).is_some_and(|five| page.preview_of(&five, cx).is_none()) {
                return false;
            }
            let player = page.recording_player();
            player.is_none_or(|player| {
                let player = player.read(cx);
                player.has_pictures() || player.placed().is_empty()
            })
        });
        if is_done || Instant::now() > until {
            return settle(cx, window, 25);
        }
    }
}
