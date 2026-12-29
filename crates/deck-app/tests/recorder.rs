//! Drives the Recorder page the way a user does: with keys, clicks and drags on a window that is
//! laid out but not shown. The recorder behind it is the real one, with stand-ins for the screens,
//! the cameras and Discord.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/recorder.rs"]
mod support;

use deck_capture::{CaptureError, CaptureSource, PickTarget};
use deck_core::command::Invocation;
use deck_core::media::{SourceId, SourceInfo, SourceKind};
use deck_recorder::{
    AudioCodec, AudioFileFormat, AudioSupport, AudioTrackSpec, BitDepth, CallRule, CanvasSize,
    FrameRate, FrameReport, IsoMedia, IsoSource, Person, Phase, RecorderHandle, RecorderMode,
    RecorderSettings, RecorderState, Rotation, SampleRate, Scene, SceneCollection, SceneItem,
    Shortfall, SourceSpec, TestPattern, TrackHealth, TrackKind, TrackSource, TrackState,
};
use deck_routing::RoutingBackend as _;
use deck_sunbird::protocol::TapState;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, SharedString, TestAppContext, Window,
    point, px, size,
};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::media::MediaPage;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::recorder::{RecorderPage, Tab};
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{AudioSettings, Backends, CameraScene, PluginState, ServiceId};
use std::slice;
use std::sync::Arc;
use std::time::Duration;
use support::{discord, recording, start, start_with_calls, with_discord, with_plugin};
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
    open_app(cx, prepare, |folder| start(folder, change))
}

/// The same with Discord sources.
fn open_with_calls(
    cx: &mut TestAppContext,
    prepare: impl FnOnce(&TempDir),
    change: impl FnOnce(Backends) -> Backends,
) -> Test {
    open_app(cx, prepare, |folder| start_with_calls(folder, change))
}

