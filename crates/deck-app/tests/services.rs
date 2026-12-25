//! The services together, over back ends that touch no device.

use deck_core::command::{Command, CommandError, Invocation};
use deck_core::flume::unbounded;
use deck_core::shortcut::Shortcut;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, TestAppContext};
use rizzy_deck::app;
use rizzy_deck::palette::{
    EngineModel, Finish, Outcome, PaletteModel, PaletteView, Results, RowKind,
};
use rizzy_deck::services::headless::{FakeKeys, Headless};
use rizzy_deck::services::{
    AudioNews, Backends, BindingHealth, ChainTarget, GlobalKeys, OnConflict, Request, ServiceError,
    ServiceId, Services, Severity,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn keys(text: &str) -> Shortcut {
    text.parse().unwrap()
}

fn soon(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn invoked(app: &Headless) -> Vec<String> {
    app.requests
        .try_iter()
        .filter_map(|request| match request {
            Request::Invoke(invocation) => Some(invocation.command.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn everything_starts_without_devices_and_stops_in_reverse() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let all = &app.services;
    assert!(all.audio.mixer().is_ok());
    assert!(all.soundpad.pad().is_ok());
    assert!(all.recorder.handle().is_ok());
    assert!(all.macros.engine().is_ok());
    assert!(all.ai.registry().is_ok());
    assert!(all.extensions.host().is_ok());
    assert!(all.shortcuts.system_status().is_ok());
    assert_eq!(
        all.routing.status(),
        Err(ServiceError::Off(ServiceId::Routing))
    );
    let errors: Vec<_> = all
        .diagnostics
        .list()
        .into_iter()
        .filter(|found| found.severity == Severity::Error)
        .collect();
    assert_eq!(errors, []);

    let stopped = all.shutdown();
    assert!(stopped.iter().all(|service| service.in_time), "{stopped:?}");
    let order: Vec<_> = stopped.iter().map(|service| service.service).collect();
    let place = |id| order.iter().position(|found| *found == id).unwrap();
    assert_eq!(place(ServiceId::Shortcuts), 0);
    // Macros let go of their keys while there is still something that can, and the recorder takes
    // sound from the mixer until its files are complete.
    assert!(place(ServiceId::Macros) < place(ServiceId::Input));
    assert!(place(ServiceId::Recorder) < place(ServiceId::Audio));
    assert!(place(ServiceId::Audio) < place(ServiceId::Soundpad));
    assert_eq!(
        all.audio.mixer().map(drop),
        Err(ServiceError::Stopped(ServiceId::Audio))
    );
    assert_eq!(all.shutdown(), [], "a second time there is nothing to do");
}

#[test]
fn a_service_that_fails_or_panics_does_not_stop_the_others() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = Backends {
        input: Some(Arc::new(|| {
            let error = ServiceError::unavailable(ServiceId::Input, "no access to /dev/uinput");
            Err(error.with_fix("add yourself to the group \"input\""))
        })),
        routing: Some(Arc::new(|| {
            let error = "PipeWire does not run";
            Err(ServiceError::unavailable(ServiceId::Routing, error))
        })),
        audio: Some(Arc::new(|| panic!("a bug in a back end"))),
        ..app.backends()
    };
    app.run(backends).unwrap();
    let all = &app.services;
    assert!(all.macros.engine().is_ok());
    assert!(all.shortcuts.system_status().is_ok());

    soon("the failure of the input", || {
        !all.diagnostics.of(ServiceId::Input).is_empty()
    });
    let input = &all.diagnostics.of(ServiceId::Input)[0];
    assert_eq!(input.problem, "No access to /dev/uinput.");
    assert_eq!(
        input.fix.as_deref(),
        Some("Add yourself to the group \"input\".")
    );
    let error = all.input.status().unwrap_err();
    assert!(error.to_string().contains("/dev/uinput"), "{error}");
    assert!(!all.diagnostics.of(ServiceId::Routing).is_empty());
    assert!(!all.diagnostics.of(ServiceId::Audio).is_empty());
    assert!(all.audio.mixer().is_err());
}

#[test]
fn quitting_while_services_start_leaves_nothing_running() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::prepare(folder.path()).unwrap();
    let keys = app.keys.clone();
    let backends = Backends {
        shortcuts: Some(Arc::new(move || {
            std::thread::sleep(Duration::from_millis(300));
            Ok(Arc::new(keys.clone()) as Arc<dyn GlobalKeys>)
        })),
        ..Backends::none()
    };
    app.services.start(backends);
    std::thread::sleep(Duration::from_millis(100));
    app.services.shutdown();
    assert_eq!(
        app.services.shortcuts.system_status().map(drop),
        Err(ServiceError::Stopped(ServiceId::Shortcuts))
    );
}

fn with_command(folder: &std::path::Path) -> Headless {
    let app = Headless::start(folder).unwrap();
    let command = |id: &str, shortcut| Command::new(id, id).with_shortcut(shortcut);
    for command in [
        command("test.one", keys("Ctrl+Alt+F1")),
        command("test.two", keys("Ctrl+Alt+F2")),
    ] {
        app.services.commands.register(
            command,
            Arc::new(|_: &Invocation| Ok::<(), CommandError>(())),
        );
    }
    assert!(app.keys.wait_for(|bound| {
        let has = |id: &str| bound.iter().any(|spec| spec.id == id);
        has("command:test.one") && has("command:test.two")
    }));
    app
}

fn bound(keys: &FakeKeys, id: &str) -> Option<Shortcut> {
    let bound = keys.bound();
    bound.iter().find(|spec| spec.id == id).map(|s| s.shortcut)
}

#[test]
fn commands_are_bound_rebound_and_cleared() {
    let folder = tempfile::tempdir().unwrap();
    let app = with_command(folder.path());
    let shortcuts = &app.services.shortcuts;
    app.keys.press("command:test.one");
    app.keys.release("command:test.one");
    let mut seen = Vec::new();
    let until = Instant::now() + Duration::from_secs(10);
    while seen.is_empty() && Instant::now() < until {
        seen = invoked(&app);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(seen, ["test.one"]);

    // Taken keys are refused, unless the other one gives them up.
    let taken = shortcuts.bind(
        &"test.one".into(),
        Some(keys("Ctrl+Alt+F2")),
        OnConflict::Refuse,
    );
    assert!(taken.unwrap_err().to_string().contains("test.two"));
    shortcuts
        .bind(
            &"test.one".into(),
            Some(keys("Ctrl+Alt+F2")),
            OnConflict::Replace,
        )
        .unwrap();
    assert!(app.keys.wait_for(|bound| {
        let one = bound.iter().find(|spec| spec.id == "command:test.one");
        one.is_some_and(|spec| spec.shortcut == keys("Ctrl+Alt+F2"))
            && !bound.iter().any(|spec| spec.id == "command:test.two")
    }));
    assert_eq!(shortcuts.of(&"test.two".into()), None);

    shortcuts
        .bind(&"test.one".into(), None, OnConflict::Refuse)
        .unwrap();
    assert!((app.keys).wait_for(|bound| bound.iter().all(|spec| spec.id != "command:test.one")));
    shortcuts
        .reset(&"test.one".into(), OnConflict::Refuse)
        .unwrap();
    assert!(app.keys.wait_for(|bound| {
        bound
            .iter()
            .any(|spec| spec.id == "command:test.one" && spec.shortcut == keys("Ctrl+Alt+F1"))
    }));
}

#[test]
fn features_own_shortcuts_and_hear_presses_and_releases() {
    let folder = tempfile::tempdir().unwrap();
    let app = with_command(folder.path());
    let shortcuts = &app.services.shortcuts;
    let talk = shortcuts.owner("push-to-talk");
    talk.register("talk", keys("F13"), "Push to talk").unwrap();
    talk.register("clash", keys("Ctrl+Alt+F1"), "Clash")
        .unwrap();
    assert!((app.keys).wait_for(|bound| bound.iter().any(|spec| spec.id == "push-to-talk:talk")));
    app.keys.press("push-to-talk:talk");
    app.keys.release("push-to-talk:talk");
    let mut heard = Vec::new();
    for _ in 0..2 {
        let event = talk.events().recv_timeout(Duration::from_secs(10)).unwrap();
        heard.push((event.id, event.pressed));
    }
    assert_eq!(heard, [("talk".into(), true), ("talk".into(), false)]);

    let clash = shortcuts
        .list()
        .into_iter()
        .find(|found| found.title == "Clash");
    let health = clash.unwrap().health;
    assert_eq!(
        health,
        BindingHealth::Conflict {
            with: "test.one".into()
        }
    );
    drop(talk);
    assert!((app.keys).wait_for(|bound| bound.iter().all(|spec| spec.id != "push-to-talk:talk")));
    assert!(bound(&app.keys, "command:test.one").is_some());
}

#[test]
fn a_shortcut_is_recorded_by_the_service() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let shortcuts = app.services.shortcuts.clone();
    assert!(shortcuts.can_capture());
    let recording = std::thread::spawn(move || shortcuts.capture(Duration::from_secs(20), |_| {}));
    soon("the recording", || {
        app.keys.finish_capture(Ok(keys("Ctrl+F9")))
    });
    assert_eq!(recording.join().unwrap(), Ok(keys("Ctrl+F9")));
}

#[test]
fn effects_of_the_mixer_come_back_after_a_restart() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let audio = app.services.audio.clone();
    let news = audio.subscribe();
    let channel = audio.mixer().unwrap().config().channels[0].id;
    let target = ChainTarget::Channel(channel);
    let gain = deck_dsp::EffectKind::ALL[0].default_config();
    audio
        .with_chain(target, |chain| chain.add(gain))
        .unwrap()
        .unwrap();
    assert!(
        news.try_iter()
            .any(|found| matches!(found, AudioNews::ChainChanged(t) if t == target))
    );
    drop(app);

    let app = Headless::start(folder.path()).unwrap();
    let count = (app.services.audio).with_chain(target, |chain| chain.slots().len());
    assert_eq!(count.unwrap(), 1);
}

#[test]
fn a_question_waits_for_the_page() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.services.ai.ask(rizzy_deck::services::Prompt {
        text: "why?".into(),
        submit: true,
    });
    assert!(
        app.requests
            .try_iter()
            .any(|request| matches!(request, Request::OpenPage(page) if page == "ai"))
    );
    assert_eq!(app.services.ai.take_pending().unwrap().text, "why?");
    assert_eq!(app.services.ai.take_pending(), None);
}

// The palette.

fn install(cx: &mut TestAppContext, app: &Headless) {
    // The other end of an empty channel: the test reads the requests itself.
    let (_, unused) = unbounded();
    let services = app.services.clone();
    cx.update(|cx| app::install(services, unused, cx));
}

fn open(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::Entity<PaletteView>,
    gpui_kit::WindowHandle<gpui_kit::base::Root>,
) {
    let mut view = None;
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(750.0), gpui_kit::px(480.0)),
        |window, cx| {
            let palette = cx.new(|cx| PaletteView::new(window, cx));
            view = Some(palette.clone());
            gpui_kit::base::Root::new(palette, window, cx)
        },
    );
    (view.unwrap(), window)
}

