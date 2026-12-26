//! Renders the Recorder page to PNG files without opening a window. No device, no desktop and no
//! network is touched: the services run with stand-ins, below a temporary folder. The states of a
//! recording are made up, so that they are the same on every machine.
//!
//! ```sh
//! cargo run -p rizzy-deck --example recorder_screenshots -- docs/screenshots
//! ```

#[path = "../tests/support/recorder.rs"]
#[allow(dead_code, reason = "only the tests have a call")]
mod support;

use deck_capture::{CaptureError, CaptureSource};
use deck_core::accent::Accent;
use deck_core::color::Rgb;
use deck_core::media::SourceInfo;
use deck_core::serde_json::{self, Value};
use deck_core::settings::{Appearance, Theme};
use deck_macos::Permission;
use deck_recorder::MANIFEST_FILE;
use deck_recorder::{
    CanvasSize, FrameRate, FrameReport, IsoSource, Phase, RecorderHandle, RecorderMode,
    RecorderSettings, RecorderState, Scene, SceneCollection, SceneItem, Shortfall, SourceSpec,
    SplitRules, SplitSetup, TextSource, TrackHealth, TrackKind, TrackSource, TrackState,
};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, HeadlessAppContext, MouseButton,
    Pixels, ScrollDelta, Size, point, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::recorder::{RecorderPage, Tab, View};