fn open_app(
    cx: &mut TestAppContext,
    prepare: impl FnOnce(&TempDir),
    start: impl FnOnce(&std::path::Path) -> Headless,
) -> Test {
    let folder = tempfile::tempdir().unwrap();
    prepare(&folder);
    let app = start(folder.path());
    app.install(cx);
    let (page, window) = app.open_page::<RecorderPage>(cx);
    // So high that no list has to be scrolled to press something in it.
    cx.simulate_window_resize(window, size(px(1080.0), px(1800.0)));
    cx.run_until_parked();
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

    fn mode(&self, cx: &mut TestAppContext, mode: RecorderMode) {
        self.page.update(cx, |page, cx| page.set_mode(mode, cx));
        cx.run_until_parked();
    }

    /// Clicks the last element with this label: an entry of a menu lies on top of the page.
    fn click_last_label(&self, cx: &mut TestAppContext, label: &str) {
        self.act(cx, |window, cx| {
            let all = window.find_all_by_role(gpui_kit::Role::MenuItem);
            let checked = window.find_all_by_role(gpui_kit::Role::MenuItemCheckBox);
            let mut all = all.into_iter().chain(checked);
            let found = all.find(|item| item.label() == Some(label));
            let at = found
                .unwrap_or_else(|| panic!("no {label}"))
                .bounds()
                .center();
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    }

    /// Goes to what was recorded, which is another page.
    fn media(&self, cx: &mut TestAppContext) -> Entity<MediaPage> {
        let (page, _) = self.app.open_page::<MediaPage>(cx);
        cx.run_until_parked();
        page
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

/// The handles of something larger than the canvas are at the edge of the canvas, where they can be
/// reached, and bring its real edge to the pointer.
#[gpui_kit::test]
fn what_is_larger_than_the_canvas_can_be_made_smaller(cx: &mut TestAppContext) {
    let test = open(cx);
    let larger = [-768.0, -432.0, 3456.0, 1944.0];
    test.put_colors(cx, &[("Screen", larger)]);
    test.select(cx, "Screen");
    let free = Modifiers {
        control: !cfg!(target_os = "macos"),
        platform: cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    test.drag(cx, (1922.0, 1082.0), (1632.0, 918.0), free);
    let item = test.item("Screen");
    near(item.position.x, -768.0);
    near(item.position.y, -432.0);
    near(item.size.width, 2400.0);
    near(item.size.height, 1350.0);

    // One button brings all of it onto the canvas, in its shape.
    test.click(cx, "fit-canvas");
    let item = test.item("Screen");
    near(item.position.x, 0.0);
    near(item.position.y, 0.0);
    near(item.size.width, 1920.0);
    near(item.size.height, 1080.0);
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
        // The page looks again after a moment, in case the last picture was still on its way.
        cx.executor().advance_clock(Duration::from_millis(500));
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
    test.media(cx);
    test.app.open_page::<RecorderPage>(cx);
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
    let app = start_with_calls(folder.path(), with_discord(folder.path()));
    app.install(cx);
    let (page, window) = app.open_page::<RecorderPage>(cx);
    cx.simulate_window_resize(window, size(px(1080.0), px(1800.0)));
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
    test.click_label(
        cx,
        "Record Clara\u{2019}s voice into its own file, not here now",
    );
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
    let app = start_with_calls(folder.path(), with_discord(folder.path()));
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
    // Chosen earlier, so it can still be taken out.
    let clara = format!("{}, not here now", voice("Clara"));
    assert!(has_label(cx, &clara));
    test.click_label(cx, &clara);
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
    let test = open_with_calls(cx, |_| {}, with_plugin(folder.path(), true));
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
    let test = open_with_calls(cx, |_| {}, with_plugin(folder.path(), false));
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

/// The level of the desktop's sound is taken from a copy, for which the players are linked to another
/// output. Nothing else may happen to them, whichever tab or page is open.
#[gpui_kit::test]
fn looking_at_the_sound_leaves_the_players_alone(cx: &mut TestAppContext) {
    let sound = FakeSound::with_links();
    let players = ["Spotify", "Brave"].map(|name| sound.play(name));
    let system = sound.clone();
    let test = open_with(
        cx,
        |_| {},
        |backends| Backends {
            routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
            ..backends
        },
    );
    let mut setup = test.recorder().setup();
    setup.audio = vec![
        AudioTrackSpec::new("mixer:stream", "Stream Mix"),
        AudioTrackSpec::new("mixer:desktop", "Desktop Audio"),
    ];
    test.recorder().set_setup(setup);
    let routing = test.app.services.routing.clone();
    settle(cx, "the start", |_| {
        test.app.services.audio.mixer().is_ok() && routing.devices().len() == 8
    });
    let outputs = |player| -> Vec<String> {
        let graph = sound.graph();
        let devices = graph.devices_of(player).into_iter();
        devices.map(|id| graph.nodes[&id].name.clone()).collect()
    };
    assert_eq!(outputs(players[0]), ["test.speakers"]);
    let known = sound.changes().len();
    let copied = ["test.speakers", "rizzy_deck.desktop"];

    for _ in 0..3 {
        test.tab(cx, Tab::Audio);
        settle(cx, "the copies", |_| players.map(outputs) == [copied; 2]);
        test.tab(cx, Tab::Sources);
        settle(cx, "the end of the copies", |_| {
            players.map(outputs) == [["test.speakers"]; 2]
        });
    }
    // Leaving the page is the same, and the mixer needs nothing of them.
    test.tab(cx, Tab::Audio);
    settle(cx, "the copies", |_| players.map(outputs) == [copied; 2]);
    test.app.open_page::<MixerPage>(cx);
    settle(cx, "the end of the copies", |_| {
        players.map(outputs) == [["test.speakers"]; 2]
    });

    let mut changes = sound.changes().split_off(known);
    let is_copy = |change: &String| {
        let mut words = change.split(' ');
        matches!(words.next(), Some("link" | "unlink"))
            && matches!(words.next(), Some("Spotify" | "Brave"))
            && words.next() == Some("rizzy_deck.desktop")
    };
    changes.retain(|change| !is_copy(change));
    assert_eq!(changes, ["create rizzy_deck.desktop"], "one for all visits");

    let window = test.window;
    drop(test);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    assert!(sound.paused().is_empty(), "{:?}", sound.paused());
}

/// The output with the copy goes a while after the tab was left, and nobody notices.
#[gpui_kit::test]
fn the_copy_goes_after_the_sound_was_looked_at(cx: &mut TestAppContext) {
    let sound = FakeSound::with_links();
    let players = ["Spotify", "Brave"].map(|name| sound.play(name));
    let system = sound.clone();
    let test = open_with(
        cx,
        |_| {},
        |backends| Backends {
            routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
            copy_linger: Duration::from_millis(100),
            ..backends
        },
    );
    let mut setup = test.recorder().setup();
    setup.audio = vec![AudioTrackSpec::new("mixer:desktop", "Desktop Audio")];
    test.recorder().set_setup(setup);
    let routing = test.app.services.routing.clone();
    settle(cx, "the start", |_| {
        test.app.services.audio.mixer().is_ok() && routing.devices().len() == 8
    });
    let outputs = |player| -> Vec<String> {
        let graph = sound.graph();
        let devices = graph.devices_of(player).into_iter();
        devices.map(|id| graph.nodes[&id].name.clone()).collect()
    };
    let known = sound.changes().len();
    for visit in 1..=2 {
        test.tab(cx, Tab::Audio);
        settle(cx, "the copies", |_| {
            players.map(outputs) == [["test.speakers", "rizzy_deck.desktop"]; 2]
        });
        test.tab(cx, Tab::Sources);
        settle(cx, "the removal", |_| {
            let changes = sound.changes();
            let removals = changes.iter().filter(|c| *c == "remove rizzy_deck.desktop");
            removals.count() == visit
        });
        assert!(sound.paused().is_empty(), "{:?}", sound.paused());
        assert_eq!(players.map(outputs), [["test.speakers"]; 2]);
    }
    let mut changes = sound.changes().split_off(known);
    changes.retain(|change| !change.contains("link "));
    let visit = ["create rizzy_deck.desktop", "remove rizzy_deck.desktop"];
    assert_eq!(changes, [visit, visit].concat(), "nothing else happens");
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
    let test = open_with_calls(cx, |_| {}, with_discord(folder.path()));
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
    let test = open_with_calls(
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
    let page = test.media(cx);
    let titles = |cx: &TestAppContext| page.read_with(cx, |page, _| page.recording_titles());
    settle(cx, "the list", |cx| titles(cx).is_some());
    assert_eq!(titles(cx).unwrap(), ["Evening", "Old call"]);

    test.click_label(cx, "Evening");
    test.click(cx, "open-recording");
    test.click(cx, "recording-menu");
    test.click_last_label(cx, "Show in folder");
    // The videos come first: the composed one and Ann's. The sound of the composed one has no file of its own.
    settle(cx, "the videos and sounds", |cx| test.has(cx, "tracks"));
    test.act(cx, |window, cx| window.click(("file", 3usize), cx));
    let opened = test.app.opened.list();
    assert!(opened[0].ends_with("evening/program.mkv"), "{opened:?}");
    assert!(opened[1].ends_with("evening/program.mkv"), "{opened:?}");
    assert!(opened[2].ends_with("evening/0.mka"), "{opened:?}");

    let delete = |cx: &mut TestAppContext| {
        test.click(cx, "recording-menu");
        test.click_last_label(cx, "Delete recording\u{2026}");
    };
    delete(cx);
    test.press(cx, &["escape"]);
    assert!(test.folder.path().join("recordings/evening").exists());
    delete(cx);
    test.click_label(cx, "Delete recording");
    settle(cx, "deleting", |cx| {
        titles(cx).is_some_and(|titles| titles == ["Old call"])
    });
    assert!(!test.folder.path().join("recordings/evening").exists());

    // What the other program recorded is only read.
    test.click_label(cx, "Old call");
    assert!(test.has(cx, "open-recording"));
    delete(cx);
    test.act(cx, |window, _| {
        let mut all = window.elements().into_iter();
        let question = all.find(|element| element.label() == Some("Delete recording"));
        assert!(question.is_none(), "nothing is asked");
    });
}

#[gpui_kit::test]
fn an_empty_list_offers_to_record(cx: &mut TestAppContext) {
    let test = open(cx);
    test.media(cx);
    settle(cx, "an empty list", |cx| test.has(cx, "open-recorder"));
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
    test.media(cx);
    settle(cx, "the list", |cx| test.has(cx, "open-recorder"));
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
fn the_format_of_sound_is_chosen_under_output(cx: &mut TestAppContext) {
    let test = open(cx);
    test.tab(cx, Tab::Output);
    let everything = AudioSupport::default();
    test.page
        .update(cx, |page, cx| page.pretend_sounds(everything, cx));
    let choose = |cx: &mut TestAppContext, id: &str, option: &str| {
        test.click(cx, id);
        test.click_last_label(cx, option);
    };
    // AAC has a bitrate and FLAC a bit depth.
    assert_eq!(test.label(cx, "audio-codec"), "Sound in videos: AAC");
    assert_eq!(test.label(cx, "audio-files"), "Sound files: FLAC");
    assert_eq!(
        test.label(cx, "audio-bitrate"),
        "Bitrate of sound: 192 kbit/s"
    );
    assert!(test.has(cx, "audio-file-bits") && !test.has(cx, "audio-bits"));

    choose(cx, "audio-codec", "FLAC");
    assert_eq!(test.settings().audio_codec, AudioCodec::Flac);
    assert!(!test.has(cx, "audio-bitrate"), "nothing has a bitrate");
    assert_eq!(test.label(cx, "audio-bits"), "Bit depth in videos: 24 bit");
    choose(cx, "audio-bits", "16 bit");
    choose(cx, "audio-file-bits", "24 bit");
    choose(cx, "audio-rate", "44.1 kHz");
    let settings = test.settings();
    assert_eq!(settings.audio_bits, BitDepth::Bits16);
    assert_eq!(settings.audio_file_bits, BitDepth::Bits24);
    assert_eq!(settings.audio_rate, SampleRate::Hz44100);

    choose(cx, "audio-files", "MP3");
    assert_eq!(test.settings().audio_files, AudioFileFormat::Mp3);
    assert!(!test.has(cx, "audio-file-bits"));
    choose(cx, "audio-bitrate", "128 kbit/s");
    assert_eq!(test.settings().audio_bitrate, 128);
    choose(cx, "audio-files", "Opus");
    assert_eq!(test.settings().audio_files, AudioFileFormat::Opus);
    assert!(test.has(cx, "audio-rate"), "FLAC in videos still has it");
    choose(cx, "audio-codec", "Opus");
    assert!(!test.has(cx, "audio-rate"), "Opus has only one");
    assert!(test.has(cx, "audio-bitrate") && !test.has(cx, "audio-bits"));
    // What does not apply now is not forgotten.
    assert_eq!(test.settings().audio_rate, SampleRate::Hz44100);
}

#[gpui_kit::test]
fn sound_that_ffmpeg_cannot_make_is_not_offered(cx: &mut TestAppContext) {
    let test = open(cx);
    let mut settings = test.settings();
    settings.audio_codec = AudioCodec::Opus;
    test.app.services.settings.set(&settings).unwrap();
    test.tab(cx, Tab::Output);
    let few = AudioSupport::with_encoders(|name| !name.starts_with("lib"));
    test.page
        .update(cx, |page, cx| page.pretend_sounds(few, cx));
    // What is set stays set, and the page says what is recorded.
    assert_eq!(
        test.label(cx, "audio-codec-replaced"),
        "This ffmpeg cannot make Opus, because it was built without libopus. AAC is used instead."
    );
    assert!(!test.has(cx, "audio-files-replaced"));
    test.click(cx, "audio-files");
    test.click_last_label(cx, "MP3 (ffmpeg has no libmp3lame)");
    assert_eq!(test.settings().audio_files, AudioFileFormat::Flac);
    test.press(cx, &["escape"]);
    test.click(cx, "audio-files");
    test.click_last_label(cx, "M4A (AAC)");
    assert_eq!(test.settings().audio_files, AudioFileFormat::M4a);
    test.click(cx, "audio-codec");
    test.click_last_label(cx, "AAC");
    assert!(!test.has(cx, "audio-codec-replaced"));
}

#[gpui_kit::test]
fn while_recording_the_page_says_when_a_change_counts(cx: &mut TestAppContext) {
    let test = open(cx);
    test.tab(cx, Tab::Output);
    assert!(!test.has(cx, "counts-later"));
    let mut state = RecorderState {
        phase: Phase::Recording,
        ..RecorderState::default()
    };
    let shown = state.clone();
    test.page.update(cx, |page, cx| page.pretend(shown, cx));
    let text = "A change here counts from the next recording on.";
    assert_eq!(test.label(cx, "counts-later"), text);
    state.replay.active = true;
    test.page.update(cx, |page, cx| page.pretend(state, cx));
    let both = format!("{text} Instant replay begins anew with it at once.");
    assert_eq!(test.label(cx, "counts-later"), both);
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

/// What the page promises before the call is what then happens.
#[gpui_kit::test]
#[ignore = "needs ffmpeg"]
fn a_recording_of_everyone_can_begin_before_the_call(cx: &mut TestAppContext) {
    let test = open_with_calls(cx, |_| {}, |backends| backends);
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
    let page = test.media(cx);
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

/// Every combination of these windows and canvases, in the page as the user has it.
#[gpui_kit::test]
fn the_canvas_stays_in_its_area(cx: &mut TestAppContext) {
    let test = open(cx);
    let canvases = [(1920, 1080), (3440, 1440), (1440, 1080), (1080, 1920)];
    let windows = [
        (1080.0, 720.0),
        (820.0, 520.0),
        (700.0, 900.0),
        (1000.0, 1300.0),
        (1920.0, 1080.0),
        (3440.0, 1392.0),
        // What a small window has at twice the size.
        (410.0, 260.0),
    ];
    for (width, height) in canvases {
        let mut scene = Scene::new("Test");
        scene.canvas = CanvasSize::new(width, height);
        let source = SourceSpec::Color {
            color: deck_core::color::Rgb::new(200, 40, 40),
        };
        // Larger than the canvas on every side.
        let (across, down) = (width as f32, height as f32);
        let mut item = SceneItem::new(source, -across, -down, across * 3.0, down * 3.0);
        item.name = "Huge".into();
        scene.items.push(item);
        test.put(cx, scene);
        test.select(cx, "Huge");
        for (across, down) in windows {
            cx.simulate_window_resize(test.window, size(px(across), px(down)));
            cx.run_until_parked();
            // The second frame knows the room that the first one measured.
            test.act(cx, |_, _| {});
            test.act(cx, |window, _| {
                let case = format!("{width} x {height} in {across} x {down}");
                let canvas = window.find("canvas").bounds();
                let stage = window.find("stage-area").bounds();
                let inside = |inner: Bounds<Pixels>, outer: Bounds<Pixels>| {
                    inner.left() >= outer.left()
                        && inner.right() <= outer.right() + px(0.5)
                        && inner.top() >= outer.top()
                        && inner.bottom() <= outer.bottom() + px(0.5)
                };
                assert!(inside(canvas, stage), "{case}: {canvas:?} in {stage:?}");
                assert!(canvas.size.width > px(40.0), "{case}: {canvas:?}");
                let shape = canvas.size.width / canvas.size.height;
                let wanted = width as f32 / height as f32;
                assert!((shape / wanted - 1.0).abs() < 0.02, "{case}: {canvas:?}");
                if let Some(main) = window.try_find("main-area") {
                    assert!(inside(stage, main.bounds()), "{case}: {stage:?}");
                    // And something is left for the properties.
                    let below = main.bounds().bottom() - stage.bottom();
                    assert!(below > px(100.0) || down < 600.0, "{case}: {below:?}");
                }
                let whole = Bounds::new(Point::default(), window.viewport_size());
                assert!(inside(stage, whole) || down < 600.0, "{case}: {stage:?}");
            });
        }
    }
}

/// What the first screen asks for is whole in every window, also below a note.
#[gpui_kit::test]
fn the_message_on_the_canvas_is_never_cut(cx: &mut TestAppContext) {
    let test = open(cx);
    let source = SourceSpec::Display {
        id: picker(deck_capture::PickTarget::Display),
    };
    let item = SceneItem::new(source, 0.0, 0.0, 1920.0, 1080.0);
    test.put(cx, Scene::new("Test").with_item(item));
    for has_note in [false, true] {
        if has_note {
            let mut slow = split_state();
            slow.mode = RecorderMode::Standard;
            test.page.update(cx, |page, cx| page.pretend(slow, cx));
        }
        for (across, down) in [
            (1080.0, 720.0),
            (900.0, 600.0),
            (820.0, 520.0),
            (410.0, 260.0),
        ] {
            cx.simulate_window_resize(test.window, size(px(across), px(down)));
            cx.run_until_parked();
            // The second frame knows the room that the first one measured.
            test.act(cx, |_, _| {});
            test.act(cx, |window, _| {
                let case = format!("{across} x {down}, a note: {has_note}");
                let canvas = window.find("canvas").bounds();
                for part in ["stage-message", "stage-action"] {
                    let part = window.find(part).bounds();
                    let whole = part.top() >= canvas.top()
                        && part.bottom() <= canvas.bottom()
                        && part.left() >= canvas.left()
                        && part.right() <= canvas.right();
                    assert!(whole, "{case}: {part:?} in {canvas:?}");
                }
            });
        }
    }
}

/// The way back after a removal covers nothing that can be pressed, and moves nothing where there is room.
#[gpui_kit::test]
fn the_way_back_covers_no_control(cx: &mut TestAppContext) {
    use gpui_kit::Role;
    let test = open(cx);
    let text = |name: &str| {
        let source = SourceSpec::Text(deck_recorder::TextSource::default());
        let mut item = SceneItem::new(source, 0.0, 0.0, 300.0, 90.0);
        item.name = name.into();
        item
    };
    let long = "A name that somebody took a long time to write, ".repeat(5);
    for name in ["Notes", long.as_str()] {
        for (across, down, is_roomy) in [
            (1080.0, 720.0, true),
            (820.0, 520.0, true),
            (620.0, 700.0, true),
            (410.0, 400.0, false),
        ] {
            let case = format!("{name:.9} in {across} x {down}");
            let resize = |cx: &mut TestAppContext, across, down| {
                cx.simulate_window_resize(test.window, size(px(across), px(down)));
                // The second frame knows the room that the first one measured.
                test.act(cx, |_, _| {});
            };
            resize(cx, across, down);
            // Its properties have more rows than there is room for.
            let scene = Scene::new("Test").with_item(text("Clock"));
            test.put(cx, scene.with_item(text(name)));
            test.select(cx, "Clock");
            let place = |cx: &mut TestAppContext| {
                let mut found = Bounds::default();
                test.act(cx, |window, _| found = window.find("stage-area").bounds());
                found
            };
            let before = place(cx);
            // Where the list has no need to be scrolled.
            resize(cx, 1080.0, 1800.0);
            test.click(cx, &test.row_of(name));
            test.press(cx, &["delete"]);
            assert_eq!(test.item_names(), ["Clock"], "{case}");
            resize(cx, across, down);
            test.act(cx, |window, _| {
                let bar = window.find("undo-bar").bounds();
                let whole = Bounds::new(Point::default(), window.viewport_size());
                for part in ["undo-bar", "undo-removal", "close-undo"] {
                    let part = window.find(part).bounds();
                    let is_whole = part.left() >= bar.left()
                        && part.right() <= bar.right()
                        && part.right() <= whole.right()
                        && part.bottom() <= whole.bottom();
                    assert!(is_whole, "{case}: {part:?} in {bar:?}");
                }
                let mut controls = 0;
                for role in [
                    Role::Button,
                    Role::TextInput,
                    Role::SpinButton,
                    Role::RadioButton,
                    Role::ListBoxOption,
                    Role::Tab,
                ] {
                    for control in window.find_all_by_role(role) {
                        let mut at = control.bounds();
                        // What was scrolled out of it cannot be pressed either.
                        if control.path().contains(&"studio".into()) {
                            at = at.intersect(&window.find("studio").bounds());
                        }
                        let is_own = at.top() >= bar.top()
                            && at.bottom() <= bar.bottom()
                            && at.left() >= bar.left()
                            && at.right() <= bar.right();
                        let label = control.label();
                        assert!(is_own || !at.intersects(&bar), "{case}: {label:?} {at:?}");
                        controls += 1;
                    }
                }
                assert!(controls > 8, "{case}: {controls}");
            });
            if is_roomy {
                assert_eq!(place(cx), before, "{case}");
            }
            test.click(cx, "undo-removal");
            assert_eq!(test.item_names().len(), 2, "{case}");
        }
    }
}

/// However much there is to say about the recording beside it.
#[gpui_kit::test]
fn the_way_back_moves_nothing(cx: &mut TestAppContext) {
    let test = open(cx);
    let recording = RecorderState {
        phase: Phase::Recording,
        elapsed: Duration::from_secs(4242),
        frames: Some(FrameReport {
            wanted: 60.0,
            measured: Some(59.9),
            dropped: 1234,
            ..FrameReport::default()
        }),
        bytes_written: 12_400_000_000,
        encoder: Some("H.264 (NVENC)".into()),
        marks: 12,
        ..RecorderState::default()
    };
    for (across, state) in [
        (820.0, recording),
        (820.0, RecorderState::default()),
        (620.0, RecorderState::default()),
        (560.0, RecorderState::default()),
    ] {
        let case = format!("{:?} in {across}", state.phase);
        cx.simulate_window_resize(test.window, size(px(1080.0), px(1800.0)));
        let mut item = SceneItem::new(
            SourceSpec::Text(deck_recorder::TextSource::default()),
            0.0,
            0.0,
            300.0,
            90.0,
        );
        item.name = "Notes".into();
        test.put(cx, Scene::new("Test").with_item(item));
        test.click(cx, &test.row_of("Notes"));
        test.press(cx, &["delete"]);
        let mut whole = px(0.0);
        test.act(cx, |window, _| {
            whole = window.find("undo-bar").bounds().size.width
        });
        test.page.update(cx, |page, cx| page.pretend(state, cx));
        cx.simulate_window_resize(test.window, size(px(across), px(520.0)));
        test.act(cx, |_, _| {});
        let mut with = Bounds::default();
        test.act(cx, |window, _| {
            with = window.find("stage-area").bounds();
            let bar = window.find("undo-bar").bounds();
            let status = window.find("recorder-status").bounds();
            assert!(status.right() <= bar.left(), "{case}: {status:?} {bar:?}");
            assert_eq!(bar.size.width, whole, "{case}: the name is cut");
            assert!(status.size.width > px(100.0), "{case}: {status:?}");
        });
        test.click(cx, "close-undo");
        test.act(cx, |_, _| {});
        test.act(cx, |window, _| {
            assert!(window.try_find("undo-bar").is_none(), "{case}");
            assert_eq!(window.find("stage-area").bounds(), with, "{case}");
        });
        let state = RecorderState::default();
        test.page.update(cx, |page, cx| page.pretend(state, cx));
    }
}

/// It is beside the scenes, or with the properties where there is no room for it.
#[gpui_kit::test]
fn the_transition_is_shown_once(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put(cx, Scene::new("Test"));
    for (across, down) in [(1080.0, 720.0), (900.0, 600.0), (820.0, 520.0)] {
        cx.simulate_window_resize(test.window, size(px(across), px(down)));
        cx.run_until_parked();
        test.act(cx, |window, _| {
            let all = window.elements().into_iter();
            let count = all.filter(|element| {
                element
                    .label()
                    .is_some_and(|label| label.starts_with("Change between scenes"))
            });
            assert_eq!(count.count(), 1, "{across} x {down}");
        });
    }
}

#[gpui_kit::test]
fn every_list_is_in_the_same_column(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put_display(cx);
    let column = |test: &Test, cx: &mut TestAppContext| {
        let mut found = Bounds::default();
        // The second frame knows how high the rows above the page are.
        test.act(cx, |_, _| {});
        test.act(cx, |window, _| found = window.find("left-column").bounds());
        found
    };
    let first = column(&test, cx);
    for tab in [Tab::Audio, Tab::Output, Tab::Sources] {
        test.tab(cx, tab);
        assert_eq!(column(&test, cx), first, "{tab:?}");
    }
    test.click(cx, "add-source");
    assert_eq!(column(&test, cx), first, "adding");
    test.mode(cx, RecorderMode::Split);
    assert_eq!(column(&test, cx), first, "split");
    test.media(cx);
    settle(cx, "the list", |cx| test.has(cx, "open-recorder"));
    // The header of that page has one row, as there is nothing to say about the next recording.
    let other = column(&test, cx);
    assert_eq!(other.left(), first.left());
    assert_eq!(other.size.width, first.size.width);
    // A note about the running recording is beside it, too, and one line high.
    test.app.open_page::<RecorderPage>(cx);
    test.mode(cx, RecorderMode::Standard);
    let mut slow = split_state();
    slow.mode = RecorderMode::Standard;
    test.page.update(cx, |page, cx| page.pretend(slow, cx));
    assert!(test.has(cx, "rate-missed"));
    assert_eq!(column(&test, cx), first, "a note");
    test.act(cx, |window, _| {
        let note = window.find("rate-missed").bounds();
        assert!(note.left() > first.right(), "{note:?}");
        assert!(note.size.height <= px(34.0), "{note:?}");
    });
    let state = RecorderState::default();
    test.page.update(cx, |page, cx| page.pretend(state, cx));
    // In a narrow window it is below the canvas.
    cx.simulate_window_resize(test.window, size(px(620.0), px(900.0)));
    assert!(!test.has(cx, "left-column"));
    assert!(test.has(cx, "items"));
}

#[gpui_kit::test]
fn the_mode_is_chosen_at_the_top_and_kept(cx: &mut TestAppContext) {
    let test = open(cx);
    test.put_display(cx);
    assert!(test.has(cx, "stage"));
    assert_eq!(test.label(cx, "recorder-mode"), "Mode: Standard");
    test.click(cx, "recorder-mode");
    test.click_last_label(cx, "Split");
    assert_eq!(test.recorder().setup().mode, RecorderMode::Split);
    assert!(!test.has(cx, "stage"));
    assert!(test.has(cx, "split-picker"));
    assert_eq!(test.label(cx, "recorder-status"), "Nothing is ticked yet");
    // The preview of the scene ends with it.
    let stage = test.page.read_with(cx, |page, _| page.stage().clone());
    assert!(!stage.read_with(cx, |stage, _| stage.has_preview()));
    // Nothing to record, nothing to start.
    test.click(cx, "record");
    assert!(!test.recorder().is_recording());
    // Its settings have nothing about scenes, and the camera is still there.
    test.tab(cx, Tab::Output);
    assert!(!test.has(cx, "record-program"));
    assert!(test.has(cx, "camera-scene"));

    let folder = test.folder.path().to_owned();
    drop(test.app);
    let again = start(&folder, |backends| backends);
    let setup = again.services.recorder.handle().unwrap().setup();
    assert_eq!(setup.mode, RecorderMode::Split);
}

#[gpui_kit::test]
fn sources_are_ticked_for_split_mode(cx: &mut TestAppContext) {
    let test = open(cx);
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the screens", |cx| test.has(cx, "split-display:test"));
    // One picture of what is not ticked, but never of a camera, whose light would go on.
    settle(cx, "the pictures", |_| test.app.screens.opened().len() == 2);
    let camera = deck_capture::SourceSpec::Camera { id: "test".into() };
    assert!(!test.app.screens.opened().contains(&camera));

    for id in [
        "split-display:test",
        "split-camera:test",
        "split-mixer:stream",
    ] {
        test.click(cx, id);
    }
    let names = || {
        let sources = test.recorder().setup().split.sources.into_iter();
        sources.map(|source| source.name).collect::<Vec<_>>()
    };
    assert_eq!(names(), ["Test Screen", "Test Camera", "Stream Mix"]);
    // What the other mode records is as it was.
    assert!(test.recorder().setup().sources.is_empty());
    assert_eq!(
        test.label(cx, "recorder-status"),
        "Records 2 videos and 1 sound"
    );
    settle(cx, "the camera", |_| {
        test.app.screens.opened().contains(&camera)
    });
    let folder = test.label(cx, "split-folder");
    let own = test.folder.path().join("recordings").display().to_string();
    assert!(
        folder.starts_with(&own) && folder.len() > own.len(),
        "{folder}"
    );
    // The column has them, and takes them away.
    test.click_in(cx, "chosen-camera:test", "remove");
    assert_eq!(names(), ["Test Screen", "Stream Mix"]);
    test.click(cx, "split-mixer:stream");
    assert_eq!(names(), ["Test Screen"]);

    // A rule has its own way, and cannot be unticked one by one.
    let rule = |cx: &mut TestAppContext| {
        test.click(cx, "rule-windows");
        test.click_last_label(cx, "Test, 1 window");
    };
    rule(cx);
    assert_eq!(test.recorder().setup().split.rules.windows_of, ["Test"]);
    test.click(cx, "split-window:test");
    assert_eq!(names(), ["Test Screen"]);
    assert_eq!(
        test.label(cx, "recorder-status"),
        "Records 2 videos, and new ones by rule",
        "what the rule has found is ticked, too"
    );
    test.click_in(cx, "ruled-Test", "remove");
    assert!(!test.recorder().setup().split.rules.is_any());
    test.click(cx, "split-window:test");
    assert_eq!(names(), ["Test Screen", "Test Window"]);
}

#[gpui_kit::test]
fn a_screen_of_wayland_is_ticked_in_its_dialog(cx: &mut TestAppContext) {
    let test = open(cx);
    test.app.screens.list(vec![asked()], Vec::new());
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the way to a screen", |cx| {
        test.has(cx, "split-pick-screen")
    });
    assert!(!test.has(cx, "rule-screens"), "nobody can list them");
    let asks = |spec: &_| matches!(spec, deck_capture::SourceSpec::Picker { .. });
    assert!(!test.app.screens.opened().iter().any(asks), "nobody asked");
    let chosen = || test.recorder().setup().split.sources;
    test.click(cx, "split-pick-screen");
    settle(cx, "the first screen", |_| chosen().len() == 1);
    test.click(cx, "split-pick-screen");
    settle(cx, "the second screen", |_| chosen().len() == 2);
    let names: Vec<_> = chosen().into_iter().map(|source| source.name).collect();
    assert_eq!(names, ["Screen", "Screen 2"]);
    let IsoMedia::Video { source, .. } = chosen()[0].media.clone() else {
        panic!("a screen is a video");
    };
    let SourceSpec::Display { id } = source else {
        panic!("{source:?}");
    };
    let card = format!("split-{id}");
    let status = |cx: &mut TestAppContext| test.label(cx, "recorder-status");
    assert_eq!(status(cx), "Records 2 videos");
    // Unticked, it stays with what was picked: getting it back takes no dialog.
    test.click(cx, &card);
    assert_eq!(status(cx), "Records 1 video");
    assert!(test.has(cx, &card));
    assert!(!test.has(cx, &format!("chosen-{id}")));
    assert_eq!(test.app.screens.forgotten(), [""; 0]);
    test.click(cx, &card);
    assert_eq!(status(cx), "Records 2 videos");
    // Only its own button removes it, and that can be taken back.
    test.click(cx, &card);
    test.click_in(cx, &card, "remove");
    assert!(!test.has(cx, &card));
    assert_eq!(chosen().len(), 1);
    assert_eq!(test.app.screens.forgotten(), [""; 0]);
    test.click(cx, "undo-removal");
    assert!(test.has(cx, &card));
    assert_eq!(status(cx), "Records 1 video", "it is still unticked");
    test.click_in(cx, &card, "remove");
    test.click(cx, "close-undo");
    assert_eq!(test.app.screens.forgotten(), [id.to_string()]);
}

/// The desktop does not say what was picked, so the user can.
#[gpui_kit::test]
fn what_is_ticked_can_be_renamed(cx: &mut TestAppContext) {
    let test = open(cx);
    test.app.screens.list(vec![asked()], Vec::new());
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the way to a screen", |cx| {
        test.has(cx, "split-pick-screen")
    });
    let names = || {
        let sources = test.recorder().setup().split.sources.into_iter();
        sources.map(|source| source.name).collect::<Vec<_>>()
    };
    for (name, count) in [("Game", 1), ("Chat", 2)] {
        test.click(cx, "split-pick-screen");
        settle(cx, "the screen", |_| names().len() == count);
        // The name is selected already.
        settle(cx, "the name", |cx| test.has(cx, "split-name"));
        test.act(cx, |_, _| {});
        test.type_text(cx, name);
        test.press(cx, &["enter"]);
    }
    assert_eq!(names(), ["Game", "Chat"]);
    // The list has the keyboard then, and no two names are the same: they are those of the files.
    test.press(cx, &["down", "f2"]);
    test.type_text(cx, "game");
    test.press(cx, &["enter"]);
    assert_eq!(names(), ["Game", "game 2"]);
    test.press(cx, &["f2"]);
    test.type_text(cx, "nothing");
    test.press(cx, &["escape"]);
    assert_eq!(names(), ["Game", "game 2"]);
}

/// A desktop that asks which screen it is.
fn asked() -> CaptureSource {
    CaptureSource {
        info: SourceInfo::new("portal:display", SourceKind::Display, "Display"),
        spec: deck_capture::SourceSpec::Picker {
            target: PickTarget::Display,
            key: "portal:display".into(),
        },
        size: None,
        formats: Vec::new(),
    }
}

/// Thirty windows are no thirty stops for Tab.
#[gpui_kit::test]
fn a_group_of_sources_is_one_stop_for_tab(cx: &mut TestAppContext) {
    let test = open(cx);
    let window = |n: usize| {
        let (id, title) = (n.to_string(), format!("Window {n}"));
        let app = if n < 20 { "Firefox" } else { "Celeste" };
        CaptureSource {
            info: SourceInfo::new(format!("window:{n}"), SourceKind::Window, &title)
                .with_detail(app),
            spec: deck_capture::SourceSpec::Window {
                id,
                app: app.into(),
                title,
            },
            size: None,
            formats: Vec::new(),
        }
    };
    test.app
        .screens
        .list((0..30).map(window).collect(), Vec::new());
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the windows", |cx| test.has(cx, "split-window:29"));
    let names = || {
        let sources = test.recorder().setup().split.sources.into_iter();
        sources.map(|source| source.name).collect::<Vec<_>>()
    };
    // From the filter past the two ways, the frame rate and the rule.
    test.click(cx, "split-filter");
    test.press(cx, &["tab"; 5]);
    test.press(cx, &["space", "right", "right", "space"]);
    assert_eq!(names(), ["Window 0", "Window 2"]);
    test.press(cx, &["end", "enter", "home", "space"]);
    assert_eq!(names(), ["Window 2", "Window 29"]);
    // The next stop is no window any more.
    test.press(cx, &["tab"]);
    test.press(cx, &["space"]);
    let windows = names()
        .into_iter()
        .filter(|name| name.starts_with("Window"));
    assert_eq!(windows.collect::<Vec<_>>(), ["Window 2", "Window 29"]);

    // The filter goes by the name and by the application.
    test.click(cx, "split-filter");
    test.type_text(cx, "celeste");
    assert!(test.has(cx, "split-window:25") && !test.has(cx, "split-window:3"));
    assert_eq!(
        test.label(cx, "recorder-status").split(' ').next(),
        Some("Records"),
        "what is ticked stays ticked"
    );
}

/// A recording in split mode with a screen that is fine, one that is slow, a window that was closed
/// and a microphone that is gone.
fn split_state() -> RecorderState {
    let video = |id: &str| TrackSource::Video {
        spec: SourceSpec::Display { id: id.into() },
        audio: Vec::new(),
    };
    let track = |name: &str, source, health| TrackState {
        id: name.to_lowercase(),
        name: name.into(),
        kind: Some(TrackKind::StreamVideo),
        source: Some(source),
        health,
        bytes: 12_400_000,
        recorded: Duration::from_secs(42),
        ..TrackState::default()
    };
    let fine = FrameReport {
        wanted: 60.0,
        measured: Some(59.94),
        ..FrameReport::default()
    };
    let slow = FrameReport {
        measured: Some(41.2),
        dropped: 87,
        shortfall: Some(Shortfall::Encoder),
        ..fine
    };
    let mut left = track("Left", video("a"), TrackHealth::Recording);
    left.frames = Some(FrameReport {
        composed: 2520,
        unchanged: 2470,
        ..fine
    });
    let mut right = track("Right", video("b"), TrackHealth::Recording);
    right.frames = Some(slow);
    let mut window = track("Window", video("c"), TrackHealth::Interrupted);
    window.problem = Some("the window was closed".into());
    window.recorded = Duration::from_secs(17);
    let id = "mixer:channel:1".into();
    let mut microphone = track("Microphone", TrackSource::Audio { id }, TrackHealth::Failed);
    microphone.kind = Some(TrackKind::LocalMic);
    microphone.problem = Some("the device is gone".into());
    RecorderState {
        phase: Phase::Recording,
        mode: RecorderMode::Split,
        elapsed: Duration::from_secs(42),
        bytes_written: 49_600_000,
        frames: Some(slow),
        tracks: vec![left, right, window, microphone],
        ..RecorderState::default()
    }
}

#[gpui_kit::test]
fn every_file_says_how_it_is_doing(cx: &mut TestAppContext) {
    let test = open(cx);
    test.mode(cx, RecorderMode::Split);
    let state = split_state();
    test.page.update(cx, |page, cx| page.pretend(state, cx));
    let file = |cx: &mut TestAppContext, index: usize| {
        let mut label = String::new();
        test.act(cx, |window, _| {
            let found = window.find(("split-file", index));
            label = found.label().unwrap_or_default().to_owned();
        });
        label
    };
    assert_eq!(
        file(cx, 0),
        "Left: Recording, 0:42, 59.9 fps, 98% unchanged, 12.4 MB"
    );
    assert_eq!(
        file(cx, 1),
        "Right: Recording, 0:42, 41.2 of 60 fps, 87 frames lost, 12.4 MB. The encoder is too slow."
    );
    assert_eq!(
        file(cx, 2),
        "Window: Ended, 0:17, 12.4 MB. The window was closed."
    );
    assert_eq!(
        file(cx, 3),
        "Microphone: Failed, 0:42, 12.4 MB. The device is gone."
    );
    // The page does not say the same once more, but that there is something and what helps.
    assert!(!test.has(cx, "rate-missed"));
    let status = test.label(cx, "recorder-status");
    assert!(status.contains("1 file is losing frames"), "{status}");
    assert!(!status.contains("41.2"), "{status}");
    assert!(status.contains("Tick fewer videos"), "{status}");
}

#[gpui_kit::test]
fn a_recording_of_the_scene_says_its_frame_rate(cx: &mut TestAppContext) {
    let test = open(cx);
    let show = |cx: &mut TestAppContext, frames: FrameReport| {
        let state = RecorderState {
            phase: Phase::Recording,
            elapsed: Duration::from_secs(5),
            frames: Some(frames),
            ..RecorderState::default()
        };
        test.page.update(cx, |page, cx| page.pretend(state, cx));
    };
    let fine = FrameReport {
        wanted: 60.0,
        measured: Some(60.0),
        // Nothing moves on the screen, which is no fault.
        source: Some(3.0),
        shortfall: Some(Shortfall::Source),
        ..FrameReport::default()
    };
    show(cx, fine);
    assert!(
        test.label(cx, "recorder-status")
            .starts_with("0:05, 60 of 60 fps")
    );
    assert!(!test.has(cx, "rate-missed"));
    show(
        cx,
        FrameReport {
            measured: Some(5.0),
            skipped: 275,
            shortfall: Some(Shortfall::Composing),
            ..fine
        },
    );
    let warning = test.label(cx, "rate-missed");
    assert!(
        warning.starts_with("The recording gets 5 of 60 fps: drawing the pictures takes too long"),
        "{warning}"
    );
    let status = test.label(cx, "recorder-status");
    assert!(status.contains("275 frames lost"), "{status}");
}

#[gpui_kit::test]
fn the_virtual_camera_has_a_scene_of_its_own(cx: &mut TestAppContext) {
    let test = open(cx);
    let mut scenes = SceneCollection::of(Scene::new("One"));
    scenes.scenes.push(Scene::new("Two"));
    let two = scenes.scenes[1].id.clone();
    test.recorder().set_scenes(scenes).unwrap();
    test.tab(cx, Tab::Output);
    let camera = test.app.services.camera.clone();
    assert_eq!(
        test.label(cx, "camera-scene"),
        "Scene of the virtual camera: Same as recorder"
    );
    let to_end = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
    test.act(cx, |window, cx| window.scroll("recorder-side", to_end, cx));
    test.click(cx, "camera-scene");
    test.click_last_label(cx, "Two");
    assert_eq!(camera.scene(), CameraScene::Own(two));
    assert_eq!(test.active(), "One", "what is recorded stays");
    // A scene that is deleted is not quietly another one.
    test.click(cx, &test.tab_of("Two"));
    test.click(cx, "scene-menu");
    test.click_last_label(cx, "Delete");
    assert_eq!(test.scene_names(), ["One"]);
    settle(cx, "the deleted scene", |cx| {
        test.label(cx, "camera-scene").ends_with(": Deleted scene")
    });
    test.click(cx, "camera-scene");
    test.click_last_label(cx, "Same as recorder");
    assert_eq!(camera.scene(), CameraScene::Active);
}

/// What the camera shows can be another scene than the one on the canvas, and in it a screen that was
/// never chosen.
#[gpui_kit::test]
fn the_scene_of_the_camera_can_wait_for_a_screen(cx: &mut TestAppContext) {
    let test = open(cx);
    let screen = SourceSpec::Display {
        id: picker(PickTarget::Display),
    };
    let mut item = SceneItem::new(screen, 0.0, 0.0, 1920.0, 1080.0);
    item.name = "Desk".into();
    let mut scenes = SceneCollection::of(Scene::new("One"));
    scenes.scenes.push(Scene::new("Two").with_item(item));
    let two = scenes.scenes[1].id.clone();
    test.recorder().set_scenes(scenes).unwrap();
    test.tab(cx, Tab::Output);
    assert!(!test.has(cx, "camera-gap"));
    let camera = test.app.services.camera.clone();
    camera.set_scene(Some(&two)).unwrap();
    settle(cx, "the gap", |cx| test.has(cx, "camera-gap"));
    assert!(test.label(cx, "camera-gap").contains("Desk"));
    let asks = |spec: &_| matches!(spec, deck_capture::SourceSpec::Picker { .. });
    assert!(!test.app.screens.opened().iter().any(asks), "nobody asked");
    // Turning it on asks, as starting a recording does.
    settle(cx, "a way to a camera", |cx| {
        test.label(cx, "camera-status").starts_with("Uses ")
    });
    test.click(cx, "virtual-camera");
    settle(cx, "the dialog", |_| {
        test.app.screens.opened().iter().any(asks)
    });
    settle(cx, "the choice", |cx| !test.has(cx, "camera-gap"));
}

/// In a small window at a large scale the notes scroll with the page instead of hiding it.
#[gpui_kit::test]
fn everything_scrolls_together_in_a_small_window(cx: &mut TestAppContext) {
    let test = open(cx);
    test.mode(cx, RecorderMode::Split);
    let ffmpeg = RecorderSettings {
        ffmpeg_path: "/nowhere/ffmpeg".into(),
        ..test.settings()
    };
    test.app.services.settings.set(&ffmpeg).unwrap();
    settle(cx, "the missing ffmpeg", |_| {
        !test
            .app
            .services
            .diagnostics
            .of(ServiceId::Recorder)
            .is_empty()
    });
    cx.simulate_window_resize(test.window, size(px(410.0), px(260.0)));
    cx.run_until_parked();
    test.act(cx, |_, _| {});
    test.act(cx, |window, _| {
        let all = window.find("studio").bounds();
        let note = window.find("problem-ffmpeg").bounds();
        let tabs = window.find("recorder-tab").bounds();
        assert!(note.top() >= all.top(), "{note:?} in {all:?}");
        assert!(tabs.top() >= note.bottom(), "{tabs:?} below {note:?}");
        assert!(all.size.height > px(60.0), "{all:?}");
    });
}

/// What applications play can be recorded apart where the system can copy it.
#[gpui_kit::test]
fn applications_are_listed_while_they_play(cx: &mut TestAppContext) {
    let sound = rizzy_deck::services::headless::FakeSound::default();
    sound.allow_copies();
    sound.play("Spotify");
    let shared = sound.clone();
    let test = open_with(
        cx,
        |_| {},
        |backends| Backends {
            routing: Some(std::sync::Arc::new(move || {
                Ok(std::sync::Arc::new(shared.clone()))
            })),
            ..backends
        },
    );
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the first", |cx| {
        test.has(cx, "split-mixer:app:Spotify")
    });
    sound.play("Celeste");
    settle(cx, "the second", |cx| {
        test.has(cx, "split-mixer:app:Celeste")
    });
    test.click(cx, "rule-apps");
    assert!(test.recorder().setup().split.rules.apps);
}

/// Sets no text, and remembers everything it was asked to set.
struct Written {
    system: gpui_kit::NoopTextSystem,
    lines: std::sync::Mutex<Vec<String>>,
}

impl Written {
    /// It with an application that writes with it.
    fn new() -> (std::sync::Arc<Self>, TestAppContext) {
        let written = std::sync::Arc::new(Self {
            system: gpui_kit::NoopTextSystem::new(),
            lines: std::sync::Mutex::default(),
        });
        let dispatcher = gpui_kit::TestDispatcher::new(0);
        let cx = TestAppContext::build_with_text_system(dispatcher, None, written.clone());
        (written, cx)
    }

    /// Everything written so far, and what a screen reader says now.
    fn words(&self, test: &Test, cx: &mut TestAppContext) -> Vec<String> {
        let mut words = Vec::new();
        test.act(cx, |window, _| {
            for element in window.elements() {
                words.extend(element.label().map(str::to_owned));
                words.extend(element.description().map(str::to_owned));
            }
        });
        words.extend(self.lines.lock().unwrap().iter().cloned());
        words
    }
}

impl gpui_kit::PlatformTextSystem for Written {
    fn add_fonts(&self, fonts: Vec<std::borrow::Cow<'static, [u8]>>) -> gpui_kit::Result<()> {
        self.system.add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        self.system.all_font_names()
    }

    fn font_id(&self, font: &gpui_kit::Font) -> gpui_kit::Result<gpui_kit::FontId> {
        self.system.font_id(font)
    }

    fn font_metrics(&self, font: gpui_kit::FontId) -> gpui_kit::FontMetrics {
        self.system.font_metrics(font)
    }

    fn typographic_bounds(
        &self,
        font: gpui_kit::FontId,
        glyph: gpui_kit::GlyphId,
    ) -> gpui_kit::Result<Bounds<f32>> {
        self.system.typographic_bounds(font, glyph)
    }

    fn advance(
        &self,
        font: gpui_kit::FontId,
        glyph: gpui_kit::GlyphId,
    ) -> gpui_kit::Result<gpui_kit::Size<f32>> {
        self.system.advance(font, glyph)
    }

    fn glyph_for_char(&self, font: gpui_kit::FontId, letter: char) -> Option<gpui_kit::GlyphId> {
        self.system.glyph_for_char(font, letter)
    }

    fn glyph_raster_bounds(
        &self,
        glyph: &gpui_kit::RenderGlyphParams,
    ) -> gpui_kit::Result<Bounds<gpui_kit::DevicePixels>> {
        self.system.glyph_raster_bounds(glyph)
    }

    fn rasterize_glyph(
        &self,
        glyph: &gpui_kit::RenderGlyphParams,
        bounds: Bounds<gpui_kit::DevicePixels>,
    ) -> gpui_kit::Result<(gpui_kit::Size<gpui_kit::DevicePixels>, Vec<u8>)> {
        self.system.rasterize_glyph(glyph, bounds)
    }

    fn layout_line(
        &self,
        text: &str,
        size: Pixels,
        runs: &[gpui_kit::FontRun],
    ) -> gpui_kit::LineLayout {
        self.lines.lock().unwrap().push(text.to_owned());
        self.system.layout_line(text, size, runs)
    }

    fn recommended_rendering_mode(
        &self,
        font: gpui_kit::FontId,
        size: Pixels,
    ) -> gpui_kit::TextRenderingMode {
        self.system.recommended_rendering_mode(font, size)
    }
}

#[gpui_kit::test]
fn no_page_speaks_of_discord(_: &mut TestAppContext) {
    let (written, mut cx) = Written::new();
    let cx = &mut cx;
    let test = open_with(
        cx,
        |folder| {
            let own = folder.path().join("recordings/evening");
            let voices = [("user_audio", "Ann")];
            recording(&own, "recording", 2_000, "", &voices, &[]);
        },
        |backends| backends,
    );
    let check = |test: &Test, cx: &mut TestAppContext, place: &str| {
        let words = written.words(test, cx);
        assert!(words.len() > 10, "{place}: {words:?}");
        let found: Vec<_> = (words.iter())
            .filter(|word| {
                let word = word.to_lowercase();
                word.contains("discord") || word.contains("sunbird")
            })
            .collect();
        assert!(found.is_empty(), "{place}: {found:?}");
    };
    // What was saved at a time when they were offered.
    let mut setup = test.recorder().setup();
    let voice = "discord:1001:voice";
    setup
        .audio
        .push(AudioTrackSpec::new(voice, "Voice on Discord"));
    let person = Person {
        user_id: "1001".into(),
        name: "Discord Ann".into(),
        ..Person::default()
    };
    let voice = IsoSource::audio("Voice", voice, SourceKind::DiscordUserAudio);
    setup.sources.push(voice.owned_by(person));
    test.recorder().set_setup(setup);
    let user_id = String::from("1001");
    let stream = SourceSpec::DiscordStream { user_id };
    let item = SceneItem::new(stream, 0.0, 0.0, 1920.0, 1080.0);
    test.put(cx, Scene::new("Test").with_item(item));
    check(&test, cx, "studio");
    // What is written is really seen, and not only what has a label.
    let lines = written.lines.lock().unwrap().clone();
    assert!(lines.iter().any(|line| line == "Backdrop"), "{lines:?}");
    test.click(cx, "add-source");
    check(&test, cx, "adding a source");
    test.tab(cx, Tab::Audio);
    check(&test, cx, "audio");
    test.click(cx, "add-audio");
    check(&test, cx, "adding a sound");
    let settings = RecorderSettings {
        record_sources: true,
        ..test.settings()
    };
    test.app.services.settings.set(&settings).unwrap();
    test.tab(cx, Tab::Output);
    check(&test, cx, "output");
    test.click(cx, "choose-files");
    check(&test, cx, "separate files");
    test.press(cx, &["escape"]);
    let to_end = ScrollDelta::Pixels(point(px(0.0), px(-5000.0)));
    test.act(cx, |window, cx| window.scroll("recorder-side", to_end, cx));
    check(&test, cx, "the end of the output");
    test.mode(cx, RecorderMode::Split);
    check(&test, cx, "split");
    test.media(cx);
    settle(cx, "the list", |cx| test.has(cx, "recording-details"));
    check(&test, cx, "recordings");
    for page in rizzy_deck::pages::all() {
        let request = rizzy_deck::services::Request::OpenPage(page.id.into());
        test.app.services.request(request);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        check(&test, cx, page.id);
    }
}

#[gpui_kit::test]
fn a_split_recording_is_one_entry_with_all_its_files(_: &mut TestAppContext) {
    let (written, mut cx) = Written::new();
    let cx = &mut cx;
    let test = open_with(
        cx,
        |folder| {
            let own = folder.path().join("recordings/split");
            let tracks = [("stream_video", "Left"), ("local_mic", "Microphone")];
            recording(&own, "recording", 2_000, "", &tracks, &[]);
            // What makes it one.
            let file = own.join(deck_recorder::MANIFEST_FILE);
            let text = std::fs::read_to_string(&file).unwrap();
            let mut manifest: deck_core::serde_json::Value =
                deck_core::serde_json::from_str(&text).unwrap();
            manifest["program"] = deck_core::serde_json::Value::Null;
            std::fs::write(&file, manifest.to_string()).unwrap();
        },
        |backends| backends,
    );
    test.media(cx);
    settle(cx, "the list", |cx| test.has(cx, "recording-details"));
    let words = written.words(&test, cx);
    assert!(
        words.iter().any(|word| word.contains("Split, 2 files")),
        "{words:?}"
    );
    settle(cx, "the videos and sounds", |cx| test.has(cx, "tracks"));
    test.act(cx, |window, cx| window.click(("file", 1usize), cx));
    test.click(cx, "open-recording");
    let opened = test.app.opened.list();
    assert!(opened[0].ends_with("split/1.mka"), "{opened:?}");
    assert!(opened[1].ends_with("recordings/split"), "{opened:?}");
}

/// A rule finds a window that was opened while only the replay runs, with nobody asking for the list.
#[test]
#[ignore = "needs ffmpeg"]
fn a_replay_has_a_window_that_came_later() {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path(), |backends| backends);
    let source = |id: &str, app: &str| CaptureSource {
        info: SourceInfo::new(format!("window:{id}"), SourceKind::Window, id).with_detail(app),
        spec: deck_capture::SourceSpec::Window {
            id: id.into(),
            app: app.into(),
            title: id.into(),
        },
        size: None,
        formats: Vec::new(),
    };
    app.screens.list(vec![source("Mail", "Other")], Vec::new());
    app.services.media.refresh();
    let recorder = app.services.recorder.handle().unwrap();
    let mut setup = recorder.setup();
    setup.mode = RecorderMode::Split;
    setup.split.rules.windows_of = vec!["Test".into()];
    recorder.set_setup(setup);
    recorder.start_replay().wait().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let both = vec![source("Mail", "Other"), source("Later", "Test")];
    app.screens.list(both, Vec::new());
    std::thread::sleep(Duration::from_secs(7));
    let saved = recorder.save_replay(None).wait().unwrap();
    let manifest = deck_recorder::Manifest::load(&saved.folder).unwrap();
    let names: Vec<_> = manifest.tracks.iter().map(|track| &*track.label).collect();
    assert_eq!(names, ["Later"]);
}

/// Records what is ticked into files of their own, all of them in one folder.
#[gpui_kit::test]
#[ignore = "needs ffmpeg"]
fn a_split_recording_is_made(cx: &mut TestAppContext) {
    let test = open(cx);
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the screens", |cx| test.has(cx, "split-display:test"));
    for id in [
        "split-display:test",
        "split-camera:test",
        "split-mixer:stream",
    ] {
        test.click(cx, id);
    }
    test.click(cx, "record");
    settle(cx, "recording", |cx| {
        // Not even while it starts there is a canvas.
        assert!(
            !test.has(cx, "stage"),
            "{:?}",
            test.recorder().state().phase
        );
        test.recorder().state().elapsed > Duration::from_millis(1500)
    });
    settle(cx, "the frame rate", |cx| {
        // A build without optimization may not keep up, and says so instead.
        let status = test.label(cx, "recorder-status");
        status.contains("of 60 fps") || status.contains("losing frames")
    });
    assert!(test.has(cx, "split-files") || test.has(cx, "split-picker"));
    // What is recorded cannot be unticked any more, and something new begins at once.
    test.click(cx, "split-display:test");
    assert_eq!(test.recorder().setup().split.sources.len(), 3);
    test.click(cx, "split-window:test");
    settle(cx, "the fourth file", |_| {
        test.recorder().state().tracks.len() == 4
    });
    // A window that is closed ends, and the others go on.
    let window = deck_capture::SourceSpec::Window {
        id: "test".into(),
        app: "test-app".into(),
        title: "Test Window".into(),
    };
    test.app.screens.refuse(Some(CaptureError::Cancelled));
    test.app
        .screens
        .end(&window, CaptureError::NotFound("the window".into()));
    settle(cx, "the closed window", |cx| {
        let mut label = String::new();
        test.act(cx, |window, _| {
            let found = window.find(("split-file", 3usize));
            label = found.label().unwrap_or_default().to_owned();
        });
        label.starts_with("Test Window: Ended") || label.starts_with("Test Window: Failed")
    });
    test.app.screens.refuse(None);
    test.click(cx, "record");
    settle(cx, "the end", |_| {
        let state = test.recorder().state();
        !test.recorder().is_recording() && state.finishing == 0
    });
    let mut folders = std::fs::read_dir(test.folder.path().join("recordings")).unwrap();
    let folder = folders.next().unwrap().unwrap().path();
    let manifest = deck_recorder::Manifest::load(&folder).unwrap();
    assert!(manifest.program.is_none());
    assert_eq!(manifest.tracks.len(), 4);
    for file in [
        "Test Screen/stream.mkv",
        "Test Camera/camera.mkv",
        "Test Window/stream.mkv",
        "Stream Mix/stream audio.flac",
    ] {
        assert!(folder.join(file).is_file(), "{file}");
    }
    test.media(cx);
    settle(cx, "the list", |cx| test.has(cx, "recording-details"));
}

const OF_SCENE: [&str; 5] = ["Rename", "Duplicate", "Move left", "Move right", "Delete"];

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_scene(cx: &mut TestAppContext) {
    let test = open(cx);
    let menus = Menus(test.window);
    test.put_colors(cx, &[("Back", [100.0, 100.0, 1000.0, 600.0])]);
    menus.take(cx, SharedString::from(test.tab_of("Test")), "Duplicate");
    let names = test.scene_names();
    assert_eq!(names.len(), 2);
    let tabs = [test.tab_of(&names[0]), test.tab_of(&names[1])];
    for (name, tab) in names.iter().zip(&tabs) {
        menus.check(cx, SharedString::from(tab), &OF_SCENE);
        assert_eq!(&test.active(), name, "it is the one that is shown");
        menus.check_keys(cx, &OF_SCENE);
    }
    menus.take(cx, SharedString::from(&tabs[0]), "Move right");
    assert_eq!(test.scene_names(), [names[1].clone(), names[0].clone()]);
    menus.take(cx, SharedString::from(&tabs[1]), "Rename");
    test.type_text(cx, "Second");
    test.press(cx, &["enter"]);
    assert_eq!(test.scene_names()[0], "Second");
    menus.take(cx, SharedString::from(&tabs[1]), "Delete");
    assert_eq!(test.scene_names(), ["Test"]);
}

const OF_SOURCE: [&str; 8] = [
    "Duplicate",
    "Lock",
    "Hide",
    "Move up",
    "Move down",
    "Move to top",
    "Move to bottom",
    "Remove",
];

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_source(cx: &mut TestAppContext) {
    let test = open(cx);
    let menus = Menus(test.window);
    test.put_colors(
        cx,
        &[
            ("Back", [100.0, 100.0, 1000.0, 600.0]),
            ("Front", [600.0, 400.0, 400.0, 400.0]),
        ],
    );
    let rows = ["Back", "Front"].map(|name| SharedString::from(test.row_of(name)));
    for (name, row) in ["Back", "Front"].iter().zip(&rows) {
        menus.check(cx, row.clone(), &OF_SOURCE);
        assert_eq!(test.selected(cx).as_deref(), Some(*name));
        menus.check_keys(cx, &OF_SOURCE);
    }

    // On the canvas it is the one that is on top there.
    let at = test.on_canvas(cx, 200.0, 200.0);
    menus.right_click_at(cx, at);
    assert_eq!(test.selected(cx).as_deref(), Some("Back"));
    assert_eq!(menus.items(cx), OF_SOURCE);
    test.act(cx, |window, _| {
        let place = window.find("popup-menu").bounds().origin;
        assert!((place.x - at.x).abs() < px(2.0) && (place.y - at.y).abs() < px(2.0));
    });
    test.press(cx, &["escape"]);
    assert!(menus.items(cx).is_empty());
    menus.check_keys(cx, &OF_SOURCE);
    let empty = test.on_canvas(cx, 1800.0, 1000.0);
    menus.right_click_at(cx, empty);
    assert!(menus.items(cx).is_empty(), "nothing is there");
    assert_eq!(test.selected(cx).as_deref(), Some("Back"));
    let place = test.item("Back").position;
    assert_eq!((place.x, place.y), (100.0, 100.0));

    menus.right_click_at(cx, at);
    menus.choose(cx, "Lock");
    assert!(test.item("Back").locked && !test.item("Front").locked);
    menus.take(cx, rows[0].clone(), "Unlock");
    assert!(!test.item("Back").locked);
    menus.take(cx, rows[1].clone(), "Hide");
    assert!(!test.item("Front").visible && test.item("Back").visible);
    menus.take(cx, rows[1].clone(), "Show");
    menus.take(cx, rows[0].clone(), "Move up");
    assert_eq!(test.item_names(), ["Front", "Back"]);
    menus.take(cx, rows[0].clone(), "Duplicate");
    assert_eq!(test.item_names().len(), 3);
    menus.take(cx, rows[1].clone(), "Remove");
    assert!(!test.item_names().contains(&"Front".to_owned()));
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_sound(cx: &mut TestAppContext) {
    let test = open(cx);
    let menus = Menus(test.window);
    test.tab(cx, Tab::Audio);
    let tracks = || test.recorder().setup().audio;
    let first = tracks()[0].clone();
    let count = tracks().len();
    let row = SharedString::from(format!("track-{}", first.source_id));
    let of_sound = [
        "Include in the video",
        "Also as a separate audio track",
        "Remove",
    ];
    menus.check(cx, row.clone(), &of_sound);
    // With the keyboard at something in the row.
    for _ in 0..2 {
        test.click_in(cx, &row, "in-program");
    }
    menus.check_keys(cx, &of_sound);
    menus.take(cx, row.clone(), of_sound[0]);
    assert_eq!(tracks()[0].in_program, !first.in_program);
    assert_eq!(tracks()[0].record_separately, first.record_separately);
    menus.take(cx, row.clone(), of_sound[1]);
    assert_eq!(tracks()[0].record_separately, !first.record_separately);
    menus.take(cx, row, "Remove");
    assert_eq!(tracks().len(), count - 1);
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_what_split_mode_records(cx: &mut TestAppContext) {
    let test = open(cx);
    let menus = Menus(test.window);
    test.app.screens.list(vec![asked()], Vec::new());
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the way to a screen", |cx| {
        test.has(cx, "split-pick-screen")
    });
    let chosen = || test.recorder().setup().split.sources;
    for count in 1..=2 {
        test.click(cx, "split-pick-screen");
        settle(cx, "the screen", |_| chosen().len() == count);
        settle(cx, "the name", |cx| test.has(cx, "split-name"));
        test.press(cx, &["enter"]);
    }
    let ids: Vec<_> = (chosen().iter())
        .map(|source| source.id().unwrap().to_string())
        .collect();
    let (row, card) = (
        SharedString::from(format!("chosen-{}", ids[1])),
        SharedString::from(format!("split-{}", ids[1])),
    );
    let skip = "Skip unchanged frames (experimental)";
    let of_row = ["Rename", skip, "Do not record"];
    menus.check(cx, row.clone(), &of_row);
    menus.check_keys(cx, &of_row);
    menus.take(cx, row.clone(), "Rename");
    settle(cx, "the name", |cx| test.has(cx, "split-name"));
    test.type_text(cx, "Chat");
    test.press(cx, &["enter"]);
    assert_eq!(chosen()[1].name, "Chat");
    menus.take(cx, row, "Do not record");
    let status = |cx: &mut TestAppContext| test.label(cx, "recorder-status");
    assert_eq!(status(cx), "Records 1 video");

    let of_card = ["Record into its own file", "Remove"];
    menus.check(cx, card.clone(), &of_card);
    menus.check_keys(cx, &of_card);
    menus.take(cx, card.clone(), of_card[0]);
    assert_eq!(status(cx), "Records 2 videos");
    // It can be chosen for what is recorded, and comes back with the source.
    menus.check(cx, card.clone(), &[of_card[0], skip, of_card[1]]);
    menus.take(cx, card.clone(), skip);
    let skipping = || test.recorder().setup().skip_unchanged.len();
    assert_eq!(skipping(), 1);
    menus.take(cx, card.clone(), "Remove");
    assert!(!test.has(cx, &card));
    assert_eq!((chosen().len(), skipping()), (1, 0));
    test.click(cx, "undo-removal");
    assert!(test.has(cx, &card));
    assert_eq!(skipping(), 1);
}

#[gpui_kit::test]
fn unchanged_frames_are_skipped_for_one_source_at_a_time(cx: &mut TestAppContext) {
    let test = open(cx);
    let menus = Menus(test.window);
    let skipping = || test.recorder().setup().skip_unchanged;
    let skip = "Skip unchanged frames (experimental)";
    let screen = SourceSpec::Display {
        id: "display:test".into(),
    };
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the screens", |cx| test.has(cx, "split-display:test"));
    for id in [
        "split-display:test",
        "split-camera:test",
        "split-window:test",
    ] {
        test.click(cx, id);
    }
    assert!(skipping().is_empty(), "nobody has it without asking for it");
    test.click_in(cx, "split-display:test", "skip-unchanged");
    assert_eq!(skipping(), slice::from_ref(&screen));
    // The card kept its tick.
    assert_eq!(test.recorder().setup().split.sources.len(), 3);
    menus.take(cx, "chosen-window:test", skip);
    assert_eq!(skipping().len(), 2);
    menus.take(cx, "split-window:test", skip);
    assert_eq!(skipping(), slice::from_ref(&screen));
    // The noise of a camera is new in every frame.
    menus.right_click(cx, "chosen-camera:test");
    let items = menus.items(cx);
    assert!(
        !items.is_empty() && !items.iter().any(|item| item == skip),
        "{items:?}"
    );
    test.press(cx, &["escape"]);

    // Files beside a scene have the same switch.
    test.mode(cx, RecorderMode::Standard);
    test.tab(cx, Tab::Output);
    test.click(cx, "record-sources");
    test.click(cx, "choose-files");
    let row = "Record Test Screen into its own file";
    test.click_label(cx, row);
    assert_eq!(test.recorder().setup().sources.len(), 1);
    let label = "Skip unchanged frames of Test Screen, experimental";
    test.click_label(cx, label);
    assert!(skipping().is_empty());
    test.click_label(cx, label);
    assert_eq!(skipping(), [screen]);
    assert_eq!(test.recorder().setup().sources.len(), 1);
}

#[gpui_kit::test]
fn a_right_click_removes_a_rule_of_split_mode(cx: &mut TestAppContext) {
    let test = open(cx);
    let menus = Menus(test.window);
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the screens", |cx| test.has(cx, "split-window:test"));
    // A camera can only be ticked, which is a click.
    menus.check_none(cx, "split-camera:test");
    test.click(cx, "rule-windows");
    test.click_last_label(cx, "Test, 1 window");
    menus.check(cx, "ruled-Test", &["Remove the rule"]);
    menus.take(cx, "ruled-Test", "Remove the rule");
    assert!(!test.recorder().setup().split.rules.is_any());
}
