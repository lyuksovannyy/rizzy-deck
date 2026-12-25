//! Drives the Recorder page the way a user does: with keys, clicks and drags on a window that is
//! laid out but not shown. The recorder behind it is the real one, with stand-ins for the screens,
//! the cameras and Discord.

#[path = "support/recorder.rs"]
mod support;

use deck_capture::{CaptureError, CaptureSource, PickTarget};
use deck_core::command::Invocation;
use deck_core::media::{SourceId, SourceInfo, SourceKind};
use deck_recorder::{
    AudioTrackSpec, CallRule, FrameRate, IsoMedia, IsoSource, Person, RecorderHandle,
    RecorderSettings, Rotation, Scene, SceneCollection, SceneItem, SourceSpec, TestPattern,
};
use deck_sunbird::protocol::TapState;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, TestAppContext, Window, point, px,
};
use rizzy_deck::mod_key;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::recorder::{RecorderPage, Tab, View};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{AudioSettings, Backends, PluginState, ServiceId};
use std::time::Duration;
use support::{discord, recording, start, with_discord, with_plugin};
use tempfile::TempDir;

struct Test {
    app: Headless,
    page: Entity<RecorderPage>,
    window: AnyWindowHandle,
    folder: TempDir,
}

fn open(cx: &mut TestAppContext) -> Test {
    open_with(cx, |_| {}, |backends| backends)
}

fn open_with(
    cx: &mut TestAppContext,
    prepare: impl FnOnce(&TempDir),
    change: impl FnOnce(Backends) -> Backends,
) -> Test {
    let folder = tempfile::tempdir().unwrap();
    prepare(&folder);
    let app = start(folder.path(), change);
    app.install(cx);
    let (page, window) = app.open_page::<RecorderPage>(cx);
    Test {
        app,
        page,
        window,
        folder,
    }
}

impl Test {
    fn recorder(&self) -> RecorderHandle {
        self.app.services.recorder.handle().unwrap()
    }

    fn scene(&self) -> Scene {
        self.recorder().scenes().active_scene().unwrap().clone()
    }

    fn item(&self, name: &str) -> SceneItem {
        let scene = self.scene();
        let item = scene.items.iter().find(|item| item.name == name);
        item.unwrap_or_else(|| panic!("no {name} in {:?}", scene.items))
            .clone()
    }

    fn scene_names(&self) -> Vec<String> {
        let scenes = self.recorder().scenes().scenes;
        scenes.into_iter().map(|scene| scene.name).collect()
    }

    /// The tab of a scene.
    fn tab_of(&self, name: &str) -> String {
        let scenes = self.recorder().scenes().scenes;
        let scene = scenes.iter().find(|scene| scene.name == name).unwrap();
        format!("scene-{}", scene.id)
    }

    /// The row of a source.
    fn row_of(&self, name: &str) -> String {
        format!("item-{}", self.item(name).id)
    }

    /// The names of the sources, the lowest first.
    fn item_names(&self) -> Vec<String> {
        let items = self.scene().items;
        items.into_iter().map(|item| item.name).collect()
    }

    fn active(&self) -> String {
        self.scene().name
    }

    fn settings(&self) -> RecorderSettings {
        self.app.services.settings.get()
    }