use rizzy_deck::services::headless::{Answer, FakeSound, Headless};
use rizzy_deck::services::{Backends, Diagnostic, Media, ServiceId, Services, Sharing};
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const LARGE: Size<Pixels> = size(px(1720.0), px(1000.0));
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
    write_recordings(folder.path())?;
    let sound = FakeSound::default();
    sound.allow_copies();
    for name in ["Spotify", "Firefox", "Celeste"] {
        sound.play(name);
    }
    let app = support::start(folder.path(), |backends| Backends {
        routing: Some(Arc::new(move || Ok(Arc::new(sound.clone())))),
        ..backends
    });
    app.screens.list(desktop(), Vec::new());
    app.services.media.refresh();
    let cx = context(&app);
    let recorder = app.services.recorder.handle()?;
    furnish(&recorder, folder.path())?;

    let mut shots = Shots { cx, out, app: &app };
    shots.look(Theme::Dark, Accent::Green, 1.0)?;
    let select = |page: &mut RecorderPage, cx: &mut Context<RecorderPage>| {
        let item = page.scene().and_then(|scene| scene.items.get(1));
        let id = item.map(|item| item.id.clone());
        page.select(id, cx);
    };
    shots.take("recorder-studio", WINDOW, select)?;
    shots.take("recorder-studio-large", LARGE, select)?;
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

    shots.look(Theme::Dark, Accent::Purple, 1.0)?;
    shots.take("recorder-recording-purple", WINDOW, |page, cx| {
        select(page, cx);
        page.pretend(recording(None), cx);
    })?;
    shots.look(Theme::Light, Accent::Green, 1.0)?;
    shots.take("recorder-studio-light", WINDOW, select)?;
    shots.look(Theme::Dark, Accent::Green, 1.0)?;
    shots.take("recorder-rate-missed", WINDOW, |page, cx| {
        page.pretend(recording(Some(Shortfall::Encoder)), cx);
    })?;

    // Every shape of a canvas, in windows of every size.
    let normal = recorder.scenes();
    for (name, width, height) in [
        ("recorder-canvas-21x9", 3440, 1440),
        ("recorder-canvas-4x3", 1440, 1080),
        ("recorder-canvas-9x16", 1080, 1920),
    ] {
        recorder.set_scenes(SceneCollection::of(shaped(width, height, folder.path())))?;
        shots.take(name, WINDOW, |page, cx| {
            let id = page
                .scene()
                .and_then(|scene| Some(scene.items.last()?.id.clone()));
            page.select(id, cx);
        })?;
    }
    shots.take("recorder-canvas-9x16-large", LARGE, |_, _| {})?;
    // A screen at its own size on a smaller canvas.
    let mut large = shaped(1920, 1080, folder.path());
    let item = SceneItem::new(
        large.items[0].source.clone(),
        -768.0,
        -432.0,
        3456.0,
        1944.0,
    );
    large.items = vec![item];
    recorder.set_scenes(SceneCollection::of(large))?;
    let last = |page: &mut RecorderPage, cx: &mut Context<RecorderPage>| {
        let item = page.scene().and_then(|scene| scene.items.last());
        let id = item.map(|item| item.id.clone());
        page.select(id, cx);
    };
    shots.take("recorder-canvas-larger", WINDOW, last)?;
    shots.take(
        "recorder-canvas-larger-small",
        size(px(900.0), px(600.0)),
        last,
    )?;
    recorder.set_scenes(normal)?;

    split(&mut shots, &recorder)?;

    shots.look(Theme::Dark, Accent::Green, 1.0)?;
    shots.take("recorder-stacked", SMALLEST, select)?;
    // At twice the size this window has about 370 design pixels left for the page.
    shots.look(Theme::Dark, Accent::Green, 2.0)?;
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
    shots.look(Theme::Dark, Accent::Green, 1.0)?;

    recorder.set_scenes(SceneCollection::of(Scene::new("Scene")))?;
    shots.take("recorder-empty", WINDOW, |_, _| {})?;
    let picker = SourceSpec::Display {
        id: Media::new_picker_id(deck_capture::PickTarget::Display),
    };
    let screen = SceneItem::new(picker, 0.0, 0.0, 1920.0, 1080.0);
    let scene = Scene::new("Screen").with_item(screen);
    recorder.set_scenes(SceneCollection::of(scene))?;
    shots.take("recorder-choose", WINDOW, |_, _| {})?;
    // Below a note there is little room for it.
    let note =
        "The recordings of the last time were not finished, and are repaired when you open them.";
    let diagnostics = &app.services.diagnostics;
    diagnostics.report(Diagnostic::warning(ServiceId::Recorder, "note", note));
    shots.take(
        "recorder-choose-small",
        size(px(900.0), px(600.0)),
        |_, _| {},
    )?;
    shots.take("recorder-choose-smallest", SMALLEST, |_, _| {})?;
    diagnostics.clear(ServiceId::Recorder, "note");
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
    app.screens.answer(Answer::Cancel);
    for item in &recorder.scenes().scenes[0].items {
        if let source @ SourceSpec::Window { .. } = &item.source {
            app.services.media.ask(source);
            wait("the refusal", || {
                matches!(app.services.media.sharing(source), Sharing::NotShared(_))
            });
        }
    }
    let window = recorder.scenes().scenes[0].items[1].id.clone();
    shots.take("recorder-not-shared-one", WINDOW, |page, cx| {
        page.select(Some(window), cx);
    })?;
    let both = recorder.scenes();
    let mut alone = both.clone();
    alone.scenes[0].items.remove(0);
    recorder.set_scenes(alone)?;
    shots.take("recorder-not-shared", WINDOW, |_, _| {})?;
    recorder.set_scenes(both)?;
    let setup = recorder.setup();
    let mut apart = setup.clone();
    for name in ["Second screen", "Chat on the laptop beside the desk"] {
        let id = Media::new_picker_id(deck_capture::PickTarget::Display);
        let source = SourceSpec::Display { id };
        app.services.media.ask(&source);
        wait("the refusal", || {
            matches!(app.services.media.sharing(&source), Sharing::NotShared(_))
        });
        apart.sources.push(IsoSource::video(name, source));
    }
    recorder.set_setup(apart);
    shots.take("recorder-files-not-shared", WINDOW, |page, cx| {
        page.open_tab(Tab::Output, cx);
    })?;
    recorder.set_setup(setup);
    app.screens.answer(Answer::Choose);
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
    shots.take("recorder-mode", WINDOW, |_, _| {})?;
    // The camera has a scene of its own, and then that scene is deleted.
    let camera = app.services.camera.clone();
    let mut scenes = recorder.scenes();
    let own = scenes.scenes[4].id.clone();
    camera.set_scene(Some(&own))?;
    shots.take("recorder-camera-scene", WINDOW, |page, cx| {
        page.open_tab(Tab::Output, cx);
    })?;
    scenes.scenes.retain(|scene| scene.id != own);
    recorder.set_scenes(scenes)?;
    shots.take("recorder-camera-scene-deleted", WINDOW, |page, cx| {
        page.open_tab(Tab::Output, cx);
    })?;
    camera.set_scene(None)?;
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
    shots.look(Theme::Dark, Accent::Green, 1.0)?;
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
    shots.look(Theme::Dark, Accent::Green, 1.0)?;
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
        ));
    scene.fps = FrameRate::FPS_60;
    let mut scenes = SceneCollection::of(scene);
    scenes.scenes.push(Scene::new("Talking"));
    scenes.scenes.push(Scene::new("Break"));
    recorder.set_scenes(scenes)?;

    let mut setup = recorder.setup();
    let display = SourceSpec::Display {
        id: "display:test".into(),
    };
    setup.sources = vec![IsoSource::video("Left Screen", display)];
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

