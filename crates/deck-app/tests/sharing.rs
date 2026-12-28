//! The dialog of the desktop opens only when the user asks for it. After a no, everything that opens screens
//! by itself is tried, and nobody is asked again: no second dialog, only the button brings one.
//!
//! The desktop is a pretended one that counts its dialogs. Nothing here reaches the real one.

use deck_capture::{CaptureError, NotShared, PickTarget, SourceSpec as CaptureSpec};
use deck_core::command::Invocation;
use deck_core::media::SourceId;
use deck_recorder::{
    FrameRate, IsoSource, RecorderHandle, RecorderMode, RecorderSettings, Scene, SceneCollection,
    SceneItem, SourceError, SourceProvider as _, SourceSpec,
};
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, MouseButton, TestAppContext, Window, point, px,
    size,
};
use rizzy_deck::pages::media::MediaPage;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::recorder::{RecorderPage, Tab};
use rizzy_deck::services::headless::{Answer, Headless, settle};
use rizzy_deck::services::{
    CameraSettings, CaptureSettings, Media, MediaError, Notice, Request, Sharing,
};
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Longer than a thumbnail waits before it tries again, twice.
const LONG: Duration = Duration::from_millis(4600);
/// For everything that happens at once, if it happens.
const SHORT: Duration = Duration::from_millis(250);

struct Test {
    app: Headless,
    page: Entity<RecorderPage>,
    window: AnyWindowHandle,
}

fn screen(id: &SourceId) -> SourceSpec {
    SourceSpec::Display { id: id.clone() }
}

fn new_screen() -> SourceId {
    Media::new_picker_id(PickTarget::Display)
}