    fn act(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App)) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        self.act(cx, |window, cx| window.click(id.to_owned(), cx));
    }

    fn click_in(&self, cx: &mut TestAppContext, scope: &str, id: &str) {
        self.act(cx, |window, cx| {
            window.within(scope.to_owned()).click(id.to_owned(), cx);
        });
    }

    fn click_label(&self, cx: &mut TestAppContext, label: &str) {
        self.act(cx, |window, cx| {
            let at = window.find_by_label(label).bounds().center();
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    }

    fn press(&self, cx: &mut TestAppContext, keys: &[&'static str]) {
        for key in keys {
            self.act(cx, |window, cx| window.press(key, cx));
        }
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        self.act(cx, |window, cx| window.input(text, cx));
    }

    fn has(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let mut found = false;
        self.act(cx, |window, _| {
            found = window.try_find(id.to_owned()).is_some();
        });
        found
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> String {
        let mut label = String::new();
        self.act(cx, |window, _| {
            let found = window.find(id.to_owned());
            label = found.label().unwrap_or_default().to_owned();
        });
        label
    }

    fn tab(&self, cx: &mut TestAppContext, tab: Tab) {
        self.page.update(cx, |page, cx| page.open_tab(tab, cx));
        cx.run_until_parked();
    }

    fn show(&self, cx: &mut TestAppContext, view: View) {
        self.page.update(cx, |page, cx| page.show(view, cx));
        cx.run_until_parked();
    }

    /// Where a point of the full HD canvas is in the window.
    fn on_canvas(&self, cx: &mut TestAppContext, x: f32, y: f32) -> Point<Pixels> {
        let mut found = Point::default();
        self.act(cx, |window, _| {
            let bounds = window.find("canvas").bounds();
            found = bounds.origin
                + point(
                    bounds.size.width * (x / 1920.0),
                    bounds.size.height * (y / 1080.0),
                );
        });
        found
    }

    fn drag(&self, cx: &mut TestAppContext, from: (f32, f32), to: (f32, f32), keys: Modifiers) {
        let from = self.on_canvas(cx, from.0, from.1);
        let to = self.on_canvas(cx, to.0, to.1);
        let half = point((from.x + to.x) / 2.0, (from.y + to.y) / 2.0);
        self.act(cx, |window, cx| {
            window.change_modifiers(keys, cx);
            window.pointer_move(from, None, cx);
            window.pointer_down(from, MouseButton::Left, cx);
            window.pointer_move(half, Some(MouseButton::Left), cx);
            window.pointer_move(to, Some(MouseButton::Left), cx);
            window.pointer_up(to, MouseButton::Left, cx);
            window.change_modifiers(Modifiers::default(), cx);
        });
    }

    /// Replaces the items of the scene by plain ones: name, place, size.
    fn put_colors(&self, cx: &mut TestAppContext, items: &[(&str, [f32; 4])]) {
        let mut scene = Scene::new("Test");
        for (name, [x, y, width, height]) in items {
            let source = SourceSpec::Color {
                color: deck_core::color::Rgb::new(200, 40, 40),
            };
            let mut item = SceneItem::new(source, *x, *y, *width, *height);
            item.name = (*name).to_owned();
            scene.items.push(item);
        }
        self.put(cx, scene);
    }

    /// Replaces the scene by one with the display of the test.
    fn put_display(&self, cx: &mut TestAppContext) {
        let source = SourceSpec::Display {
            id: "display:test".into(),
        };
        let mut item = SceneItem::new(source, 0.0, 0.0, 1920.0, 1080.0);
        item.name = "Display".into();
        self.put(cx, Scene::new("Test").with_item(item));
    }

    fn put(&self, cx: &mut TestAppContext, scene: Scene) {
        let recorder = self.recorder();
        recorder.set_scenes(SceneCollection::of(scene)).unwrap();
        let page = self.page.clone();
        settle(cx, "the new scene", |cx| {
            page.read_with(cx, |page, _| {
                page.scene().is_some_and(|scene| scene.name == "Test")
            })
        });
    }

    fn select(&self, cx: &mut TestAppContext, name: &str) {
        let id = self.item(name).id;
        self.page.update(cx, |page, cx| page.select(Some(id), cx));
        cx.run_until_parked();
    }

    fn selected(&self, cx: &TestAppContext) -> Option<String> {
        self.page.read_with(cx, |page, _| {
            page.selected_item().map(|item| item.name.clone())
        })
    }
}

fn near(a: f32, b: f32) {
    assert!((a - b).abs() < 6.0, "{a} is not about {b}");
}

#[gpui_kit::test]
fn scenes_are_added_renamed_copied_moved_and_deleted(cx: &mut TestAppContext) {
    let test = open(cx);
    assert_eq!(test.scene_names(), ["Screen"]);

    test.click(cx, "add-scene");
    assert_eq!(test.active(), "Scene");
    // The name is selected, so typing replaces it.
    test.type_text(cx, "Break");
    test.press(cx, &["enter"]);
    assert_eq!(test.scene_names(), ["Screen", "Break"]);

    test.click(cx, "scene-menu");
    test.click_label(cx, "Duplicate");
    assert_eq!(test.scene_names(), ["Screen", "Break", "Break copy"]);
    assert_eq!(test.active(), "Break copy");

    test.click(cx, &test.tab_of("Break copy"));
    test.press(cx, &["alt-left"]);
    assert_eq!(test.scene_names(), ["Screen", "Break copy", "Break"]);
    test.press(cx, &["left"]);
    assert_eq!(test.active(), "Screen");

    // Escape leaves the name as it is.
    test.press(cx, &["f2"]);
    test.type_text(cx, "Oops");
    test.press(cx, &["escape"]);
    assert_eq!(test.scene_names(), ["Screen", "Break copy", "Break"]);

    test.click(cx, &test.tab_of("Break"));
    assert_eq!(test.active(), "Break");
    test.click(cx, "scene-menu");
    test.click_label(cx, "Delete");
    assert_eq!(test.scene_names(), ["Screen", "Break copy"]);

    // They are there after a restart.
    let folder = test.folder.path().to_owned();
    drop(test.app);
    let again = start(&folder, |backends| backends);
    let scenes = again.services.recorder.handle().unwrap().scenes();
    assert_eq!(scenes.scenes.len(), 2);
}

#[gpui_kit::test]
fn the_canvas_is_edited_with_the_mouse_and_the_keyboard(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put_colors(
        cx,
        &[
            ("Back", [100.0, 100.0, 1000.0, 600.0]),
            ("Front", [600.0, 400.0, 400.0, 400.0]),
        ],
    );
    let at = test.on_canvas(cx, 800.0, 600.0);
    test.act(cx, |window, cx| {
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    });
    assert_eq!(test.selected(cx).as_deref(), Some("Front"));
    assert!(test.has(cx, "handle-bottom-right"));

    // Away from every edge it goes where the pointer goes.
    let free = Modifiers {
        control: !cfg!(target_os = "macos"),
        platform: cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    test.drag(cx, (800.0, 600.0), (900.0, 650.0), free);
    let item = test.item("Front");
    near(item.position.x, 700.0);
    near(item.position.y, 450.0);

    // Near the edge of the canvas it snaps to it.
    test.drag(cx, (900.0, 650.0), (208.0, 650.0), Modifiers::default());
    assert_eq!(test.item("Front").position.x, 0.0);

    // A corner keeps the shape.
    let item = test.item("Front");
    let corner = (item.position.x + 400.0, item.position.y + 400.0);
    test.drag(cx, corner, (corner.0 - 200.0, corner.1 - 200.0), free);
    let item = test.item("Front");
    near(item.size.width, 200.0);
    near(item.size.height, item.size.width);

    // An edge with Alt crops.
    let right = (item.position.x + 200.0, item.position.y + 100.0);
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    test.drag(cx, right, (right.0 - 50.0, right.1), alt);
    near(test.item("Front").size.width, 150.0);

    let before = test.item("Front").position;
    test.press(cx, &["right", "shift-down"]);
    let after = test.item("Front").position;
    assert_eq!((after.x, after.y), (before.x + 1.0, before.y + 10.0));

    test.press(cx, &[mod_key!("d")]);
    assert_eq!(test.scene().items.len(), 3);
    test.press(cx, &["delete"]);
    assert_eq!(test.scene().items.len(), 2);
    assert_eq!(test.selected(cx), None);

    // Nothing moves what is locked.
    test.select(cx, "Back");
    test.click_in(cx, &test.row_of("Back"), "lock");
    test.drag(cx, (400.0, 200.0), (700.0, 300.0), free);
    assert_eq!(test.item("Back").position.x, 100.0);
}

#[gpui_kit::test]
fn sources_are_added_ordered_hidden_and_removed(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put_colors(cx, &[]);
    assert_eq!(test.label(cx, "stage-message"), "This scene is empty");
    test.click(cx, "stage-action");
    assert!(test.has(cx, "add-source-list"));
    test.click(cx, "add-display:test");
    test.click(cx, "add-source");
    test.click(cx, "add-camera:test");
    test.click(cx, "add-source");
    test.click(cx, "add-text");
    let specs: Vec<_> = test
        .scene()
        .items
        .into_iter()
        .map(|item| item.source)
        .collect();
    let id = SourceId::from("display:test");
    assert_eq!(specs[0], SourceSpec::Display { id });
    let id = SourceId::from("camera:test");
    assert_eq!(specs[1], SourceSpec::Camera { id });
    assert!(matches!(specs[2], SourceSpec::Text(_)));
    // The camera's box takes the shape of its picture.
    let camera = test.scene().items[1].clone();
    settle(cx, "the shape of the camera", |cx| {
        cx.executor().advance_clock(Duration::from_millis(500));
        let item = &test.scene().items[1];
        let status = test.recorder().source_status(&item.source);
        status
            .and_then(|status| status.size)
            .is_some_and(|(width, height)| {
                let picture = width as f32 / height as f32;
                (item.size.width / item.size.height - picture).abs() < 0.02
            })
    });

    let camera = format!("item-{}", camera.id);
    test.click_in(cx, &camera, "eye");
    assert!(!test.scene().items[1].visible);
    test.click(cx, &camera);
    test.press(cx, &["alt-up"]);
    assert!(matches!(
        test.scene().items[2].source,
        SourceSpec::Camera { .. }
    ));
    test.press(cx, &["delete"]);
    assert_eq!(test.scene().items.len(), 2);
}

#[gpui_kit::test]
fn the_inspector_changes_the_selected_source(cx: &mut TestAppContext) {
    let test = open(cx);
    let pattern = SourceSpec::TestPattern {
        pattern: TestPattern::Bars,
        width: 320,
        height: 180,
        fps: FrameRate::FPS_30,
    };
    let mut item = SceneItem::new(pattern, 100.0, 100.0, 400.0, 200.0);
    item.name = "Box".into();
    test.put(cx, Scene::new("Test").with_item(item));
    test.select(cx, "Box");
    test.click(cx, "fill");
    let item = test.item("Box");
    assert_eq!((item.position.x, item.size.width), (0.0, 1920.0));
    test.click(cx, "flip-across");
    assert!(test.item("Box").flip.horizontal);
    test.click_label(cx, "90\u{b0}");
    assert_eq!(test.item("Box").rotation, Rotation::Quarter);
    test.act(cx, |window, cx| {
        let at = window.find_by_label("Left edge").bounds().center();
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
        window.press(mod_key!("a"), cx);
        window.input("240", cx);
        window.press("enter", cx);
    });
    assert_eq!(test.item("Box").position.x, 240.0);
    test.click(cx, "center");
    let item = test.item("Box");
    assert_eq!(item.position.x, (1920.0 - item.size.width) / 2.0);
}

#[gpui_kit::test]
fn the_desktop_asks_only_when_told_to(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), |backends| backends);
    let picker = rizzy_deck::services::Media::new_picker_id(deck_capture::PickTarget::Display);
    let mut item = SceneItem::new(SourceSpec::Display { id: picker }, 0.0, 0.0, 1920.0, 1080.0);
    item.name = "Screen".into();
    let recorder = app.services.recorder.handle().unwrap();
    recorder
        .set_scenes(SceneCollection::of(Scene::new("One").with_item(item)))
        .unwrap();
    app.screens.refuse(Some(CaptureError::Cancelled));
    app.install(cx);
    let (page, window) = app.open_page::<RecorderPage>(cx);
    let test = Test {
        app,
        page,
        window,
        folder,
    };
    assert_eq!(
        test.label(cx, "stage-message"),
        "\u{201c}Screen\u{201d} shows nothing yet"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(test.app.screens.opened().is_empty());

    test.app.screens.refuse(None);
    test.click(cx, "stage-action");
    settle(cx, "the picker", |_| test.app.screens.opened().len() == 1);
    let stage = test.page.read_with(cx, |page, _| page.stage().clone());
    settle(cx, "a picture", |cx| {
        stage.read_with(cx, |stage, _| stage.frames() > 0)
    });
    assert!(!test.has(cx, "stage-message"));
    // Removing the source forgets the choice, as soon as that cannot be undone any more.
    test.click(cx, &test.row_of("Screen"));
    test.press(cx, &["delete", mod_key!("z")]);
    assert_eq!(test.item_names(), ["Screen"]);
    test.press(cx, &["delete"]);
    assert!(test.item_names().is_empty());
    assert!(test.app.screens.forgotten().is_empty());
    cx.executor().advance_clock(Duration::from_secs(11));
    cx.run_until_parked();
    assert!(!test.has(cx, "undo-bar"));
    assert_eq!(test.app.screens.forgotten().len(), 1);
}

#[gpui_kit::test]
fn sharing_that_was_stopped_stays_stopped(cx: &mut TestAppContext) {
    let test = open(cx);
    // The screen that a new scene comes with.
    let stage = test.page.read_with(cx, |page, _| page.stage().clone());
    test.click(cx, "stage-action");
    settle(cx, "a picture", |cx| {
        stage.read_with(cx, |stage, _| stage.frames() > 0)
    });
    assert_eq!(test.app.screens.opened().len(), 1);
    test.app.screens.stop_sharing();
    settle(cx, "the way to choose again", |cx| {
        test.has(cx, "stage-message")
    });
    // Neither the time nor a recording nor another user of the source brings it back.
    std::thread::sleep(Duration::from_millis(1800));
    test.recorder().start(Default::default());
    settle(cx, "the recording", |_| test.recorder().is_recording());
    settle(cx, "the message in the studio", |cx| {
        test.has(cx, "stage-message")
    });
    test.recorder().stop();
    test.show(cx, View::Recordings);
    test.show(cx, View::Studio);
    std::thread::sleep(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(test.app.screens.opened().len(), 1);
    // The button does.
    test.click(cx, "stage-action");
    settle(cx, "the picker", |_| test.app.screens.opened().len() == 2);
    settle(cx, "the picture", |cx| !test.has(cx, "stage-message"));
}

#[gpui_kit::test]
fn the_preview_runs_only_while_the_page_is_shown(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put_display(cx);
    let stage = test.page.read_with(cx, |page, _| page.stage().clone());
    settle(cx, "a picture", |cx| {
        stage.read_with(cx, |stage, _| stage.frames() > 2)
    });
    test.app.open_page::<MixerPage>(cx);
    cx.run_until_parked();
    assert!(!stage.read_with(cx, |stage, _| stage.has_preview()));
    let source = SourceSpec::Display {
        id: "display:test".into(),
    };
    settle(cx, "closing the display", |_| {
        let status = test.recorder().source_status(&source);
        status.is_none_or(|status| !status.live)
    });
    test.app.open_page::<RecorderPage>(cx);
    assert!(stage.read_with(cx, |stage, _| stage.has_preview()));
    // Closing the window ends it as well.
    let window = test.window;
    drop(stage);
    let Test { app, page, .. } = test;
    drop(page);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    let recorder = app.services.recorder.handle().unwrap();
    settle(cx, "closing the display with the window", |_| {
        let status = recorder.source_status(&source);
        status.is_none_or(|status| !status.live)
    });
}

#[gpui_kit::test]
fn what_is_recorded_is_chosen_under_output(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let server = discord(folder.path());
    server.set_state(support::call());
    let app = start(folder.path(), with_discord(folder.path()));
    app.install(cx);
    let (page, window) = app.open_page::<RecorderPage>(cx);
    let test = Test {
        app,
        page,
        window,
        folder,
    };
    let discord = test.app.services.media.discord().clone();
    settle(cx, "the call", |_| discord.participants().len() == 4);
    test.tab(cx, Tab::Output);

    test.click(cx, "record-sources");
    assert!(test.settings().record_sources);
    test.act(cx, |window, cx| window.render_frame(cx));
    // Whoever is in a call is recorded without being chosen.
    let title = test.label(cx, "separate-files");
    assert_eq!(title, "Files: Everyone in a call");
    test.click(cx, "choose-files");
    let ann = "Record Ann\u{2019}s stream into its own file";
    test.click_label(cx, ann);
    assert!(
        test.recorder().setup().sources.is_empty(),
        "it has a file anyway"
    );
    for part in ["voices", "streams", "cameras"] {
        test.click(cx, &format!("iso-everyone-{part}"));
    }
    assert_eq!(test.recorder().setup().call, CallRule::NOBODY);
    let mut chosen = Vec::new();
    for name in [
        "Ann\u{2019}s stream",
        "Ben\u{2019}s camera",
        "Clara\u{2019}s voice",
    ] {
        test.click_label(cx, &format!("Record {name} into its own file"));
        chosen.push(name);
        assert_eq!(test.recorder().setup().sources.len(), chosen.len());
    }
    let sources = test.recorder().setup().sources;
    assert_eq!(sources[0].owner.as_ref().unwrap().name, "Ann");
    let IsoMedia::Video { source, audio, .. } = &sources[0].media else {
        panic!("a stream is a video");
    };
    assert!(matches!(source, SourceSpec::DiscordStream { user_id } if user_id == "1001"));
    assert_eq!(audio, &[SourceId::from("discord:1001:stream")]);
    assert!(matches!(&sources[2].media, IsoMedia::Audio { .. }));

    // They stay chosen when the call is over. The row of Ann's voice goes with it, and the
    // keyboard does not.
    test.click_label(cx, "Record Ann\u{2019}s voice into its own file");
    test.press(cx, &["space"]);
    assert_eq!(test.recorder().setup().sources.len(), 3);
    server.set_state(Default::default());
    settle(cx, "the end of the call", |cx| {
        let mut is_gone = false;
        test.act(cx, |window, _| {
            let ann = "Record Ann\u{2019}s voice into its own file";
            is_gone = window.try_find_by_label(ann).is_none();
        });
        is_gone && discord.participants().is_empty()
    });
    assert_eq!(test.recorder().setup().sources.len(), 3);
    test.press(cx, &["escape"]);
    test.click(cx, "choose-files");
    test.click_label(cx, "Record Clara\u{2019}s voice into its own file");
    assert_eq!(test.recorder().setup().sources.len(), 2);

    // With neither, there is nothing to start.
    test.press(cx, &["escape"]);
    test.click(cx, "record-sources");
    test.click(cx, "record-program");
    assert_eq!(
        test.label(cx, "recorder-status"),
        "Nothing is set to be recorded"
    );
    test.click(cx, "record");
    assert!(!test.recorder().is_recording());
}

/// As on Windows: the plugin tells who is in the call, and nobody's voice or picture can be had.
#[gpui_kit::test]
fn nobody_is_offered_where_calls_cannot_be_read(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let server = discord(folder.path());
    let readable = support::call();
    let mut state = readable.clone();
    state.tap.state = TapState::Unsupported;
    state.tap.message = "Only on Linux.".into();
    server.set_state(state);
    let app = start(folder.path(), with_discord(folder.path()));
    // What was chosen before stays, so that it can be taken away.
    let clara = Person {
        user_id: "1003".into(),
        name: "Clara".into(),
        avatar: None,
        is_self: false,
    };
    let kind = SourceKind::DiscordUserAudio;
    let source = IsoSource::audio("Clara", "discord:1003:voice", kind).owned_by(clara);
    let recorder = app.services.recorder.handle().unwrap();
    let mut setup = recorder.setup();
    setup.sources = vec![source];
    recorder.set_setup(setup);
    app.install(cx);
    let (page, window) = app.open_page::<RecorderPage>(cx);
    let test = Test {
        app,
        page,
        window,
        folder,
    };
    let discord = test.app.services.media.discord().clone();
    settle(cx, "the call", |_| {
        discord.participants().len() == 4 && discord.sources().len() == 6
    });
    let voice = |name: &str| format!("Record {name}\u{2019}s voice into its own file");
    let has_label = |cx: &mut TestAppContext, label: &str| {
        let mut found = false;
        test.act(cx, |window, _| {
            found = window.try_find_by_label(label).is_some();
        });
        found
    };

    test.tab(cx, Tab::Output);
    test.click(cx, "record-sources");
    test.act(cx, |window, cx| window.render_frame(cx));
    test.click(cx, "choose-files");
    assert!(test.label(cx, "discord-problem").contains("Only on Linux."));
    let offered = [
        voice("Robin"),
        voice("Ann"),
        voice("Ben"),
        "Record Ann\u{2019}s stream into its own file".into(),
        "Record Ben\u{2019}s camera into its own file".into(),
    ];
    for label in &offered {
        assert!(!has_label(cx, label), "{label}");
    }
    assert!(has_label(cx, &voice("Clara")));
    test.click_label(cx, &voice("Clara"));
    assert!(test.recorder().setup().sources.is_empty());
    test.press(cx, &["escape"]);

    // The lists of what can be added say the same.
    test.tab(cx, Tab::Audio);
    test.click(cx, "add-audio");
    assert!(test.has(cx, "discord-problem"));
    assert!(!test.has(cx, "add-discord:1001:voice"));
    test.press(cx, &["escape"]);
    test.tab(cx, Tab::Sources);
    test.click(cx, "add-source");
    assert!(test.has(cx, "discord-problem"));
    assert!(!test.has(cx, "add-discord-1002-camera"));
    assert!(!test.has(cx, "add-discord-1001-stream"));

    // They are back as soon as it can.
    server.set_state(readable);
    settle(cx, "the pictures", |cx| {
        test.has(cx, "add-discord-1002-camera")
    });
    assert!(test.has(cx, "add-discord-1001-stream"));
}

#[gpui_kit::test]
fn a_screen_has_a_file_without_being_in_a_scene(cx: &mut TestAppContext) {
    let picker = |id: &str, name: &str, target| CaptureSource {
        info: SourceInfo::new(id, SourceKind::Display, name),
        spec: deck_capture::SourceSpec::Picker {
            target,
            key: id.into(),
        },
        size: None,
        formats: Vec::new(),
    };
    let test = open_with(cx, |_| {}, |backends| backends);
    let settings = RecorderSettings {
        record_sources: true,
        ..test.settings()
    };
    test.app.services.settings.set(&settings).unwrap();
    test.tab(cx, Tab::Output);
    test.click(cx, "choose-files");
    settle(cx, "the list", |cx| {
        test.has(cx, "iso-Camera { id: SourceId(\"camera:test\") }")
    });
    for name in ["Test Screen", "Test Window", "Test Camera"] {
        test.click_label(cx, &format!("Record {name} into its own file"));
    }
    let names = || {
        let sources = test.recorder().setup().sources.into_iter();
        sources.map(|source| source.name).collect::<Vec<_>>()
    };
    assert_eq!(names(), ["Test Screen", "Test Window", "Test Camera"]);
    assert!(test.app.screens.opened().is_empty());

    // Where the desktop does the choosing, it asks at once and not when the recording starts.
    let portal = picker("portal:display", "Display", PickTarget::Display);
    test.app.screens.list(vec![portal], Vec::new());
    test.app.services.media.refresh();
    settle(cx, "the other list", |cx| test.has(cx, "iso-pick-screen"));
    test.app.screens.refuse(Some(CaptureError::Cancelled));
    test.click(cx, "iso-pick-screen");
    settle(cx, "the closed dialog", |cx| {
        test.label(cx, "iso-pick-screen") == "Choose a screen\u{2026}"
    });
    assert_eq!(names().len(), 3);
    test.app.screens.refuse(None);
    test.click(cx, "iso-pick-screen");
    settle(cx, "the chosen screen", |_| names().len() == 4);
    assert_eq!(names()[3], "Screen 2", "the scene has a Screen");
    let IsoMedia::Video { source, .. } = &test.recorder().setup().sources[3].media else {
        panic!("a screen is a video");
    };
    let SourceSpec::Display { id } = source else {
        panic!("{source:?}");
    };
    assert!(test.app.services.media.remembers_choice(id));
    // Its choice is forgotten with it.
    test.click_label(cx, "Record Screen 2 into its own file");
    assert_eq!(names().len(), 3);
    assert_eq!(test.app.screens.forgotten(), [id.to_string()]);
}

#[gpui_kit::test]
fn the_plugin_for_discord_is_installed_after_a_question(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let test = open_with(cx, |_| {}, with_plugin(folder.path(), true));
    let kit = test.app.services.media.plugin().unwrap();
    test.click(cx, "add-source");
    settle(cx, "the button", |cx| test.has(cx, "install-plugin"));
    test.click(cx, "install-plugin");
    test.press(cx, &["escape"]);
    assert_eq!(kit.state(), PluginState::Missing, "nobody said yes");
    test.click(cx, "install-plugin");
    test.click_label(cx, "Install plugin");
    settle(cx, "the plugin", |cx| !test.has(cx, "install-plugin"));
    assert_eq!(kit.state(), PluginState::Installed);
    assert!(
        test.has(cx, "discord-problem"),
        "Discord has yet to load it"
    );
}

#[gpui_kit::test]
fn without_the_plugin_it_says_what_building_it_needs(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let test = open_with(cx, |_| {}, with_plugin(folder.path(), false));
    test.click(cx, "add-source");
    settle(cx, "the command", |cx| test.has(cx, "copy-plugin"));
    assert!(!test.has(cx, "install-plugin"));
    test.click(cx, "plugin-help");
    settle(cx, "the page", |_| !test.app.opened.list().is_empty());
    assert!(test.app.opened.list()[0].ends_with("/sunbird-plugin/README.md"));
}

#[gpui_kit::test]
fn a_new_recording_has_the_sound_of_the_desktop(cx: &mut TestAppContext) {
    let test = open(cx);
    let tracks = || {
        let tracks = test.recorder().setup().audio.into_iter();
        tracks.map(|track| track.name).collect::<Vec<_>>()
    };
    if !cfg!(target_os = "linux") {
        // There the desktop never has the mixer in it. A new mixer of Windows brings the desktop.
        let expected: &[_] = match test.app.services.audio.has_desktop_channel() {
            true => &["Stream Mix"],
            false => &["Stream Mix", "Desktop Audio"],
        };
        assert_eq!(tracks(), expected);
        return;
    }
    // Without routing the desktop has the mixer in it, so the stream mix would be heard twice.
    assert_eq!(tracks(), ["Desktop Audio", "Microphone"]);
    // It can be taken out and added again.
    test.tab(cx, Tab::Audio);
    test.click_in(cx, "track-mixer:desktop", "remove-track");
    assert_eq!(tracks(), ["Microphone"]);
    test.click(cx, "add-audio");
    test.click(cx, "add-mixer:desktop");
    assert_eq!(tracks(), ["Microphone", "Desktop Audio"]);
}

#[gpui_kit::test]
fn scenes_that_cannot_be_read_are_not_just_gone(cx: &mut TestAppContext) {
    let write = |folder: &TempDir| {
        let paths = deck_core::paths::Paths::with_root(folder.path());
        let recorder = paths.data_dir.join("recorder");
        std::fs::create_dir_all(&recorder).unwrap();
        std::fs::write(recorder.join("scenes.json"), "{").unwrap();
    };
    let test = open_with(cx, write, |backends| backends);
    let found = test.app.services.diagnostics.of(ServiceId::Recorder);
    let problem = found
        .iter()
        .find(|problem| problem.kept_file().is_some())
        .unwrap_or_else(|| panic!("{found:?}"));
    assert!(problem.problem.contains("started with a new scene"));
    assert!(
        problem.fix.as_ref().unwrap().contains("broken-"),
        "{problem:?}"
    );
}

/// Starts the recorder once, damages this file of it if there is one, and starts it again. Returns
/// the names of the tracks and the number of sources in the scene, before and after.
fn restart_without(name: Option<&str>) -> [(Vec<String>, usize); 2] {
    let folder = tempfile::tempdir().unwrap();
    let look = |app: &Headless| {
        let recorder = app.services.recorder.handle().unwrap();
        let tracks = recorder.setup().audio.into_iter().map(|track| track.name);
        let items = recorder.scenes().active_scene().unwrap().items.len();
        (tracks.collect(), items)
    };
    let app = start(folder.path(), |backends| backends);
    let recorder = app.services.recorder.handle().unwrap();
    // No sound is a choice, too.
    if name != Some("setup.json") {
        let mut setup = recorder.setup();
        setup.audio.clear();
        recorder.set_setup(setup);
    }
    let before = look(&app);
    let data = app.services.paths.data_dir.join("recorder");
    drop((recorder, app));
    assert!(data.join("setup.json").exists() && data.join("scenes.json").exists());
    if let Some(name) = name {
        std::fs::write(data.join(name), "{ nonsense").unwrap();
    }
    let app = start(folder.path(), |backends| backends);
    [before, look(&app)]
}

#[test]
fn each_damaged_file_starts_over_like_a_new_one() {
    let [before, after] = restart_without(None);
    assert_eq!(after, before);
    assert!(before.0.is_empty(), "the user wants no sound");

    let [before, after] = restart_without(Some("setup.json"));
    assert!(!before.0.is_empty());
    assert_eq!(after, before);

    let [before, after] = restart_without(Some("scenes.json"));
    assert_eq!(before.1, usize::from(cfg!(target_os = "linux")));
    assert_eq!(after, before, "the sound stays as it was");
}

#[test]
fn a_recorder_that_is_new_while_the_mixer_is_off_has_the_desktop_later() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    app.services.settings.register::<AudioSettings>();
    let settings = &app.services.settings;
    settings
        .update::<AudioSettings>(|audio| audio.enabled = false)
        .unwrap();
    let backends = app.backends();
    app.run(backends).unwrap();
    assert!(app.services.audio.mixer().is_err());
    let tracks = app.services.recorder.handle().unwrap().setup().audio;
    let ids: Vec<_> = tracks.iter().map(|t| t.source_id.as_str()).collect();
    // The new mixer of Windows gets a channel with the desktop.
    let expected: &[_] = match cfg!(windows) {
        true => &["mixer:stream"],
        false => &["mixer:stream", "mixer:desktop"],
    };
    assert_eq!(ids, expected);
}

#[gpui_kit::test]
fn a_voice_of_a_call_is_not_twice_in_the_video(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let server = discord(folder.path());
    server.set_state(support::call());
    let test = open_with(cx, |_| {}, with_discord(folder.path()));
    let link = test.app.services.media.discord().clone();
    settle(cx, "the call", |_| link.sources().len() == 6);
    // The desktop has Discord in it.
    let mut setup = test.recorder().setup();
    setup.audio = vec![AudioTrackSpec::new("mixer:desktop", "Desktop Audio")];
    test.recorder().set_setup(setup);
    test.act(cx, |_, _| {});
    test.tab(cx, Tab::Audio);
    test.click(cx, "add-audio");
    settle(cx, "the voices", |cx| {
        test.has(cx, "add-discord:1002:voice")
    });
    test.click(cx, "add-discord:1002:voice");
    let ben = || test.recorder().setup().audio[1].clone();
    assert_eq!(ben().name, "Ben");
    assert!(!ben().in_program && ben().record_separately);
    assert!(!test.has(cx, "heard-twice-0"));
    // Whoever wants it nevertheless is told.
    test.click_in(cx, "track-discord:1002:voice", "in-program");
    assert!(ben().in_program);
    let warning = test.label(cx, "heard-twice-0");
    assert!(warning.contains("so Ben can be heard twice"), "{warning}");
    test.click_in(cx, "track-mixer:desktop", "remove-track");
    assert!(!test.has(cx, "heard-twice-0"));
}

#[gpui_kit::test]
fn sound_goes_into_the_program_or_into_its_own_track(cx: &mut TestAppContext) {
    let test = open(cx);
    test.tab(cx, Tab::Audio);
    let tracks = test.recorder().setup().audio;
    assert!(!tracks.is_empty(), "a new recording has sound");
    let first = tracks[0].clone();
    let row = format!("track-{}", first.source_id);
    test.click_in(cx, &row, "in-program");
    assert_eq!(
        test.recorder().setup().audio[0].in_program,
        !first.in_program
    );
    test.click_in(cx, &row, "separate");
    assert_eq!(
        test.recorder().setup().audio[0].record_separately,
        !first.record_separately
    );
    test.click_in(cx, &row, "remove-track");
    assert_eq!(test.recorder().setup().audio.len(), tracks.len() - 1);
    test.click(cx, "add-audio");
    test.click(cx, &format!("add-{}", first.source_id));
    assert_eq!(test.recorder().setup().audio.len(), tracks.len());
}

#[gpui_kit::test]
fn the_virtual_camera_says_what_it_needs(cx: &mut TestAppContext) {
    let test = open(cx);
    test.app.camera.refuse(Some("The driver is missing."));
    test.tab(cx, Tab::Output);
    let said = |test: &Test, cx: &mut TestAppContext| test.label(cx, "camera-status");
    settle(cx, "looking for a camera", |cx| {
        said(&test, cx) == "This computer has no virtual camera yet."
    });
    let mut problems = Vec::new();
    test.act(cx, |window, _| {
        problems = window.find_all_by_role(gpui_kit::Role::Alert);
    });
    let texts: Vec<_> = problems
        .iter()
        .filter_map(|alert| alert.label().map(str::to_owned))
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text.contains("The driver is missing.")),
        "{texts:?}"
    );
    let to_end = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
    test.act(cx, |window, cx| window.scroll("recorder-side", to_end, cx));
    test.click(cx, "virtual-camera");
    assert!(!test.app.camera.is_open());

    test.app.camera.refuse(None);
    test.tab(cx, Tab::Output);
    test.act(cx, |window, cx| window.scroll("recorder-side", to_end, cx));
    settle(cx, "finding the camera", |cx| {
        said(&test, cx).starts_with("Uses ")
    });
    test.click(cx, "virtual-camera");
    settle(cx, "turning it on", |_| test.app.camera.is_open());
    test.app.camera.watch(2);
    settle(cx, "two watchers", |cx| {
        said(&test, cx).contains("2 programs watch")
    });
    test.click(cx, "virtual-camera");
    settle(cx, "turning it off", |_| !test.app.camera.is_open());
}

#[gpui_kit::test]
fn the_camera_component_of_windows_is_registered_with_a_button(cx: &mut TestAppContext) {
    let test = open(cx);
    test.app.camera.need_registration();
    test.tab(cx, Tab::Output);
    let said = |test: &Test, cx: &mut TestAppContext| test.label(cx, "camera-status");
    settle(cx, "looking for a camera", |cx| {
        said(&test, cx) == "This computer has no virtual camera yet."
    });
    let to_end = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
    test.act(cx, |window, cx| window.scroll("recorder-side", to_end, cx));
    test.click(cx, "register-camera");
    settle(cx, "the registered camera", |cx| {
        said(&test, cx).starts_with("Uses Media Foundation")
    });
}

#[gpui_kit::test]
fn recordings_are_listed_opened_and_deleted(cx: &mut TestAppContext) {
    let test = open_with(
        cx,
        |folder| {
            let path = folder.path();
            let voices = [("user_audio", "Ann"), ("stream_video", "Ann")];
            let own = path.join("recordings/evening");
            recording(&own, "recording", 2_000, "Evening", &voices, &["Me", "Ann"]);
            let call = path.join("calls/call");
            recording(&call, "recording", 1_000, "Old call", &voices, &["Me"]);
        },
        |backends| backends,
    );
    test.show(cx, View::Recordings);
    let titles = |cx: &TestAppContext| test.page.read_with(cx, |page, _| page.recording_titles());
    settle(cx, "the list", |cx| titles(cx).is_some());
    assert_eq!(titles(cx).unwrap(), ["Evening", "Old call"]);

    test.click_label(cx, "Evening");
    test.click(cx, "open-recording");
    test.click(cx, "reveal-recording");
    test.act(cx, |window, cx| window.click(("file", 1usize), cx));
    let opened = test.app.opened.list();
    assert!(opened[0].ends_with("evening/program.mkv"), "{opened:?}");
    assert!(opened[1].ends_with("evening/program.mkv"), "{opened:?}");
    assert!(opened[2].ends_with("evening/0.mka"), "{opened:?}");

    test.click(cx, "delete-recording");
    test.press(cx, &["escape"]);
    assert!(test.folder.path().join("recordings/evening").exists());
    test.click(cx, "delete-recording");
    test.click_label(cx, "Delete recording");
    settle(cx, "deleting", |cx| {
        titles(cx).is_some_and(|titles| titles == ["Old call"])
    });
    assert!(!test.folder.path().join("recordings/evening").exists());

    // What the other program recorded is only read.
    test.click_label(cx, "Old call");
    assert!(test.has(cx, "open-recording"));
    assert!(!test.has(cx, "delete-recording"));
}

#[gpui_kit::test]
fn an_empty_list_offers_to_record(cx: &mut TestAppContext) {
    let test = open(cx);
    test.show(cx, View::Recordings);
    settle(cx, "an empty list", |cx| test.has(cx, "go-to-studio"));
}

#[gpui_kit::test]
fn without_a_recorder_the_page_says_why(cx: &mut TestAppContext) {
    let test = open_with(
        cx,
        |_| {},
        |backends| Backends {
            recorder: false,
            ..backends
        },
    );
    for id in ["record", "stage"] {
        assert!(!test.has(cx, id), "{id} is there without a recorder");
    }
    assert!(test.has(cx, "recorder-settings"));
    test.press(cx, &[mod_key!("r")]);
    // What was recorded before is still there.
    test.show(cx, View::Recordings);
    settle(cx, "the list", |cx| test.has(cx, "go-to-studio"));
}

#[gpui_kit::test]
fn screens_that_macos_hides_can_be_asked_for(cx: &mut TestAppContext) {
    let test = open(cx);
    test.click(cx, "add-source");
    settle(cx, "the screens", |cx| test.has(cx, "add-display:test"));
    assert!(!test.has(cx, "screen-permission"));

    test.app.screens.list(
        Vec::new(),
        vec![CaptureError::PermissionDenied {
            what: "the screen".into(),
            hint: "Allow Rizzy Deck in System Settings > Privacy & Security > Screen Recording, \
                   then start it again."
                .into(),
        }],
    );
    test.app.services.media.refresh();
    settle(cx, "the explanation", |cx| {
        test.has(cx, "screen-permission")
    });
    assert_eq!(
        test.app.screens.requests(),
        0,
        "asked before anyone wanted it"
    );
    test.click(cx, "allow-screens");
    settle(cx, "the settings", |_| !test.app.opened.list().is_empty());
    assert_eq!(test.app.screens.requests(), 1);
    let address = deck_macos::Permission::ScreenRecording.address();
    assert_eq!(test.app.opened.list(), [address]);
}

/// Three sources in one scene, with nothing selected.
fn three(cx: &mut TestAppContext) -> Test {
    let test = open(cx);
    let place = [100.0, 100.0, 400.0, 300.0];
    test.put_colors(cx, &[("Low", place), ("Mid", place), ("Top", place)]);
    test
}

#[gpui_kit::test]
fn the_keyboard_follows_the_selected_source(cx: &mut TestAppContext) {
    let test = three(cx);
    test.click(cx, &test.row_of("Top"));
    test.press(cx, &["down"]);
    assert_eq!(test.selected(cx).as_deref(), Some("Mid"));
    test.press(cx, &["delete"]);
    assert_eq!(test.item_names(), ["Low", "Top"]);
    // The next one is selected, and the keys still work.
    assert_eq!(test.selected(cx).as_deref(), Some("Low"));
    test.press(cx, &["h", "l"]);
    let low = test.item("Low");
    assert_eq!((low.visible, low.locked), (false, true));
    test.press(cx, &["home"]);
    assert_eq!(test.selected(cx).as_deref(), Some("Top"));
    test.press(cx, &["delete", "delete"]);
    assert!(test.item_names().is_empty());
    // The page has the keyboard when the list is empty.
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.item_names(), ["Low"]);
    assert_eq!(test.item("Low").source, low.source);
}