/// What a desktop with two screens has to record.
fn desktop() -> Vec<CaptureSource> {
    use deck_capture::SourceSpec::{Camera, Display, Window};
    let source = |id: &str, name: &str, detail: &str, spec: deck_capture::SourceSpec, size| {
        let (width, height) = size;
        CaptureSource {
            info: SourceInfo::new(id, spec.kind(), name).with_detail(detail),
            spec,
            size: Some(deck_capture::Size::new(width, height)),
            formats: Vec::new(),
        }
    };
    let window = |id: &str, app: &str, title: &str, size| {
        let spec = Window {
            id: id.into(),
            app: app.into(),
            title: title.into(),
        };
        source(&format!("window:{id}"), title, app, spec, size)
    };
    let screen = |id: &str| Display { id: id.into() };
    vec![
        source(
            "display:test",
            "Left Screen",
            "DP-1",
            screen("test"),
            (2560, 1440),
        ),
        source(
            "display:right",
            "Right Screen",
            "DP-2",
            screen("right"),
            (1920, 1080),
        ),
        window("1", "Firefox", "Release notes", (1600, 1000)),
        window("2", "Firefox", "Weather", (1280, 900)),
        window("3", "Celeste", "Celeste", (1920, 1080)),
        source(
            "camera:test",
            "Desk Camera",
            "USB",
            Camera { id: "test".into() },
            (1280, 720),
        ),
    ]
}

/// The same with a lot of windows.
fn many_windows() -> Vec<CaptureSource> {
    let apps = ["Firefox", "Celeste", "Kate", "Dolphin", "Blender"];
    let windows = (0..30).map(|n| {
        let app = apps[n * 7 % apps.len()];
        let title = format!("{app} {}", n + 1);
        CaptureSource {
            info: SourceInfo::new(
                format!("window:many-{n}"),
                deck_core::media::SourceKind::Window,
                &title,
            )
            .with_detail(app),
            spec: deck_capture::SourceSpec::Window {
                id: format!("many-{n}"),
                app: app.into(),
                title,
            },
            size: Some(deck_capture::Size::new(1600, 900)),
            formats: Vec::new(),
        }
    });
    let mut all = desktop();
    all.extend(windows);
    all
}

/// A desktop that has a dialog for screens and windows, as on Wayland.
fn asking_desktop() -> Vec<CaptureSource> {
    use deck_capture::PickTarget;
    use deck_core::media::SourceKind;
    let ask = |id: &str, kind, target| CaptureSource {
        info: SourceInfo::new(id, kind, "Choose"),
        spec: deck_capture::SourceSpec::Picker {
            target,
            key: id.into(),
        },
        size: None,
        formats: Vec::new(),
    };
    let mut all = vec![
        ask("portal:display", SourceKind::Display, PickTarget::Display),
        ask("portal:window", SourceKind::Window, PickTarget::Window),
    ];
    let cameras = desktop().into_iter();
    all.extend(cameras.filter(|source| source.info.kind == SourceKind::Camera));
    all
}