fn first_row(cx: &TestAppContext, view: &gpui_kit::Entity<PaletteView>) -> String {
    view.read_with(cx, |view, _| {
        view.selected_row().map(|row| row.id.to_string())
    })
    .unwrap_or_default()
}

/// Lets the main thread work until `done`, because the palette's work ends on other threads.
fn settle(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(Instant::now() < until, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn the_palette_calculates_and_remembers(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    install(cx, &app);
    let (view, window) = open(cx);
    let typed = |cx: &mut TestAppContext, text: &str| {
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| view.set_query(text, window, cx));
            })
            .unwrap();
        cx.run_until_parked();
    };
    let output = |cx: &TestAppContext| {
        view.read_with(cx, |view, _| match &view.selected_row()?.kind {
            RowKind::Calculation { output, .. } => Some(output.to_string()),
            RowKind::Item => None,
        })
    };
    typed(cx, "2+2");
    assert_eq!(first_row(cx, &view), "calculator:result");
    assert_eq!(output(cx).as_deref(), Some("4"));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |view, cx| view.focus(window, cx));
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle(cx, "copying", |cx| {
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        copied.as_deref() == Some("4")
    });
    typed(cx, "ans * 10");
    assert_eq!(output(cx).as_deref(), Some("40"));
}

#[gpui_kit::test]
fn extensions_add_rows_to_the_palette(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    install(cx, &app);
    let (view, window) = open(cx);
    window
        .update(cx, |_, window, cx| {
            view.update(cx, |view, cx| view.set_query("#ff8800", window, cx));
        })
        .unwrap();
    settle(cx, "a row of Color Tools", |cx| {
        first_row(cx, &view).starts_with("extension:")
    });
}