#[gpui_kit::test]
fn a_list_is_one_stop_for_tab(cx: &mut TestAppContext) {
    let test = three(cx);
    test.click(cx, &test.row_of("Top"));
    test.press(cx, &["shift-tab", "tab", "up"]);
    test.press(cx, &["down"]);
    // Neither the rows nor their buttons were in the way.
    assert_eq!(test.selected(cx).as_deref(), Some("Mid"));
}

#[gpui_kit::test]
fn the_keyboard_follows_the_active_scene(cx: &mut TestAppContext) {
    let test = open(cx);
    let mut scenes = SceneCollection::of(Scene::new("One"));
    scenes.scenes.push(Scene::new("Two"));
    scenes.scenes.push(Scene::new("Three"));
    test.recorder().set_scenes(scenes).unwrap();
    settle(cx, "the scenes", |cx| test.has(cx, &test.tab_of("Three")));
    test.click(cx, &test.tab_of("One"));
    test.press(cx, &["right", "f2"]);
    test.type_text(cx, "Second");
    test.press(cx, &["enter"]);
    assert_eq!(test.scene_names(), ["One", "Second", "Three"]);
    test.press(cx, &["delete"]);
    assert_eq!(test.scene_names(), ["One", "Three"]);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.scene_names(), ["One", "Second", "Three"]);
    assert_eq!(test.active(), "Second");
    test.press(cx, &["right"]);
    assert_eq!(test.active(), "Three");
}