fn soon(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Puts these screens into the first of two scenes and into split mode, one below the other in the names
/// "Screen 1" and so on.
fn furnish(app: &Headless, ids: &[SourceId]) {
    let recorder = app.services.recorder.handle().unwrap();
    let mut scene = Scene::new("One");
    let mut setup = recorder.setup();
    for (index, id) in ids.iter().enumerate() {
        let name = format!("Screen {}", index + 1);
        let at = (960.0 * (index % 2) as f32, 540.0 * (index / 2) as f32);
        let mut item = SceneItem::new(screen(id), at.0, at.1, 960.0, 540.0);
        item.name.clone_from(&name);
        scene.items.push(item);
        setup.split.sources.push(IsoSource::video(name, screen(id)));
    }
    let mut scenes = SceneCollection::of(scene);
    scenes.scenes.push(Scene::new("Two"));
    recorder.set_scenes(scenes).unwrap();
    recorder.set_setup(setup);
}

/// An application in which every one of these screens was chosen once, and the desktop has forgotten that.
fn with_old_choices(folder: &Path, ids: &[SourceId]) -> Headless {
    let app = Headless::start(folder).unwrap();
    furnish(&app, ids);
    for id in ids {
        app.services.media.open_chosen(id).unwrap();
    }
    assert_eq!(app.screens.asks(), ids.len());
    app.screens.spoil_choices();
    app
}

/// The same after a restart, which counts anew.
fn restart(app: Headless, folder: &Path) -> Headless {
    drop(app);
    Headless::start(folder).unwrap()
}

/// Closes the window, and leaves the application running.
fn close(test: Test, cx: &mut TestAppContext) -> Headless {
    let Test { app, page, window } = test;
    drop(page);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    app
}

/// The notices about something that is not shared.
fn notices(app: &Headless) -> Vec<Notice> {
    let notices = app.requests.try_iter().filter_map(|request| match request {
        Request::Notify(notice) => Some(notice),
        _ => None,
    });
    notices
        .filter(|notice| notice.title.contains("not shared"))
        .collect()
}

impl Test {
    fn open(app: Headless, cx: &mut TestAppContext) -> Self {
        app.install(cx);
        let (page, window) = app.open_page::<RecorderPage>(cx);
        cx.simulate_window_resize(window, size(px(1080.0), px(1800.0)));
        cx.run_until_parked();
        Self { app, page, window }
    }

    fn recorder(&self) -> RecorderHandle {
        self.app.services.recorder.handle().unwrap()
    }

    fn asks(&self) -> usize {
        self.app.screens.asks()
    }

    fn sharing(&self, id: &SourceId) -> Sharing {
        self.app.services.media.sharing(&screen(id))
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

    /// Clicks into the corner of a card or a row. Its button can be in the middle.
    fn click_corner(&self, cx: &mut TestAppContext, id: &str) {
        self.act(cx, |window, cx| {
            let at = window.find(id.to_owned()).bounds().origin + point(px(20.0), px(20.0));
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    }

    fn tick(&self, cx: &mut TestAppContext, card: &str) {
        let on = || self.recorder().setup().split.recorded().count();
        let before = on();
        self.click_corner(cx, card);
        assert_ne!(on(), before);
    }

    fn press(&self, cx: &mut TestAppContext, keys: &[&'static str]) {
        for key in keys {
            self.act(cx, |window, cx| window.press(key, cx));
        }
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

    /// Lets the application do what it does by itself for a while.
    fn rest(&self, cx: &mut TestAppContext, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            cx.executor().advance_clock(Duration::from_millis(500));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn mode(&self, cx: &mut TestAppContext, mode: RecorderMode) {
        self.page.update(cx, |page, cx| page.set_mode(mode, cx));
        cx.run_until_parked();
    }

    fn command(&self, cx: &mut TestAppContext, id: &str) {
        let commands = &self.app.services.commands;
        commands.invoke(&Invocation::new(id)).unwrap();
        self.rest(cx, SHORT);
    }

    fn idle(&self, cx: &mut TestAppContext) {
        drop(self.recorder().stop());
        settle(cx, "the end of the recording", |_| {
            !self.recorder().is_recording()
        });
    }
}

/// Everything that opens a screen without a button for it. The screen stands in the scene "One" and in split
/// mode, and nobody is asked.
fn nobody_is_asked(test: &Test, id: &SourceId, cx: &mut TestAppContext) {
    let asks = test.asks();
    let before = test.sharing(id);
    let check = |what: &str| {
        assert_eq!(test.asks(), asks, "asked by {what}");
        assert_eq!(test.sharing(id), before, "after {what}");
    };
    let card = format!("split-{id}");
    let recorder = test.recorder();

    test.mode(cx, RecorderMode::Split);
    test.rest(cx, LONG);
    check("the ticked card");
    for _ in 0..2 {
        test.tick(cx, &card);
        test.rest(cx, SHORT);
        check("the tick");
    }
    test.app.open_page::<MixerPage>(cx);
    test.rest(cx, SHORT);
    test.app.open_page::<RecorderPage>(cx);
    test.rest(cx, SHORT);
    check("coming back to the cards");

    test.mode(cx, RecorderMode::Standard);
    test.rest(cx, SHORT);
    check("the preview");
    test.app.open_page::<MediaPage>(cx);
    test.rest(cx, SHORT);
    test.app.open_page::<RecorderPage>(cx);
    test.rest(cx, SHORT);
    check("the recordings");
    test.app.open_page::<MixerPage>(cx);
    test.rest(cx, SHORT);
    test.app.open_page::<RecorderPage>(cx);
    test.rest(cx, SHORT);
    check("coming back to the canvas");
    for is_visible in [false, true] {
        let mut scenes = recorder.scenes();
        for item in &mut scenes.scenes[0].items {
            item.visible = is_visible;
        }
        recorder.set_scenes(scenes).unwrap();
        test.rest(cx, SHORT);
    }
    check("hiding and showing it");
    for name in ["Two", "One"] {
        recorder.switch_scene(name, None).unwrap();
        test.rest(cx, SHORT);
    }
    check("switching scenes");

    for mode in [RecorderMode::Standard, RecorderMode::Split] {
        test.mode(cx, mode);
        test.page.update(cx, |page, cx| page.toggle_recording(cx));
        test.rest(cx, SHORT);
        test.idle(cx);
        test.command(cx, "recorder.toggle");
        test.idle(cx);
        check("a recording");
        test.command(cx, "recorder.toggle_replay");
        test.rest(cx, SHORT);
        // It starts over with other settings.
        let mut settings: RecorderSettings = test.app.services.settings.get();
        settings.replay_seconds += 5;
        test.app.services.settings.set(&settings).unwrap();
        test.rest(cx, SHORT);
        let mut setup = recorder.setup();
        setup.split.fps = FrameRate::whole(if mode == RecorderMode::Split { 24 } else { 25 });
        recorder.set_setup(setup);
        test.rest(cx, SHORT);
        test.command(cx, "recorder.toggle_replay");
        check("the replay");
    }

    test.mode(cx, RecorderMode::Standard);
    test.command(cx, "vcam.toggle");
    settle(cx, "the camera", |_| test.app.services.camera.is_on());
    test.rest(cx, SHORT);
    // Again with another size.
    let camera = |camera: &mut CameraSettings| camera.width = 640;
    test.app.services.settings.update(camera).unwrap();
    test.rest(cx, Duration::from_millis(1200));
    let other = recorder.scenes().scenes[1].id.clone();
    test.app.services.camera.set_scene(Some(&other)).unwrap();
    test.rest(cx, SHORT);
    test.app.services.camera.set_scene(None).unwrap();
    test.rest(cx, SHORT);
    test.command(cx, "vcam.toggle");
    check("the virtual camera");

    let rate = |capture: &mut CaptureSettings| capture.frame_rate = 75;
    test.app.services.settings.update(rate).unwrap();
    let mut setup = recorder.setup();
    setup.split.fps = FrameRate::whole(144);
    setup.mode = RecorderMode::Split;
    recorder.set_setup(setup);
    test.app.services.media.refresh();
    test.rest(cx, SHORT);
    check("a higher frame rate");
}

/// A choice that the desktop has forgotten is tried once, by a card that opens by itself.
fn refused_once(answer: Answer, folder: &TempDir, cx: &mut TestAppContext) -> (Test, SourceId) {
    let id = new_screen();
    let app = with_old_choices(folder.path(), std::slice::from_ref(&id));
    let app = restart(app, folder.path());
    app.screens.answer(answer);
    let test = Test::open(app, cx);
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the question", |_| test.asks() == 1);
    settle(cx, "the refusal", |_| {
        matches!(test.sharing(&id), Sharing::NotShared(_))
    });
    (test, id)
}

/// The whole way for one kind of no: all that is automatic, a restart, and the button.
fn a_no_is_final(answer: Answer, why: NotShared, cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (test, id) = refused_once(answer, &folder, cx);
    assert_eq!(test.sharing(&id), Sharing::NotShared(why));
    // From here on every dialog would be answered, so a second one could not hide behind a second no.
    test.app.screens.answer(Answer::Choose);
    nobody_is_asked(&test, &id, cx);
    assert_eq!(test.asks(), 1);

    // A restart with everything on is no answer.
    let settings = &test.app.services.settings;
    settings
        .update(|recorder: &mut RecorderSettings| recorder.replay_on_start = true)
        .unwrap();
    settings
        .update(|camera: &mut CameraSettings| camera.start_on_launch = true)
        .unwrap();
    test.app.services.save_settings();
    let app = restart(close(test, cx), folder.path());
    std::thread::sleep(Duration::from_millis(600));
    assert!(app.services.camera.is_on());
    assert_eq!(app.screens.asks(), 0);
    assert_eq!(
        app.services.media.sharing(&screen(&id)),
        Sharing::NotShared(why)
    );
    assert!(!notices(&app).is_empty(), "it says what it leaves out");
    let test = Test::open(app, cx);
    test.mode(cx, RecorderMode::Split);
    test.rest(cx, SHORT);
    assert_eq!(test.asks(), 0);

    // The button on the card asks, once, and the tick stays.
    let card = format!("split-{id}");
    assert!(test.label(cx, &card).ends_with(", not shared"));
    test.click_in(cx, &card, "ask-again");
    settle(cx, "the picture", |cx| {
        test.page
            .read_with(cx, |page, cx| page.has_thumb_picture(&id, cx))
    });
    assert_eq!(test.asks(), 1);
    assert_eq!(test.sharing(&id), Sharing::Ready);
    assert!(!test.label(cx, &card).contains("not shared"));
    test.mode(cx, RecorderMode::Standard);
    let stage = test.page.read_with(cx, |page, _| page.stage().clone());
    settle(cx, "the picture on the canvas", |cx| {
        stage.read_with(cx, |stage, _| stage.frames() > 0) && !test.has(cx, "stage-message")
    });
    assert_eq!(test.asks(), 1);
}

#[gpui_kit::test]
fn after_a_cancel_nobody_is_asked_again(cx: &mut TestAppContext) {
    a_no_is_final(Answer::Cancel, NotShared::Declined, cx);
}

#[gpui_kit::test]
fn a_dismissed_question_is_a_no(cx: &mut TestAppContext) {
    a_no_is_final(Answer::Dismiss, NotShared::Dismissed, cx);
}

#[gpui_kit::test]
fn an_unanswered_question_is_a_no(cx: &mut TestAppContext) {
    a_no_is_final(Answer::Ignore, NotShared::Unanswered, cx);
}

/// Quitting is no answer either, and nobody is asked for the same at the next start.
#[gpui_kit::test]
fn a_question_that_is_open_at_the_end_is_not_asked_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let id = new_screen();
    let app = with_old_choices(folder.path(), std::slice::from_ref(&id));
    let app = restart(app, folder.path());
    app.screens.answer(Answer::Wait);
    let test = Test::open(app, cx);
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the question", |_| test.asks() == 1);
    assert_eq!(test.sharing(&id), Sharing::Ready, "nobody has refused it");
    let settings = &test.app.services.settings;
    settings
        .update(|recorder: &mut RecorderSettings| recorder.replay_on_start = true)
        .unwrap();
    test.app.services.save_settings();
    let file = test.app.services.paths.state_dir.join("fake-choices.json");
    let kept = std::fs::read_to_string(file).unwrap();
    assert!(!kept.contains(id.as_str()), "not after a crash either");
    let app = restart(close(test, cx), folder.path());
    std::thread::sleep(Duration::from_millis(600));
    let unanswered = Sharing::NotShared(NotShared::Unanswered);
    let test = Test::open(app, cx);
    assert_eq!(test.sharing(&id), unanswered);
    nobody_is_asked(&test, &id, cx);
    assert_eq!(test.asks(), 0);
}

/// Nobody would know what a dialog is about that comes when the window is gone.
#[gpui_kit::test]
fn closing_the_window_takes_back_what_was_not_asked_yet(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let ids = [new_screen(), new_screen()];
    let app = Headless::start(folder.path()).unwrap();
    furnish(&app, &ids);
    app.screens.answer(Answer::Wait);
    let test = Test::open(app, cx);
    test.click(cx, "record");
    settle(cx, "the dialog", |_| test.asks() == 1);
    let media = test.app.services.media.clone();
    assert!(ids.iter().all(|id| media.is_asking(&screen(id))));
    let app = close(test, cx);
    app.screens.answer(Answer::Cancel);
    settle(cx, "the no", |_| {
        !ids.iter().any(|id| media.is_asking(&screen(id)))
    });
    std::thread::sleep(SHORT);
    assert_eq!(app.screens.asks(), 1);
}

/// What only has a file of its own is in no scene, and has its button in the list of the files.
#[gpui_kit::test]
fn a_separate_file_has_the_button_too(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let id = new_screen();
    let app = Headless::start(folder.path()).unwrap();
    let recorder = app.services.recorder.handle().unwrap();
    let mut setup = recorder.setup();
    setup.mode = RecorderMode::Standard;
    setup.sources = vec![IsoSource::video("Second screen", screen(&id))];
    recorder.set_setup(setup);
    app.services
        .settings
        .update(|settings: &mut RecorderSettings| settings.record_sources = true)
        .unwrap();
    app.services.media.open_chosen(&id).unwrap();
    app.screens.spoil_choices();
    app.screens.answer(Answer::Cancel);
    let test = Test::open(app, cx);
    test.command(cx, "recorder.toggle");
    settle(cx, "the no", |_| {
        test.sharing(&id) == Sharing::NotShared(NotShared::Declined)
    });
    test.idle(cx);
    test.command(cx, "recorder.toggle");
    test.idle(cx);
    assert_eq!(test.asks(), 2);

    test.page
        .update(cx, |page, cx| page.open_tab(Tab::Output, cx));
    let files = test.label(cx, "separate-files");
    assert!(files.contains("Second screen (not shared)"), "{files}");
    test.click(cx, "choose-files");
    let row = format!("iso-{:?}", screen(&id));
    assert!(test.label(cx, &row).ends_with(", not shared"));
    test.app.screens.answer(Answer::Choose);
    test.click_in(cx, &row, "ask-again");
    settle(cx, "the choice", |_| test.sharing(&id) == Sharing::Ready);
    test.rest(cx, SHORT);
    assert_eq!(test.asks(), 3);
    assert_eq!(recorder.setup().sources.len(), 1, "it is still ticked");
    assert!(!test.label(cx, &row).contains("not shared"));
}

/// The scene knows a window by the id of an earlier run, and the refusal is about the one that is there now.
#[gpui_kit::test]
fn a_window_with_another_id_can_be_stopped_and_asked_for(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let window = SourceSpec::Window {
        id: "window:before".into(),
        title: "Test Window".into(),
    };
    let recorder = app.services.recorder.handle().unwrap();
    let mut scene = Scene::new("One");
    let mut item = SceneItem::new(window.clone(), 0.0, 0.0, 960.0, 540.0);
    item.name = "Chat".into();
    let row = format!("item-{}", item.id);
    scene.items.push(item);
    recorder.set_scenes(SceneCollection::of(scene)).unwrap();
    let test = Test::open(app, cx);
    let media = test.app.services.media.clone();
    settle(cx, "the window", |_| !test.app.screens.opened().is_empty());
    let shown = test.app.screens.opened()[0].clone();
    settle(cx, "its picture", |cx| {
        let stage = test.page.read_with(cx, |page, _| page.stage().clone());
        stage.read_with(cx, |stage, _| stage.frames() > 0)
    });
    test.app.screens.end(&shown, CaptureError::Stopped);
    let stopped = Sharing::NotShared(NotShared::Stopped);
    settle(cx, "the end", |_| media.sharing(&window) == stopped);
    let opened = test.app.screens.opened().len();
    test.rest(cx, LONG);
    assert_eq!(test.app.screens.opened().len(), opened);
    test.click_in(cx, &row, "ask-again");
    settle(cx, "the window again", |_| {
        media.sharing(&window) == Sharing::Ready && test.app.screens.opened().len() > opened
    });
}

/// macOS lists nothing at all then, and the page still says why the screen is empty.
#[test]
fn a_screen_that_is_not_listed_can_lack_the_permission() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let media = &app.services.media;
    let denied = CaptureError::PermissionDenied {
        what: "the screen".into(),
        hint: "allow it in System Settings > Privacy & Security > Screen Recording".into(),
    };
    app.screens.list(Vec::new(), vec![denied.clone()]);
    app.screens.refuse(Some(denied.clone()));
    media.refresh();
    soon("the empty list", || media.screens_denied());
    let display = screen(&"display-of-the-mac".into());
    let opened = media.provider().open_video(&display).map(drop);
    assert!(matches!(opened, Err(SourceError::Denied(_))));
    let lacking = Sharing::NotShared(NotShared::NoPermission);
    assert_eq!(media.sharing(&display), lacking);
    assert_eq!(media.lacking_permission(&display), Some(denied));
}

/// X11 without a portal: there is nobody to ask, so nothing has to be chosen.
#[test]
fn where_nobody_can_ask_a_screen_is_there_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.screens.mute();
    let id = new_screen();
    furnish(&app, std::slice::from_ref(&id));
    let media = &app.services.media;
    let commands = &app.services.commands;
    media.refresh();
    soon("the list", || media.sharing(&screen(&id)) == Sharing::Ready);
    let _ = notices(&app);
    commands.invoke(&Invocation::new("recorder.start")).unwrap();
    let test = CaptureSpec::Display { id: "test".into() };
    soon("the screen", || app.screens.opened().contains(&test));
    let window = SourceSpec::Window {
        id: Media::new_picker_id(PickTarget::Window),
        title: String::new(),
    };
    assert_eq!(media.sharing(&window), Sharing::NotChosen);
    commands.invoke(&Invocation::new("recorder.stop")).unwrap();
    assert_eq!(app.screens.asks(), 0);
    let told = notices(&app);
    assert!(told.is_empty(), "{told:?}");
}

/// The file with the answers is damaged: it is kept, the user hears of it, and nobody is asked.
#[test]
fn a_damaged_file_of_choices_is_kept_and_told() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let file = app.services.paths.state_dir.join("capture-tokens.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{ nonsense").unwrap();
    let app = restart(app, folder.path());
    let problems = app.services.diagnostics.list();
    let kept = problems.iter().find_map(|problem| problem.kept_file());
    let text = std::fs::read_to_string(kept.unwrap()).unwrap();
    assert_eq!(text, "{ nonsense");
}

#[gpui_kit::test]
fn sharing_that_was_stopped_is_a_no(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let id = new_screen();
    let app = Headless::start(folder.path()).unwrap();
    furnish(&app, std::slice::from_ref(&id));
    app.services.media.open_chosen(&id).unwrap();
    let test = Test::open(app, cx);
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the picture", |cx| {
        test.page
            .read_with(cx, |page, cx| page.has_thumb_picture(&id, cx))
    });
    test.app.screens.stop_sharing();
    settle(cx, "the end", |_| {
        test.sharing(&id) == Sharing::NotShared(NotShared::Stopped)
    });
    nobody_is_asked(&test, &id, cx);
    assert_eq!(test.asks(), 1, "only the first choice");
    let app = restart(test.app, folder.path());
    let stopped = Sharing::NotShared(NotShared::Stopped);
    assert_eq!(app.services.media.sharing(&screen(&id)), stopped);
}

/// Three old choices, and one cancel: that is no reason to ask for the other two.
#[gpui_kit::test]
fn one_no_ends_the_round(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let ids = [new_screen(), new_screen(), new_screen()];
    let app = restart(with_old_choices(folder.path(), &ids), folder.path());
    app.screens.answer(Answer::Cancel);
    let test = Test::open(app, cx);
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the refusals", |_| {
        ids.iter()
            .all(|id| matches!(test.sharing(id), Sharing::NotShared(_)))
    });
    test.rest(cx, LONG);
    assert_eq!(test.asks(), 1);
    let count = |why| {
        let all = ids.iter().map(|id| test.sharing(id));
        all.filter(|it| *it == Sharing::NotShared(why)).count()
    };
    assert_eq!(
        (count(NotShared::Declined), count(NotShared::Skipped)),
        (1, 2)
    );
    // Asking for one says nothing about the others, whatever the answer is.
    let skipped = |test: &Test| {
        let mut ids = ids.iter();
        ids.find(|id| test.sharing(id) == Sharing::NotShared(NotShared::Skipped))
            .cloned()
    };
    let one = skipped(&test).unwrap();
    test.click_in(cx, &format!("split-{one}"), "ask-again");
    settle(cx, "the second question", |_| test.asks() == 2);
    settle(cx, "the second no", |_| {
        test.sharing(&one) == Sharing::NotShared(NotShared::Declined)
    });
    assert_eq!(count(NotShared::Skipped), 1);
    test.app.screens.answer(Answer::Choose);
    let last = skipped(&test).unwrap();
    test.click_in(cx, &format!("split-{last}"), "ask-again");
    settle(cx, "the last one", |_| {
        test.sharing(&last) == Sharing::Ready
    });
    test.rest(cx, SHORT);
    assert_eq!((test.asks(), count(NotShared::Declined)), (3, 2));
    assert_eq!(test.app.screens.most_dialogs(), 1);
}