/// Searches with the model alone and returns what it shows.
fn search(model: &mut EngineModel, query: &str, cx: &mut App) -> Results {
    let (updates, _) = rizzy_deck::palette::Updates::channel();
    model.search(query, updates, cx)
}

fn ids(results: &Results) -> Vec<String> {
    let rows = results.sections.iter().flat_map(|section| &section.rows);
    rows.map(|row| row.id.to_string()).collect()
}

#[gpui_kit::test]
fn late_answers_belong_to_their_search(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let services = app.services.clone();
    let (_, unused) = unbounded();
    cx.update(|cx| {
        app::install(services.clone(), unused, cx);
        // Takes the place of the one that was installed, whose thread ends with the next answer.
        rizzy_deck::palette::set_model(Silent, cx);
    });
    let mut model = EngineModel::new(&services);
    let (old, old_answers) = rizzy_deck::palette::Updates::channel();
    let (new, new_answers) = rizzy_deck::palette::Updates::channel();
    cx.update(|cx| {
        model.search("#ff8800", old, cx);
        model.search("#0088ff", new, cx);
    });
    let answer = new_answers
        .recv_timeout(Duration::from_secs(20))
        .map(|(_, results)| ids(&results));
    assert!(
        answer
            .unwrap()
            .iter()
            .any(|id| id.starts_with("extension:")),
        "the newer search is answered"
    );
    assert_eq!(old_answers.try_iter().count(), 0);

    // The same text again keeps what came late.
    let again = cx.update(|cx| ids(&search(&mut model, "#0088ff", cx)));
    assert!(again.iter().any(|id| id.starts_with("extension:")));
}