/// The pictures of split mode.
fn split(shots: &mut Shots, recorder: &RecorderHandle) -> Result<()> {
    let normal = recorder.setup();
    let mut setup = normal.clone();
    setup.mode = RecorderMode::Split;
    recorder.set_setup(setup.clone());
    shots.look(Theme::Dark, Accent::Green, 1.0)?;
    shots.take("recorder-split-empty", WINDOW, |_, _| {})?;

    let screen = SourceSpec::Display {
        id: "display:test".into(),
    };
    let camera = SourceSpec::Camera {
        id: "camera:test".into(),
    };
    setup.split = SplitSetup {
        sources: vec![
            IsoSource::video("Left Screen", screen.clone()),
            IsoSource::video("Desk Camera", camera.clone()),
            IsoSource::audio(
                "Microphone Mix",
                "mixer:microphone",
                deck_core::media::SourceKind::Microphone,
            ),
        ],
        rules: SplitRules {
            windows_of: vec!["Firefox".into()],
            ..SplitRules::default()
        },
        ..setup.split
    };
    recorder.set_setup(setup);
    shots.take("recorder-split", WINDOW, |_, _| {})?;
    shots.take("recorder-split-end", WINDOW, |_, _| {})?;
    shots.take("recorder-split-large", LARGE, |_, _| {})?;
    shots.take("recorder-split-small", SMALLEST, |_, _| {})?;
    shots.take("recorder-split-focus", WINDOW, |_, _| {})?;
    shots.take("recorder-split-focus-ticked", WINDOW, |_, _| {})?;
    shots.take("recorder-split-naming", WINDOW, |_, _| {})?;
    shots.take("recorder-split-output", WINDOW, |page, cx| {
        page.open_tab(Tab::Output, cx);
    })?;
    shots.app.screens.list(many_windows(), Vec::new());
    shots.app.services.media.refresh();
    shots.take("recorder-split-many", WINDOW, |_, _| {})?;
    shots.take("recorder-split-filter", WINDOW, |_, _| {})?;
    shots.app.screens.list(asking_desktop(), Vec::new());
    shots.app.services.media.refresh();
    let ticked = recorder.setup();
    let mut nothing = ticked.clone();
    nothing.split = SplitSetup::default();
    recorder.set_setup(nothing.clone());
    shots.take("recorder-split-asks", WINDOW, |_, _| {})?;
    shots.take("recorder-split-asks-small", SMALLEST, |_, _| {})?;
    let target = deck_capture::PickTarget::Display;
    shots.take("recorder-split-asks-waiting", WINDOW, move |page, cx| {
        page.pretend_picking(target, cx);
    })?;
    let picked = |target| Media::new_picker_id(target);
    let id = picked(target);
    nothing.split.off = vec![id.clone()];
    let title = String::new();
    let window = picked(deck_capture::PickTarget::Window);
    nothing.split.sources = vec![
        IsoSource::video("Game", SourceSpec::Display { id: picked(target) }),
        IsoSource::video("Second screen", SourceSpec::Display { id }),
        IsoSource::video("Chat", SourceSpec::Window { id: window, title }),
    ];
    for source in &nothing.split.sources {
        // As if the user had answered the dialog.
        if let Some(id) = source.id() {
            shots.app.services.media.open_chosen(id)?;
        }
    }
    recorder.set_setup(nothing);
    shots.take("recorder-split-asks-chosen", WINDOW, |_, _| {})?;
    // The desktop has forgotten the choices, and the user closes the question of one.
    shots.app.screens.spoil_choices();
    shots.app.screens.answer(Answer::Cancel);
    let asks = shots.app.screens.asks();
    shots.take("recorder-split-not-shared", WINDOW, |_, _| {})?;
    wait("the question", || shots.app.screens.asks() > asks);
    shots.take("recorder-split-not-shared", WINDOW, |_, _| {})?;
    shots.app.screens.answer(Answer::Choose);
    recorder.set_setup(ticked);
    shots.app.screens.list(desktop(), Vec::new());
    shots.app.services.media.refresh();
    shots.look(Theme::Light, Accent::Green, 1.0)?;
    shots.take("recorder-split-light", WINDOW, |_, _| {})?;

    let video = |spec: &SourceSpec| TrackSource::Video {
        spec: spec.clone(),
        audio: Vec::new(),
    };
    let window = SourceSpec::Window {
        id: "window:1".into(),
        title: "Release notes".into(),
    };
    let track = |name: &str, kind, source, health, bytes| TrackState {
        id: name.to_lowercase(),
        name: name.into(),
        kind: Some(kind),
        source: Some(source),
        health,
        bytes,
        recorded: Duration::from_secs(754),
        ..TrackState::default()
    };
    let recording_ = TrackHealth::Recording;
    let mut left = track(
        "Left Screen",
        TrackKind::StreamVideo,
        video(&screen),
        recording_,
        1_310_000_000,
    );
    left.frames = Some(frames(59.98, 0, None));
    let mut desk = track(
        "Desk Camera",
        TrackKind::CameraVideo,
        video(&camera),
        recording_,
        402_000_000,
    );
    desk.frames = Some(frames(48.3, 1204, Some(Shortfall::Encoder)));
    let mut notes = track(
        "Release notes",
        TrackKind::StreamVideo,
        video(&window),
        TrackHealth::Interrupted,
        91_000_000,
    );
    notes.problem = Some("the window was closed".into());
    notes.recorded = Duration::from_secs(81);
    let sound = |id: &str| TrackSource::Audio { id: id.into() };
    let microphone = track(
        "Microphone Mix",
        TrackKind::LocalMic,
        sound("mixer:microphone"),
        recording_,
        61_000_000,
    );
    let mut spotify = track(
        "Spotify",
        TrackKind::StreamAudio,
        sound("mixer:app:Spotify"),
        TrackHealth::Waiting,
        0,
    );
    spotify.problem = Some("Spotify plays nothing".into());
    spotify.recorded = Duration::ZERO;
    let state = RecorderState {
        mode: RecorderMode::Split,
        bytes_written: 1_864_000_000,
        frames: desk.frames,
        tracks: vec![left, desk, notes, microphone, spotify],
        ..recording(None)
    };
    shots.look(Theme::Dark, Accent::Purple, 1.0)?;
    let show = state.clone();
    shots.take("recorder-split-recording", WINDOW, |page, cx| {
        page.pretend(show, cx)
    })?;
    shots.look(Theme::Dark, Accent::Green, 2.0)?;
    shots.take("recorder-split-narrow", SMALLEST, |page, cx| {
        page.pretend(state, cx)
    })?;
    shots.look(Theme::Dark, Accent::Green, 1.0)?;
    recorder.set_setup(normal);
    Ok(())
}

