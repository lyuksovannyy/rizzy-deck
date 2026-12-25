//! Renders the Recorder page to PNG files without opening a window. No device, no desktop and no
//! network is touched: the services run with stand-ins, below a temporary folder. The pictures of
//! Discord's streams are missing for that reason.
//!
//! ```sh
//! cargo run -p rizzy-deck --example recorder_screenshots -- docs/screenshots
//! ```

#[path = "../tests/support/recorder.rs"]
mod support;

use deck_capture::CaptureError;
use deck_core::accent::Accent;
use deck_core::color::Rgb;
use deck_core::settings::{Appearance, Theme};
use deck_macos::Permission;
use deck_recorder::{
    AudioTrackSpec, FrameRate, IsoSource, RecorderHandle, RecorderSettings, Scene, SceneCollection,
    SceneItem, SourceSpec, TextSource,
};
use deck_sunbird::clock;
use deck_sunbird::protocol::{SourceType, StreamKey, source_id};
use deck_sunbird::ring::Format;
use deck_sunbird::sender::Server;
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, HeadlessAppContext, MouseButton,
    Pixels, ScrollDelta, Size, point, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::recorder::{RecorderPage, Tab, View};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{Backends, Media, ServiceId, Services};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const SMALLEST: Size<Pixels> = size(px(820.0), px(520.0));

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let out = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .unwrap_or_else(|| "docs/screenshots".into()),
    );
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    let server = Arc::new(support::discord(folder.path()));
    server.set_state(support::call());
    let voice = server.clone();
    // Ends with the process.
    std::thread::spawn(move || speak(&voice));
    write_recordings(folder.path())?;
    let app = support::start(folder.path(), support::with_discord(folder.path()));
    let cx = context(&app);
    let recorder = app.services.recorder.handle()?;
    furnish(&recorder, folder.path())?;
    wait("the call", || {
        app.services.media.discord().participants().len() == 4
    });

    let mut shots = Shots { cx, out, app: &app };
    shots.look(Accent::Green, 1.0)?;
    let select = |page: &mut RecorderPage, cx: &mut Context<RecorderPage>| {
        let item = page.scene().and_then(|scene| scene.items.get(1));
        let id = item.map(|item| item.id.clone());
        page.select(id, cx);
    };
    shots.take("recorder-studio", WINDOW, select)?;
    shots.take("recorder-add-source", WINDOW, |page, cx| {
        page.open_add_source(cx);
    })?;
    shots.take("recorder-audio", WINDOW, |page, cx| {
        page.open_tab(Tab::Audio, cx);
    })?;

    app.camera.refuse(Some(
        "The service is not running. Start it with: systemctl --user start pipewire",
    ));
    let mut settings: RecorderSettings = app.services.settings.get();
    settings.record_sources = true;
    app.services.settings.set(&settings)?;
    shots.take("recorder-output", WINDOW, |page, cx| {
        page.open_tab(Tab::Output, cx);
    })?;
    shots.take("recorder-files", WINDOW, |page, cx| {
        page.open_tab(Tab::Output, cx);
    })?;
    settings.record_sources = false;
    app.services.settings.set(&settings)?;
    shots.take("recorder-output-end", WINDOW, |page, cx| {
        page.open_tab(Tab::Output, cx);
    })?;
    settings.record_sources = true;
    app.services.settings.set(&settings)?;
    shots.take("recorder-recordings", WINDOW, |page, cx| {
        page.show(View::Recordings, cx);
    })?;

    drop(recorder.start_replay());
    drop(recorder.start(Default::default()));
    wait("the recording", || {
        recorder.state().elapsed > Duration::from_secs(4)
    });
    shots.look(Accent::Purple, 1.0)?;
    shots.take("recorder-recording-purple", WINDOW, select)?;
    drop(recorder.stop());
    drop(recorder.stop_replay());

    shots.look(Accent::Green, 1.0)?;
    shots.take("recorder-stacked", SMALLEST, select)?;
    // At twice the size this window has about 370 design pixels left for the page.
    shots.look(Accent::Green, 2.0)?;
    shots.take("recorder-narrow", SMALLEST, select)?;
    shots.take("recorder-narrow-sources", SMALLEST, |page, cx| {
        page.open_add_source(cx);
    })?;
    shots.take("recorder-narrow-properties", SMALLEST, |page, cx| {
        select(page, cx);
        page.open_tab(Tab::Properties, cx);
    })?;
    shots.take("recorder-narrow-recordings", SMALLEST, |page, cx| {
        page.show(View::Recordings, cx);
    })?;
    shots.look(Accent::Green, 1.0)?;

    recorder.set_scenes(SceneCollection::of(Scene::new("Scene")))?;
    shots.take("recorder-empty", WINDOW, |_, _| {})?;
    let picker = SourceSpec::Display {
        id: Media::new_picker_id(deck_capture::PickTarget::Display),
    };
    let screen = SceneItem::new(picker, 0.0, 0.0, 1920.0, 1080.0);
    let scene = Scene::new("Screen").with_item(screen);
    recorder.set_scenes(SceneCollection::of(scene))?;
    shots.take("recorder-choose", WINDOW, |_, _| {})?;
    let mut scene = recorder.scenes().scenes.remove(0);
    let pattern = SourceSpec::Camera {
        id: "camera:test".into(),
    };
    let window = SourceSpec::Window {
        id: Media::new_picker_id(deck_capture::PickTarget::Window),
        title: String::new(),
    };
    scene.items = vec![
        SceneItem::new(pattern, 0.0, 0.0, 1920.0, 1080.0),
        SceneItem::new(window, 960.0, 80.0, 880.0, 495.0),
    ];
    scene.items[1].flip.horizontal = true;
    let window = scene.items[1].id.clone();
    recorder.set_scenes(SceneCollection::of(scene))?;
    shots.take("recorder-choose-one", WINDOW, |page, cx| {
        page.select(Some(window), cx);
    })?;
    let ffmpeg = settings.ffmpeg_path.clone();
    settings.ffmpeg_path = folder.path().join("ffmpeg").display().to_string();
    app.services.settings.set(&settings)?;
    wait("missing ffmpeg", || {
        !app.services.diagnostics.of(ServiceId::Recorder).is_empty()
    });
    shots.take("recorder-no-ffmpeg", WINDOW, |page, cx| {
        page.open_add_source(cx)
    })?;
    shots.take("recorder-no-ffmpeg-list", WINDOW, |page, cx| {
        page.show(View::Recordings, cx);
    })?;
    settings.ffmpeg_path = ffmpeg;
    app.services.settings.set(&settings)?;

    let many = [
        "Starting soon",
        "Game",
        "Talking",
        "Desk",
        "Guests",
        "Break",
        "The end",
    ];
    let mut scenes = SceneCollection::of(Scene::new("Intro"));
    scenes.scenes.extend(many.map(Scene::new));
    for item in ["Clock", "Notes", "Logo"] {
        let mut text = SceneItem::new(
            SourceSpec::Text(TextSource::default()),
            0.0,
            0.0,
            300.0,
            90.0,
        );
        text.name = item.into();
        scenes.scenes[1].items.push(text);
    }
    scenes.active = scenes.scenes[1].id.clone();
    recorder.set_scenes(scenes)?;
    shots.take("recorder-undo", WINDOW, |_, _| {})?;
    shots.take("recorder-scenes", WINDOW, |_, _| {})?;
    let out = shots.out.clone();
    drop(shots);

    // A new user, without the plugin.
    let folder = tempfile::tempdir()?;
    let app = support::start(folder.path(), support::with_plugin(folder.path(), true));
    let mut shots = Shots {
        cx: context(&app),
        out,
        app: &app,
    };
    shots.look(Accent::Green, 1.0)?;
    for name in ["recorder-no-plugin", "recorder-install-plugin"] {
        shots.take(name, WINDOW, |page, cx| page.open_add_source(cx))?;
    }
    let out = shots.out.clone();
    drop(shots);

    // The same with a copy of the program that came without the library.
    let folder = tempfile::tempdir()?;
    let app = support::start(folder.path(), support::with_plugin(folder.path(), false));
    let mut shots = Shots {
        cx: context(&app),
        out,
        app: &app,
    };
    shots.look(Accent::Green, 1.0)?;
    shots.take("recorder-no-plugin-library", WINDOW, |page, cx| {
        page.open_add_source(cx);
    })?;
    let out = shots.out.clone();
    drop(shots);

    // On a Mac that has not been told yet that this program may see the screen.
    let folder = tempfile::tempdir()?;
    let app = support::start(folder.path(), |backends| backends);
    app.screens.list(
        Vec::new(),
        vec![CaptureError::PermissionDenied {
            what: "the screen".into(),
            hint: Permission::ScreenRecording.advice(),
        }],
    );
    app.services.media.refresh();
    wait("the missing permission", || {
        app.services.media.screens_denied()
    });
    let mut shots = Shots {
        cx: context(&app),
        out,
        app: &app,
    };
    shots.look(Accent::Green, 1.0)?;
    shots.take("recorder-screen-permission", WINDOW, |page, cx| {
        page.open_add_source(cx);
    })?;
    let out = shots.out.clone();
    drop(shots);

    // The same without a recorder.
    let folder = tempfile::tempdir()?;
    let app = support::start(folder.path(), |backends| Backends {
        recorder: false,
        ..backends
    });
    let mut shots = Shots {
        cx: context(&app),
        out,
        app: &app,
    };
    shots.look(Accent::Green, 1.0)?;
    shots.take("recorder-unavailable", WINDOW, |_, _| {})?;
    println!("{}", shots.out.display());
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
    let (services, requests): (Services, _) = (app.services.clone(), app.requests.clone());
    cx.update(|cx: &mut App| app::install(services, requests, cx));
    cx
}