#[gpui_kit::test]
fn equal_names_do_not_mix_up_sources_or_scenes(cx: &mut TestAppContext) {
    let test = open(cx);
    let place = [100.0, 100.0, 400.0, 300.0];
    test.put_colors(cx, &[("Box", place), ("Box", place)]);
    let items = test.scene().items;
    test.click_in(cx, &format!("item-{}", items[0].id), "eye");
    let visible: Vec<_> = test.scene().items.iter().map(|item| item.visible).collect();
    assert_eq!(visible, [false, true]);

    let (one, two) = (Scene::new("Same"), Scene::new("Same"));
    let tab = format!("scene-{}", two.id);
    let mut scenes = SceneCollection::of(one);
    scenes.scenes.push(two.clone());
    test.recorder().set_scenes(scenes).unwrap();
    settle(cx, "the scenes", |cx| test.has(cx, &tab));
    test.click(cx, &tab);
    assert_eq!(test.scene().id, two.id);
}

#[gpui_kit::test]
fn sources_are_added_with_the_keyboard(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put_colors(cx, &[]);
    test.click(cx, "add-source");
    assert!(test.has(cx, "add-source-list"));
    test.press(cx, &["escape"]);
    assert!(!test.has(cx, "add-source-list"));
    // The button has the keyboard again.
    test.press(cx, &["enter"]);
    assert!(test.has(cx, "add-source-list"));
    test.press(cx, &["enter"]);
    let source = test.scene().items[0].source.clone();
    let id = SourceId::from("display:test");
    assert_eq!(source, SourceSpec::Display { id });
    // And the new source has it now.
    test.press(cx, &["delete"]);
    assert!(test.scene().items.is_empty());
}