fn frames(measured: f64, dropped: u64, shortfall: Option<Shortfall>) -> FrameReport {
    FrameReport {
        wanted: 60.0,
        measured: Some(measured),
        dropped,
        shortfall,
        ..FrameReport::default()
    }
}

/// A recording that has gone on for a while, at the rate that was asked for unless this is why not.
fn recording(shortfall: Option<Shortfall>) -> RecorderState {
    let frames = match shortfall {
        Some(_) => frames(37.4, 512, shortfall),
        None => frames(60.0, 0, None),
    };
    RecorderState {
        phase: Phase::Recording,
        elapsed: Duration::from_secs(754),
        bytes_written: 1_120_000_000,
        frames: Some(frames),
        ..RecorderState::default()
    }
}

/// A scene with a canvas of this shape, and something that is larger than it.
fn shaped(width: u32, height: u32, folder: &Path) -> Scene {
    let (across, down) = (width as f32, height as f32);
    let game = SourceSpec::Image {
        path: folder.join("game.png"),
    };
    let camera = SourceSpec::Camera {
        id: "camera:test".into(),
    };
    let wide = down * 16.0 / 9.0;
    let mut game = SceneItem::new(game, (across - wide) / 2.0, 0.0, wide, down);
    game.name = "Game capture".into();
    let mut camera = SceneItem::new(
        camera,
        across * 0.55,
        down * 0.7,
        across * 0.6,
        across * 0.3375,
    );
    camera.name = "Camera".into();
    let mut scene = Scene::new("Clip").with_item(game).with_item(camera);
    scene.canvas = CanvasSize::new(width, height);
    scene
}