/// Lets the page follow what was pressed.
fn settle(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Result<()> {
    for _ in 0..12 {
        cx.advance_clock(Duration::from_millis(60));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
    }
    Ok(())
}

/// Ann talks all the time, so that there is a meter with something on it.
fn speak(server: &Server) {
    let stream = StreamKey::audio(source_id("1001", SourceType::Voice));
    let format = Format::PcmI16 {
        rate: 48_000,
        channels: 1,
    };
    loop {
        let _ = server.publish(&stream, format, clock::now_ns(), 960, |slot| {
            for (index, sample) in slot.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let up = index / 40 % 2 == 0;
                *sample = if up { 5200_i16 } else { -5200 }.to_le_bytes();
            }
            true
        });
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !done() {
        eprintln!("{what} did not happen");
    }
}

/// Three scenes, the first one with a bit of everything.
fn furnish(recorder: &RecorderHandle, folder: &Path) -> Result<()> {
    let named = |mut item: SceneItem, name: &str| {
        item.name = name.into();
        item
    };
    let game = SourceSpec::Image {
        path: folder.join("game.png"),
    };
    landscape().save(folder.join("game.png"))?;
    let webcam = SourceSpec::Camera {
        id: "camera:test".into(),
    };
    let title = SourceSpec::Text(TextSource {
        text: "Game night".into(),
        size: 96,
        ..TextSource::default()
    });
    let strip = SourceSpec::Color {
        color: Rgb::new(16, 18, 24),
    };
    let mut camera = named(
        SceneItem::new(webcam, 1320.0, 700.0, 560.0, 315.0),
        "Camera",
    );
    camera.corner_radius = 24.0;
    let mut stream = SceneItem::new(
        SourceSpec::DiscordStream {
            user_id: "1001".into(),
        },
        40.0,
        40.0,
        640.0,
        360.0,
    );
    stream.visible = false;
    let mut strip = SceneItem::new(strip, 40.0, 880.0, 760.0, 150.0);
    strip.opacity = 0.8;
    strip.locked = true;
    let mut scene = Scene::new("Game")
        .with_item(named(
            SceneItem::new(game, 0.0, 0.0, 1920.0, 1080.0),
            "Game capture",
        ))
        .with_item(camera)
        .with_item(named(strip, "Lower third"))
        .with_item(named(
            SceneItem::new(title, 80.0, 900.0, 680.0, 110.0),
            "Title",
        ))
        .with_item(named(stream, "Ann\u{2019}s stream"));
    scene.fps = FrameRate::FPS_30;
    let mut scenes = SceneCollection::of(scene);
    scenes.scenes.push(Scene::new("Talking"));
    scenes.scenes.push(Scene::new("Break"));
    recorder.set_scenes(scenes)?;

    let mut setup = recorder.setup();
    setup
        .audio
        .push(AudioTrackSpec::new("discord:1001:voice", "Ann"));
    let display = SourceSpec::Display {
        id: "display:test".into(),
    };
    setup.sources = vec![IsoSource::video("Test Display", display)];
    recorder.set_setup(setup);
    Ok(())
}

/// Something to show: hills in the evening.
fn landscape() -> image::RgbImage {
    image::RgbImage::from_fn(1920, 1080, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let sun = (x - 1240.0).hypot(y - 470.0);
        let mix = |from: [f32; 3], to: [f32; 3], at: f32| {
            let at = at.clamp(0.0, 1.0);
            image::Rgb([0, 1, 2].map(|c| (from[c] + (to[c] - from[c]) * at) as u8))
        };
        let hill = |height: f32, wave: f32, shift: f32| {
            1080.0 - height - (x / wave + shift).sin() * 60.0 - (x / wave * 2.7).sin() * 22.0
        };
        if y > hill(180.0, 210.0, 1.0) {
            image::Rgb([16, 22, 34])
        } else if y > hill(320.0, 330.0, 4.0) {
            image::Rgb([32, 42, 64])
        } else if y > hill(450.0, 460.0, 2.0) {
            image::Rgb([62, 66, 98])
        } else if sun < 90.0 {
            image::Rgb([255, 226, 170])
        } else {
            mix([40.0, 52.0, 98.0], [236.0, 148.0, 112.0], y / 720.0)
        }
    })
}