/// The window is not drawn between the two when the button is let go at once.
#[gpui_kit::test]
fn a_fast_click_does_not_stick_to_the_pointer(cx: &mut TestAppContext) {
    let test = three(cx);
    let at = test.on_canvas(cx, 300.0, 250.0);
    let away = test.on_canvas(cx, 900.0, 700.0);
    test.act(cx, |window, cx| {
        window.pointer_move(at, None, cx);
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            click_count: 1,
            ..MouseDownEvent::default()
        };
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            click_count: 1,
            ..MouseUpEvent::default()
        };
        window.dispatch_event(PlatformInput::MouseDown(down), cx);
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
        window.render_frame(cx);
        window.pointer_move(away, None, cx);
    });
    let top = test.item("Top").position;
    assert_eq!((top.x, top.y), (100.0, 100.0));
}

fn picker(target: deck_capture::PickTarget) -> SourceId {
    rizzy_deck::services::Media::new_picker_id(target)
}

/// A camera that fills the scene, and a window in front of it that is yet to be chosen.
fn half_chosen(cx: &mut TestAppContext) -> Test {
    let test = open(cx);
    let camera = SourceSpec::Camera {
        id: "camera:test".into(),
    };
    let window = SourceSpec::Window {
        id: picker(deck_capture::PickTarget::Window),
        title: String::new(),
    };
    let mut camera = SceneItem::new(camera, 0.0, 0.0, 1920.0, 1080.0);
    camera.name = "Camera".into();
    let mut window = SceneItem::new(window, 900.0, 100.0, 900.0, 500.0);
    window.name = "Window".into();
    test.put(cx, Scene::new("Test").with_item(camera).with_item(window));
    test
}