fn write_recordings(folder: &Path) -> Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let hours = |hours: u64| now - hours * 3_600_000;
    let own = folder.join("recordings");
    let put = |name: &str, kind: &str, ago: u64, tracks: &[(&str, &str)]| {
        support::recording(&own.join(name), kind, hours(ago), "", tracks, &[]);
    };
    let files = [
        ("stream_video", "Left Screen"),
        ("camera_video", "Desk Camera"),
        ("stream_video", "Release notes"),
        ("local_mic", "Microphone Mix"),
        ("stream_audio", "Spotify"),
    ];
    put("Game night", "recording", 1, &files);
    // A recording in split mode has no video of the scene.
    let file = own.join("Game night").join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
    manifest["program"] = Value::Null;
    std::fs::write(&file, manifest.to_string())?;
    std::fs::remove_file(own.join("Game night/program.mkv"))?;
    put("2026-12-24 21-14-03", "replay", 9, &[]);
    put("Interview", "recording", 30, &files[3..4]);
    put("Rust study group", "recording", 52, &files[..2]);
    Ok(())
}

struct Shots<'a> {
    cx: HeadlessAppContext,
    out: PathBuf,
    app: &'a Headless,
}

impl Shots<'_> {
    fn look(&mut self, theme: Theme, accent: Accent, ui_scale: f64) -> Result<()> {
        self.app.services.settings.set(&Appearance {
            theme,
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
        if name.starts_with("recorder-split-focus") {
            // From the filter past the two ways, the frame rate and the rule for screens.
            cx.update_window(window, |_, window, cx| {
                window.click("split-filter", cx);
                window.render_frame(cx);
                let last = if name.ends_with("ticked") {
                    "home"
                } else {
                    "right"
                };
                for key in ["tab", "tab", "tab", "tab", "tab", last] {
                    window.press(key, cx);
                    window.render_frame(cx);
                }
            })?;
            settle(cx, window)?;
        }
        if name == "recorder-split-filter" {
            cx.update_window(window, |_, window, cx| {
                window.click("split-filter", cx);
                window.input("kate", cx);
            })?;
            settle(cx, window)?;
        }
        if name == "recorder-split-naming" {
            cx.update_window(window, |_, window, cx| {
                window.click("chosen-display:test", cx);
                window.press("f2", cx);
            })?;
            settle(cx, window)?;
        }
        if name == "recorder-mode" {
            cx.update_window(window, |_, window, cx| window.click("recorder-mode", cx))?;
            settle(cx, window)?;
        }
        if name.starts_with("recorder-files") {
            cx.update_window(window, |_, window, cx| {
                window.click("choose-files", cx);
                window.render_frame(cx);
            })?;
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
        }
        if name == "recorder-narrow-recordings" {
            cx.update_window(window, |_, window, cx| {
                let mut rows = window.elements().into_iter();
                let row = rows.find(|row| {
                    let label = row.label().unwrap_or_default();
                    label.starts_with("Recording, ")
                });
                let Some(row) = row else { return };
                let at = row.bounds().center();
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
                let list = match name.contains("split") {
                    true => "split-picker",
                    false => "recorder-side",
                };
                window.scroll(list, down, cx);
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