/// Opening what the desktop still knows is no question, however often it happens.
#[gpui_kit::test]
fn a_choice_that_works_opens_without_a_question(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let id = new_screen();
    let app = Headless::start(folder.path()).unwrap();
    furnish(&app, std::slice::from_ref(&id));
    app.services.media.open_chosen(&id).unwrap();
    let app = restart(app, folder.path());
    // Whoever asked would get a no.
    app.screens.answer(Answer::Cancel);
    let test = Test::open(app, cx);
    test.mode(cx, RecorderMode::Split);
    settle(cx, "the picture", |cx| {
        test.page
            .read_with(cx, |page, cx| page.has_thumb_picture(&id, cx))
    });
    nobody_is_asked(&test, &id, cx);
    assert_eq!((test.asks(), test.sharing(&id)), (0, Sharing::Ready));
    assert!(test.app.screens.opened().len() > 3, "it was opened again");
}

#[gpui_kit::test]
fn a_dialog_is_waited_for_and_no_other_opens_beside_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let ids = [new_screen(), new_screen()];
    let app = Headless::start(folder.path()).unwrap();
    furnish(&app, &ids);
    app.screens.answer(Answer::Wait);
    let test = Test::open(app, cx);
    let choose = |index: usize| {
        let item = &test.recorder().scenes().scenes[0].items[index];
        format!("choose-{}", item.id)
    };
    let (first, second) = (choose(0), choose(1));
    test.click(cx, &first);
    settle(cx, "the dialog", |_| test.asks() == 1);
    assert!(test.app.services.media.is_asking(&screen(&ids[0])));
    // Its button is of no use now, and that of the other one waits for its turn.
    test.click(cx, &first);
    test.click(cx, &second);
    test.rest(cx, SHORT);
    assert_eq!(test.asks(), 1);
    // Whoever leaves the page is not asked for the second one any more.
    test.app.open_page::<MixerPage>(cx);
    test.rest(cx, SHORT);
    test.app.screens.answer(Answer::Cancel);
    settle(cx, "the no", |_| {
        test.sharing(&ids[0]) == Sharing::NotShared(NotShared::Declined)
    });
    test.app.open_page::<RecorderPage>(cx);
    test.rest(cx, SHORT);
    assert_eq!(test.asks(), 1);
    assert_eq!(test.sharing(&ids[1]), Sharing::NotChosen);
    assert_eq!(test.app.screens.most_dialogs(), 1);
}