#[gpui_kit::test]
fn one_source_without_a_choice_does_not_cover_the_others(cx: &mut TestAppContext) {
    let test = half_chosen(cx);
    let stage = test.page.read_with(cx, |page, _| page.stage().clone());
    settle(cx, "a picture", |cx| {
        stage.read_with(cx, |stage, _| stage.frames() > 0)
    });
    assert!(!test.has(cx, "stage-message"));
    // Nothing has failed.
    assert!(!test.has(cx, "failed-source"));
    assert!(!test.has(cx, "item-warning"));
    let choose = format!("choose-{}", test.item("Window").id);
    test.click(cx, &choose);
    settle(cx, "the picker", |_| {
        let opened = test.app.screens.opened();
        opened
            .iter()
            .any(|source| matches!(source, deck_capture::SourceSpec::Picker { .. }))
    });
    settle(cx, "the window", |cx| !test.has(cx, &choose));
}

#[gpui_kit::test]
fn separate_files_follow_another_choice(cx: &mut TestAppContext) {
    let test = open(cx);
    let old = SourceSpec::Display {
        id: picker(deck_capture::PickTarget::Display),
    };
    let mut item = SceneItem::new(old.clone(), 0.0, 0.0, 1920.0, 1080.0);
    item.name = "Screen".into();
    test.put(cx, Scene::new("Test").with_item(item));
    let mut setup = test.recorder().setup();
    setup.sources = vec![IsoSource::video("Screen", old.clone())];
    test.recorder().set_setup(setup);
    test.click(cx, "stage-action");
    settle(cx, "the picker", |_| test.app.screens.opened().len() == 1);
    settle(cx, "the picture", |cx| !test.has(cx, "stage-message"));
    let recorded = |test: &Test| match &test.recorder().setup().sources[0].media {
        IsoMedia::Video { source, .. } => source.clone(),
        IsoMedia::Audio { .. } => panic!("a screen is a video"),
    };

    test.select(cx, "Screen");
    test.click(cx, "choose-again");
    let new = test.item("Screen").source;
    assert_ne!(new, old);
    assert_eq!(recorded(&test), new);
    assert_eq!(test.app.screens.forgotten().len(), 1);

    // It is still recorded into its own file, so the choice stays.
    test.click(cx, &test.row_of("Screen"));
    test.press(cx, &["delete"]);
    cx.executor().advance_clock(Duration::from_secs(11));
    cx.run_until_parked();
    assert_eq!(test.app.screens.forgotten().len(), 1);
    assert_eq!(recorded(&test), new);
}