fn write_recordings(folder: &Path) -> Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let hours = |hours: u64| now - hours * 3_600_000;
    let voices = [
        ("local_mic", "Robin"),
        ("user_audio", "Ann"),
        ("user_audio", "Ben"),
        ("stream_video", "Ann"),
    ];
    let people = ["Robin", "Ann", "Ben", "Clara"];
    let own = folder.join("recordings");
    let put = support::recording;
    put(
        &own.join("a"),
        "recording",
        hours(1),
        "Game night",
        &voices,
        &people,
    );
    put(
        &own.join("2026-12-24 21-14-03"),
        "replay",
        hours(9),
        "",
        &[],
        &[],
    );
    put(
        &own.join("Interview"),
        "recording",
        hours(30),
        "",
        &voices[..1],
        &[],
    );
    let calls = folder.join("calls");
    put(
        &calls.join("b"),
        "recording",
        hours(52),
        "Rust study group",
        &voices,
        &people,
    );
    Ok(())
}

struct Shots<'a> {
    cx: HeadlessAppContext,
    out: PathBuf,
    app: &'a Headless,
}

impl Shots<'_> {
    fn look(&mut self, accent: Accent, ui_scale: f64) -> Result<()> {
        self.app.services.settings.set(&Appearance {
            theme: Theme::Dark,
            accent,
            glass: false,
            ui_scale,
            ..Default::default()
        })?;
        self.cx.run_until_parked();
        Ok(())
    }

    /// Opens the page, lets it settle, and saves what it looks like then.
    fn take(
        &mut self,
        name: &str,
        size: Size<Pixels>,
        prepare: impl FnOnce(&mut RecorderPage, &mut Context<RecorderPage>),
    ) -> Result<()> {
        let cx = &mut self.cx;
        let entry = pages::find("recorder").ok_or("no such page")?;
        let mut main = None;
        let window = cx.open_window(size, |window, cx| {
            let view = cx.new(|cx| MainWindow::new(entry, window, cx));
            main = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })?;
        let main: Entity<MainWindow> = main.ok_or("the window has no view")?;
        let window: AnyWindowHandle = window.into();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            if let Some(Ok(page)) = main
                .read(cx)
                .current_view()
                .map(|page| page.downcast::<RecorderPage>())
            {
                page.update(cx, prepare);
            }
        })?;
        // Pictures, meters and the lists come from threads, and timers from the clock.
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(25));
            cx.advance_clock(Duration::from_millis(60));
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
        }
        if name == "recorder-undo" {
            cx.update_window(window, |_, window, cx| {
                window.click("items", cx);
                for key in ["home", "down", "delete"] {
                    window.press(key, cx);
                    window.render_frame(cx);
                }
            })?;
            settle(cx, window)?;
        }
        if name == "recorder-scenes" {
            cx.update_window(window, |_, window, cx| window.click("scene-menu", cx))?;
            settle(cx, window)?;
        }
        if name.starts_with("recorder-no-plugin") {
            let down = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
            cx.update_window(window, |_, window, cx| {
                window.scroll("recorder-side", down, cx);
            })?;
            settle(cx, window)?;
        }
        if name == "recorder-install-plugin" {
            cx.update_window(window, |_, window, cx| window.click("install-plugin", cx))?;
            settle(cx, window)?;
        }
        if name == "recorder-files" {
            cx.update_window(window, |_, window, cx| {
                window.click("choose-files", cx);
                window.render_frame(cx);
            })?;
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
        }
        if name.ends_with("recordings") {
            cx.update_window(window, |_, window, cx| {
                let at = window.find_by_label("Game night").bounds().center();
                window.pointer_down(at, MouseButton::Left, cx);
                window.pointer_up(at, MouseButton::Left, cx);
                window.render_frame(cx);
            })?;
        }
        if matches!(
            name,
            "recorder-narrow-sources" | "recorder-narrow-properties"
        ) {
            let down = ScrollDelta::Pixels(point(px(0.0), px(-400.0)));
            cx.update_window(window, |_, window, cx| {
                window.scroll("studio", down, cx);
                window.render_frame(cx);
            })?;
        }
        if name.ends_with("-end") {
            let down = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
            cx.update_window(window, |_, window, cx| {
                window.scroll("recorder-side", down, cx);
                window.render_frame(cx);
            })?;
        }
        let picture = cx.capture_screenshot(window)?;
        picture.save(self.out.join(format!("{name}.png")))?;
        cx.update_window(window, |_, window, _| window.remove_window())?;
        // Or the page would live on, with its preview.
        drop(main);
        // Tasks end when they are run once more, and the recorder notices with the next frame.
        for _ in 0..10 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(25));
        }
        Ok(())
    }
}