/// The button that records says that a question comes first. A shortcut cannot, so it does not ask.
#[gpui_kit::test]
fn only_the_button_asks_for_what_nobody_has_chosen(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let id = new_screen();
    let app = Headless::start(folder.path()).unwrap();
    furnish(&app, std::slice::from_ref(&id));
    let test = Test::open(app, cx);
    for command in ["recorder.toggle", "vcam.toggle"] {
        test.command(cx, command);
        test.rest(cx, SHORT);
        test.command(cx, command);
        test.idle(cx);
    }
    assert_eq!(test.asks(), 0);
    assert_eq!(test.sharing(&id), Sharing::NotChosen);
    test.click(cx, "record");
    settle(cx, "the question", |_| test.asks() == 1);
    settle(cx, "the choice", |_| test.sharing(&id) == Sharing::Ready);
    test.idle(cx);
    test.rest(cx, SHORT);
    assert_eq!(test.asks(), 1);
}

#[test]
fn a_recording_by_shortcut_says_what_it_leaves_out() {
    let folder = tempfile::tempdir().unwrap();
    let id = new_screen();
    let app = Headless::start(folder.path()).unwrap();
    furnish(&app, std::slice::from_ref(&id));
    let commands = &app.services.commands;
    let _ = notices(&app);
    commands.invoke(&Invocation::new("recorder.start")).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let told = notices(&app);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].title, "\u{201c}Screen 1\u{201d} is not shared");
    assert!(
        told[0]
            .body
            .starts_with("It is recorded without a picture.")
    );
    assert_eq!(app.screens.asks(), 0);
    commands.invoke(&Invocation::new("vcam.start")).unwrap();
    soon("the camera", || app.services.camera.is_on());
    std::thread::sleep(Duration::from_millis(200));
    let told = notices(&app);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0]
            .body
            .starts_with("The virtual camera leaves it out.")
    );
}