struct Silent;

impl PaletteModel for Silent {
    fn search(&mut self, _: &str, _: rizzy_deck::palette::Updates, _: &mut App) -> Results {
        Results::default()
    }

    fn activate(&mut self, _: &str, _: &str, _: &mut gpui_kit::Window, _: &mut App) -> Outcome {
        Outcome::Stay
    }
}

#[gpui_kit::test]
fn what_the_engine_did_becomes_what_the_palette_does(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let services: Services = app.services.clone();
    services.commands.register(
        Command::new("test.fails", "Fails always"),
        Arc::new(|_: &Invocation| Err(CommandError::failed("out of paper"))),
    );
    install(cx, &app);
    cx.update(|cx| rizzy_deck::palette::set_model(Silent, cx));
    let mut model = EngineModel::new(&services);
    let (_view, window) = open(cx);
    let mut choose = |cx: &mut TestAppContext, query: &str, row: &str, action: &str| {
        let later = window
            .update(cx, |_, window, cx| {
                let results = search(&mut model, query, cx);
                assert!(
                    ids(&results).iter().any(|id| id == row),
                    "{:?}",
                    ids(&results)
                );
                match model.activate(row, action, window, cx) {
                    Outcome::Later(finished) => finished,
                    _ => panic!("the work belongs on another thread"),
                }
            })
            .unwrap();
        let finish: Finish = later.recv_timeout(Duration::from_secs(20)).unwrap();
        window
            .update(cx, |_, window, cx| finish(window, cx))
            .unwrap()
    };
    assert!(matches!(
        choose(cx, "hide all windows", "command:window.hide", "0"),
        Outcome::Hide
    ));
    assert!(matches!(
        choose(cx, "fails always", "command:test.fails", "0"),
        Outcome::Failed(why) if why.contains("out of paper")
    ));
    assert!(matches!(
        choose(cx, "close to tray", "setting:general.close_to_tray", "0"),
        Outcome::Stay
    ));
    assert!(matches!(
        choose(cx, "close to tray", "setting:general.close_to_tray", "1"),
        Outcome::Hide
    ));
    assert!(app.requests.try_iter().any(
        |request| matches!(request, Request::OpenSetting(Some(id)) if id == "general.close_to_tray")
    ));
    // The third thing to do with a result is to go on with it.
    assert!(matches!(
        choose(cx, "6*7", "calculator:result", "2"),
        Outcome::SetQuery(query) if query == "42"
    ));

    // A question goes to whoever takes it, and to the page otherwise.
    assert!(matches!(choose(cx, "@ why", "ai:ask", "0"), Outcome::Hide));
    assert_eq!(services.ai.take_pending().unwrap().text, "why");
    cx.update(|cx| {
        let handler = |prompt: rizzy_deck::services::Prompt, _: &mut _, _: &mut _| {
            Outcome::Done(prompt.text.into())
        };
        rizzy_deck::palette::set_ask_handler(handler, cx);
    });
    assert!(matches!(
        choose(cx, "@ why", "ai:ask", "0"),
        Outcome::Done(text) if text == "why"
    ));
    assert_eq!(services.ai.take_pending(), None);
}

#[gpui_kit::test]
fn a_notice_reaches_a_window_or_the_system(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::prepare(folder.path()).unwrap();
    let (services, requests) = (app.services.clone(), app.requests.clone());
    cx.update(|cx| app::install(services.clone(), requests, cx));
    services.notify.error("Nothing works", "at all");
    // Goes to the system, because there is no window.
    cx.run_until_parked();
    services.request(Request::ShowWindow);
    cx.run_until_parked();
    let window = cx.windows()[0];
    let toasts = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.activate_window();
            window.notifications(cx).len()
        })
        .unwrap()
    };
    assert_eq!(toasts(cx), 0);
    services.notify.success("Replay saved", "/videos");
    services.notify.success("Replay saved", "/videos/2");
    cx.run_until_parked();
    assert_eq!(toasts(cx), 1, "the second takes the place of the first");
}