#[gpui_kit::test]
fn the_length_of_the_replay_waits_for_the_end_of_the_typing(cx: &mut TestAppContext) {
    let test = open(cx);
    test.tab(cx, Tab::Output);
    let was = test.settings().replay_seconds;
    test.act(cx, |window, cx| {
        let at = window
            .find_by_label("Length of a replay in seconds")
            .bounds()
            .center();
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
        window.press(mod_key!("a"), cx);
        window.input("9", cx);
    });
    test.type_text(cx, "0");
    assert_eq!(test.settings().replay_seconds, was);
    test.press(cx, &["enter"]);
    assert_eq!(test.settings().replay_seconds, 90);
}

#[gpui_kit::test]
fn a_virtual_camera_that_does_not_start_says_why(cx: &mut TestAppContext) {
    let test = open(cx);
    test.app.camera.refuse_unnoticed("Another program has it.");
    test.tab(cx, Tab::Output);
    settle(cx, "finding the camera", |cx| {
        test.label(cx, "camera-status").starts_with("Uses ")
    });
    let to_end = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
    test.act(cx, |window, cx| window.scroll("recorder-side", to_end, cx));
    test.click(cx, "virtual-camera");
    settle(cx, "the reason", |cx| {
        let mut texts = Vec::new();
        test.act(cx, |window, _| {
            let alerts = window.find_all_by_role(gpui_kit::Role::Alert);
            texts = alerts
                .iter()
                .filter_map(|alert| alert.label().map(str::to_owned))
                .collect();
        });
        texts
            .iter()
            .any(|text| text.contains("Another program has it."))
    });
    assert!(!test.app.camera.is_open());
}