/// Two that want the same source at the moment of the click share one dialog.
#[test]
fn everybody_waits_for_the_same_answer() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let media = &app.services.media;
    let id = new_screen();
    app.screens.answer(Answer::Wait);
    media.ask(&screen(&id));
    let opening: Vec<_> = (0..4)
        .map(|_| {
            let (media, id) = (media.clone(), id.clone());
            std::thread::spawn(move || media.open_video(&id).map(drop))
        })
        .collect();
    soon("the dialog", || app.screens.asks() == 1);
    std::thread::sleep(SHORT);
    app.screens.answer(Answer::Choose);
    for opening in opening {
        assert_eq!(opening.join().unwrap(), Ok(()));
    }
    assert_eq!(app.screens.asks(), 1);
}

/// A source that was never added leaves nothing behind, and a removed one takes its no with it.
#[test]
fn a_no_goes_with_its_source() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let media = &app.services.media;
    let kept = || {
        let file = app.services.paths.state_dir.join("capture-tokens.json");
        std::fs::read_to_string(file).unwrap_or_default()
    };
    app.screens.answer(Answer::Cancel);
    let id = new_screen();
    let declined = MediaError::NotShared(NotShared::Declined);
    assert_eq!(media.open_chosen(&id), Err(declined));
    assert_eq!(media.sharing(&screen(&id)), Sharing::NotChosen);
    assert!(!kept().contains(id.as_str()));

    media.ask(&screen(&id));
    soon("the no", || {
        media.sharing(&screen(&id)) == Sharing::NotShared(NotShared::Declined)
    });
    soon("the no on the disk", || kept().contains("declined"));
    media.forget_choice(&id).unwrap();
    assert_eq!(media.sharing(&screen(&id)), Sharing::NotChosen);
    assert!(!kept().contains(id.as_str()));
}

/// Something that is wrong for a moment is no answer of anybody.
#[gpui_kit::test]
fn a_fault_is_still_tried_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let id = new_screen();
    furnish(&app, std::slice::from_ref(&id));
    app.services.media.open_chosen(&id).unwrap();
    app.screens
        .refuse(Some(CaptureError::Busy("the screen".into())));
    let test = Test::open(app, cx);
    test.mode(cx, RecorderMode::Split);
    test.rest(cx, SHORT);
    assert_eq!(test.sharing(&id), Sharing::Ready);
    test.app.screens.refuse(None);
    settle(cx, "the picture", |cx| {
        test.page
            .read_with(cx, |page, cx| page.has_thumb_picture(&id, cx))
    });
    assert_eq!(test.asks(), 1);
}

/// The places that say "Not shared", their buttons and the key.
#[gpui_kit::test]
fn what_is_not_shared_can_be_asked_for_everywhere(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let ids = [new_screen(), new_screen()];
    let app = Headless::start(folder.path()).unwrap();
    furnish(&app, &ids);
    app.screens.answer(Answer::Cancel);
    let media = app.services.media.clone();
    let refuse = |id: &SourceId| {
        media.ask(&screen(id));
        soon("the no", || {
            !media.is_asking(&screen(id))
                && media.sharing(&screen(id)) == Sharing::NotShared(NotShared::Declined)
        });
    };
    ids.iter().for_each(refuse);
    let test = Test::open(app, cx);
    let items = test.recorder().scenes().scenes[0].items.clone();
    let mut asks = test.asks();
    let mut asked = |test: &Test, cx: &mut TestAppContext, id: &SourceId| {
        asks += 1;
        settle(cx, "the question", |_| test.asks() == asks);
        settle(cx, "the no", |_| {
            !test.app.services.media.is_asking(&screen(id))
        });
        test.rest(cx, SHORT);
        assert_eq!(test.asks(), asks);
    };
    // The row, its key, and the frame on the canvas.
    let row = format!("item-{}", items[0].id);
    test.act(cx, |window, _| {
        let button = window.within(row.clone()).find("ask-again");
        assert_eq!(button.label(), Some("Ask again for Screen 1"));
    });
    test.click_in(cx, &row, "ask-again");
    asked(&test, cx, &ids[0]);
    test.click_corner(cx, &row);
    test.press(cx, &["a"]);
    asked(&test, cx, &ids[0]);
    test.click(cx, &format!("choose-{}", items[1].id));
    asked(&test, cx, &ids[1]);
    // Nothing has failed, so nothing is red.
    assert!(!test.has(cx, "failed-source") && !test.has(cx, "item-warning"));

    // Alone on the canvas it says why.
    test.click_corner(cx, &format!("item-{}", items[1].id));
    test.press(cx, &["delete"]);
    settle(cx, "the message", |cx| test.has(cx, "stage-message"));
    assert_eq!(
        test.label(cx, "stage-message"),
        "\u{201c}Screen 1\u{201d} is not shared"
    );
    // A handle of the selected one would lie on the button here.
    test.page.update(cx, |page, cx| page.select(None, cx));
    test.click(cx, "stage-action");
    asked(&test, cx, &ids[0]);

    // The virtual camera shows the same scene.
    test.page
        .update(cx, |page, cx| page.open_tab(Tab::Output, cx));
    let gap = test.label(cx, "camera-gap");
    assert!(gap.contains("is not shared"), "{gap}");
    test.click(cx, "choose-for-camera");
    asked(&test, cx, &ids[0]);

    // The cards are one stop for Tab, and the key is about the one the arrows are at.
    test.mode(cx, RecorderMode::Split);
    let on = |test: &Test| test.recorder().setup().split.recorded().count();
    assert_eq!(on(&test), 2);
    test.click(cx, "split-filter");
    // Past the two ways, the frame rate and the button that adds a screen, if there is one.
    let card = format!("split-{}", ids[1]);
    test.press(cx, &["tab"; 4]);
    test.press(cx, &["home", "right", "a"]);
    asked(&test, cx, &ids[1]);
    test.click_in(cx, &card, "ask-again");
    asked(&test, cx, &ids[1]);
    assert_eq!(on(&test), 2, "asking changes no tick");
}