/// Every picture of the preview would draw all of the page otherwise.
#[gpui_kit::test]
fn a_picture_of_the_preview_draws_only_the_canvas(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put_display(cx);
    let stage = test.page.read_with(cx, |page, _| page.stage().clone());
    let frames = |cx: &TestAppContext| stage.read_with(cx, |stage, _| stage.frames());
    settle(cx, "a picture", |cx| {
        test.act(cx, |_, _| {});
        frames(cx) > 5
    });
    let before = test.page.read_with(cx, |page, cx| page.section_renders(cx));
    assert!(before > 0);
    let from = frames(cx);
    // Draws only what has changed, unlike the other steps of a test.
    let mut drawn = 0;
    settle(cx, "more pictures", |cx| {
        cx.update_window(test.window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        drawn += 1;
        frames(cx) > from + 10 && drawn > 10
    });
    let after = test.page.read_with(cx, |page, cx| page.section_renders(cx));
    assert!(after - before <= 3, "{} more", after - before);
}

/// The commands belong to the service: they need no page.
#[gpui_kit::test]
fn the_commands_work_without_the_page(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), |backends| backends);
    app.install(cx);
    let commands = app.services.commands.clone();
    let listed: Vec<String> = commands
        .list()
        .into_iter()
        .map(|command| command.id.to_string())
        .collect();
    for id in [
        "recorder.toggle",
        "recorder.start",
        "recorder.stop",
        "recorder.pause",
        "recorder.mark",
        "recorder.save_replay",
        "recorder.toggle_replay",
        "scene.switch",
    ] {
        assert!(
            listed.iter().any(|listed| listed == id),
            "{id} in {listed:?}"
        );
    }
    let recorder = app.services.recorder.handle().unwrap();
    let mut scenes = recorder.scenes();
    scenes.scenes.push(Scene::new("Break"));
    recorder.set_scenes(scenes).unwrap();
    // As the palette and a macro do it.
    let mut switch = Invocation::new("scene.switch");
    switch.args = deck_core::serde_json::json!({ "scene": "Break" });
    commands.invoke(&switch).unwrap();
    settle(cx, "the other scene", |_| {
        let scenes = recorder.scenes();
        scenes.active_scene().unwrap().name == "Break"
    });
}

/// Records for real: needs ffmpeg.
/// What the page promises before the call is what then happens.
#[gpui_kit::test]
#[ignore = "needs ffmpeg"]
fn a_recording_of_everyone_can_begin_before_the_call(cx: &mut TestAppContext) {
    let test = open(cx);
    let mut settings = test.settings();
    settings.record_program = false;
    settings.record_sources = true;
    test.app.services.settings.set(&settings).unwrap();
    settle(cx, "the plan", |cx| {
        test.label(cx, "recorder-status") == "Records everyone in a call"
    });
    test.click(cx, "record");
    settle(cx, "waiting", |cx| {
        test.label(cx, "recorder-status")
            .contains("Waiting for a call")
    });
    assert!(test.recorder().is_recording());
    test.click(cx, "record");
    settle(cx, "the end", |_| {
        let state = test.recorder().state();
        !test.recorder().is_recording() && state.finishing == 0
    });
}

#[gpui_kit::test]
#[ignore = "needs ffmpeg"]
fn a_recording_is_made_with_every_mode(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put_display(cx);
    let mut settings = test.settings();
    settings.record_sources = true;
    settings.quality = deck_recorder::Quality::Small;
    test.app.services.settings.set(&settings).unwrap();
    let source = SourceSpec::Display {
        id: "display:test".into(),
    };
    let mut setup = test.recorder().setup();
    setup.sources = vec![IsoSource::video("Display", source)];
    test.recorder().set_setup(setup);
    test.tab(cx, Tab::Output);
    test.click(cx, "replay");
    settle(cx, "the replay", |_| {
        test.recorder().state().replay.buffered.as_secs() >= 1
    });
    test.press(cx, &[mod_key!("r")]);
    settle(cx, "recording", |_| {
        test.recorder().state().elapsed.as_millis() > 1200
    });
    // More of the past from now on, without losing what is there.
    let buffered = test.recorder().state().replay.buffered;
    let mut longer = test.settings();
    longer.replay_seconds += 30;
    test.app.services.settings.set(&longer).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(test.recorder().state().replay.buffered >= buffered);
    test.press(cx, &[mod_key!("b")]);
    test.click(cx, "pause");
    settle(cx, "the pause", |cx| {
        test.label(cx, "recorder-status").starts_with("Paused at")
    });
    assert!(test.label(cx, "recorder-status").contains("1 mark"));
    test.click(cx, "pause");
    test.click(cx, "save-replay");
    test.click(cx, "record");
    test.show(cx, View::Recordings);
    let page = test.page.clone();
    settle(cx, "both files", |cx| {
        page.read_with(cx, |page, _| {
            page.recording_titles()
                .is_some_and(|titles| titles.len() == 2)
        }) && test.recorder().state().finishing == 0
    });
    // From the keyboard shortcut, with another page open.
    test.app.open_page::<MixerPage>(cx);
    test.app.keys.press("command:recorder.toggle");
    settle(cx, "recording by shortcut", |_| {
        test.recorder().is_recording()
    });
    test.app.keys.press("command:recorder.toggle");
    settle(cx, "stopping by shortcut", |_| {
        !test.recorder().is_recording() && test.recorder().state().finishing == 0
    });
}
