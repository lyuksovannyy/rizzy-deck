//! The AI page and the palette's answers, with a script in place of the claude program.
#![cfg(unix)]

use deck_ai::{AiSettings, Conversation, Detector, Message, Registry, Role, Secrets, Turn};
use deck_core::command::Invocation;
use deck_core::settings::SettingsStore;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, Window};
use rizzy_deck::mod_key;
use rizzy_deck::pages::ai::AiPage;
use rizzy_deck::pages::ai::hub::{Hub, Place, hub};
use rizzy_deck::pages::ai::session::{Session, Tail};
use rizzy_deck::palette::{Outcome, PaletteView};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, Prompt, ServiceError, ServiceId};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CLAUDE: &str = include_str!("fixtures/ai/claude.sh");

/// The services with a stand-in for claude as the only program, and no keys.
fn start(folder: &Path) -> Headless {
    let bin = folder.join("bin");
    if !bin.exists() {
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("claude");
        std::fs::write(&program, CLAUDE).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut app = Headless::prepare(&folder.join("home")).unwrap();
    let paths = app.services.paths.clone();
    let settings: SettingsStore = app.services.settings.clone();
    let backends = Backends {
        ai: Some(Arc::new(move || {
            let secrets = Secrets::with_env(&paths, |_| None);
            let detector = Detector::with_dirs([bin.clone()]);
            let settings: AiSettings = settings.get();
            Ok(Registry::with_parts(&paths, settings, secrets, detector))
        })),
        ..app.backends()
    };
    app.run(backends).unwrap();
    app
}

struct Fixture {
    app: Headless,
    page: Entity<AiPage>,
    window: AnyWindowHandle,
    hub: Entity<Hub>,
    _folder: tempfile::TempDir,
}

fn open(cx: &mut TestAppContext) -> Fixture {
    let folder = tempfile::tempdir().unwrap();
    let app = start(folder.path());
    app.install(cx);
    let (page, window) = app.open_page::<AiPage>(cx);
    let hub = cx.update(|cx| hub(cx));
    settle(cx, "looking for programs", |cx| {
        hub.read_with(cx, |hub, _| {
            let claude = hub.provider("claude");
            claude.is_some_and(|claude| claude.status() == "Version 2.1.9")
        })
    });
    Fixture {
        app,
        page,
        window,
        hub,
        _folder: folder,
    }
}

impl Fixture {
    fn session(&self, cx: &TestAppContext) -> Entity<Session> {
        self.hub.read_with(cx, |hub, _| hub.current().clone())
    }

    fn act(&self, cx: &mut TestAppContext, act: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &'static str) {
        self.act(cx, |window, cx| window.press(key, cx));
    }

    fn write(&self, cx: &mut TestAppContext, text: &'static str) {
        self.act(cx, |window, cx| window.input(text, cx));
    }

    fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        let mut shown = false;
        self.act(cx, |window, _| shown = window.try_find(id).is_some());
        shown
    }

    /// Lets time pass, for the pieces of an answer are collected for a moment.
    fn until(&self, cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&Session) -> bool) {
        let hub = self.hub.clone();
        let window = self.window;
        settle(cx, what, |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
            hub.read_with(cx, |hub, cx| done(hub.current().read(cx)))
        });
    }

    fn answered(&self, cx: &mut TestAppContext, turns: usize) {
        self.until(cx, "an answer", |session| {
            session.turns().len() == turns && !session.is_answering()
        });
    }

    fn ask(&self, cx: &mut TestAppContext, text: &'static str) {
        self.write(cx, text);
        self.press(cx, "enter");
    }
}

fn texts(session: &Session) -> Vec<&str> {
    let turns = session.turns().iter();
    turns.map(|turn| turn.message.content.as_str()).collect()
}

#[gpui_kit::test]
fn a_question_is_answered_saved_and_read_again(cx: &mut TestAppContext) {
    let fixture = open(cx);
    // The cursor is in the field already. Shift and Enter begins a line.
    fixture.write(cx, "one");
    fixture.press(cx, "shift-enter");
    fixture.write(cx, "two");
    fixture.press(cx, "enter");
    fixture.answered(cx, 2);
    let session = fixture.session(cx);
    let id = session.read_with(cx, |session, _| {
        assert_eq!(texts(session), ["one\ntwo", "You asked: two"]);
        let answer = &session.turns()[1];
        assert_eq!(answer.model.as_deref(), Some("claude-opus-5"));
        assert_eq!(answer.usage.unwrap().output_tokens, 340);
        assert_eq!(session.conversation().provider.as_deref(), Some("claude"));
        assert!(session.draft().is_empty());
        session.id().clone()
    });
    assert!(fixture.shows(cx, "facts"));
    settle(cx, "saving", |cx| {
        fixture.hub.read_with(cx, |hub, _| {
            hub.list().first().is_some_and(|first| {
                first.id == id && first.messages == 2 && first.title == "one two"
            })
        })
    });

    // Another conversation, and back to the first, which is read from its file.
    fixture.press(cx, mod_key!("n"));
    assert_ne!(fixture.session(cx), session);
    fixture.ask(cx, "second");
    fixture.answered(cx, 2);
    settle(cx, "saving the second", |cx| {
        fixture.hub.read_with(cx, |hub, _| hub.list().len() == 2)
    });
    fixture.hub.update(cx, |hub, cx| hub.open(&id, cx));
    fixture.until(cx, "reading", |session| !session.is_loading());
    fixture.session(cx).read_with(cx, |session, _| {
        assert_eq!(session.id(), &id);
        assert_eq!(session.turns().len(), 2);
    });
}

#[gpui_kit::test]
fn stopping_keeps_what_there_is(cx: &mut TestAppContext) {
    let fixture = open(cx);
    fixture.ask(cx, "please wait");
    fixture.until(cx, "the first words", |session| {
        session.live_text() == Some("This is the start of a")
    });
    assert!(fixture.shows(cx, "ai-stop"));
    let before = Instant::now();
    fixture.press(cx, "escape");
    let session = fixture.session(cx);
    session.read_with(cx, |session, _| {
        assert!(!session.is_answering());
        assert_eq!(texts(session)[1], "This is the start of a");
        assert!(session.note(1).unwrap().stopped);
    });
    assert!(before.elapsed() < Duration::from_secs(2));

    // Nothing arrived: the question waits to be asked again.
    fixture.ask(cx, "silent please");
    fixture.until(cx, "asking", Session::is_answering);
    fixture.click(cx, "ai-stop");
    session.read_with(cx, |session, _| {
        assert_eq!(session.turns().len(), 3);
        assert!(matches!(session.tail(), Tail::Unanswered));
    });
    assert!(fixture.shows(cx, "ask-again"));
}

#[gpui_kit::test]
fn the_last_question_is_edited_and_asked_again(cx: &mut TestAppContext) {
    let fixture = open(cx);
    fixture.ask(cx, "frist");
    fixture.answered(cx, 2);
    fixture.write(cx, "x");
    fixture.press(cx, "backspace");
    // In an empty field, the key goes back to the last question.
    fixture.press(cx, "up");
    fixture.act(cx, |window, cx| {
        window.press(mod_key!("a"), cx);
        window.input("first", cx);
        window.press("enter", cx);
    });
    fixture.answered(cx, 2);
    let session = fixture.session(cx);
    session.read_with(cx, |session, _| {
        assert_eq!(texts(session), ["first", "You asked: first"]);
        assert_eq!(session.conversation().title, "first");
    });
    let at = |session: &Session| session.turns().get(1).map(|turn| turn.at_ms);
    let before = session.read_with(cx, |session, _| at(session));
    fixture.press(cx, mod_key!("r"));
    fixture.until(cx, "another answer", |session| {
        !session.is_answering() && at(session).is_some_and(|at| Some(at) > before)
    });

    // Escape puts back what was typed before.
    fixture.click(cx, "edit");
    fixture.press(cx, "escape");
    fixture.ask(cx, "next");
    fixture.answered(cx, 4);
    session.read_with(cx, |session, _| assert_eq!(texts(session)[2], "next"));
}

#[gpui_kit::test]
fn failures_say_what_to_do(cx: &mut TestAppContext) {
    let fixture = open(cx);
    fixture.ask(cx, "fail now");
    fixture.until(cx, "the failure", |session| {
        matches!(session.tail(), Tail::Failed(_))
    });
    let session = fixture.session(cx);
    session.read_with(cx, |session, _| {
        let Tail::Failed(failure) = session.tail() else {
            panic!("no failure");
        };
        assert!(failure.title.contains("failed"), "{failure:?}");
        assert!(failure.text.contains("/login"), "{failure:?}");
    });

    // A provider without a key leads to the place for the key.
    session.update(cx, |session, cx| {
        session.choose("openai".into(), None, cx);
        session.retry(cx);
    });
    session.read_with(cx, |session, _| {
        let Tail::Failed(failure) = session.tail() else {
            panic!("no failure");
        };
        assert_eq!(failure.title, "OpenAI API needs an API key");
    });
    fixture.click(cx, "fix-provider");
    fixture.hub.read_with(cx, |hub, _| {
        assert_eq!(hub.place(), &Place::Providers(Some("openai".into())));
    });
    assert!(fixture.shows(cx, "field-key"));
    fixture.act(cx, |window, cx| {
        window.click("field-key", cx);
        window.input("sk-secret-1234", cx);
        window.press("enter", cx);
    });
    settle(cx, "saving the key", |cx| {
        fixture.hub.read_with(cx, |hub, _| {
            let openai = hub.provider("openai").unwrap();
            openai.has_key && openai.is_ready()
        })
    });
    // It is in the file for keys, and nowhere in the settings or on the screen.
    let services = &fixture.app.services;
    let key = services.ai.registry().unwrap().secrets().find("openai", "");
    assert_eq!(key.unwrap().unwrap().0.expose(), "sk-secret-1234");
    assert!(fixture.shows(cx, "replace-key"));
    assert!(!fixture.shows(cx, "field-key"));
    fixture.act(cx, |window, _| {
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().all(|text| !text.text().contains("sk-secret")));
    });
    fixture.click(cx, "remove-key");
    settle(cx, "removing the key", |cx| {
        fixture
            .hub
            .read_with(cx, |hub, _| !hub.provider("openai").unwrap().has_key)
    });
}

#[gpui_kit::test]
fn providers_are_added_changed_tested_and_removed(cx: &mut TestAppContext) {
    let fixture = open(cx);
    fixture.click(cx, "ai-providers-button");
    assert!(fixture.shows(cx, "ai-providers"));
    fixture.hub.update(cx, |hub, cx| {
        hub.go(Place::Providers(Some("claude".into())), cx);
    });
    cx.run_until_parked();
    let settings = || fixture.app.services.settings.get::<AiSettings>();
    fixture.act(cx, |window, cx| {
        window.click("field-Extra arguments", cx);
        window.input("--effort 'very low'", cx);
        window.press("enter", cx);
    });
    let claude = settings().provider("claude").unwrap().clone();
    let deck_ai::BackendConfig::Harness(own) = &claude.backend else {
        panic!("{claude:?}");
    };
    assert_eq!(own.extra_args, ["--effort", "very low"]);

    fixture.click(cx, "test-provider");
    settle(cx, "the test", |cx| {
        let mut done = false;
        fixture.act(cx, |window, _| {
            done = window.try_find("test-worked").is_some()
        });
        done
    });

    fixture.hub.update(cx, |hub, cx| hub.go(Place::Chat, cx));
    fixture.click(cx, "ai-providers-button");
    fixture.click(cx, "add-endpoint");
    assert!(settings().provider("endpoint").is_some());
    // The name is selected, so typing replaces it.
    fixture.act(cx, |window, cx| {
        window.input("Work", cx);
        window.press("enter", cx);
        window.click("field-Address", cx);
        window.input("llm.example.com", cx);
        window.press("enter", cx);
    });
    assert!(fixture.shows(cx, "error"), "an address needs a scheme");
    fixture.act(cx, |window, cx| {
        window.press(mod_key!("a"), cx);
        window.input("http://127.0.0.1:9/v1/", cx);
        window.press("enter", cx);
    });
    let work = settings().provider("endpoint").unwrap().clone();
    assert_eq!(work.title(), "Work");
    assert!(matches!(
        &work.backend,
        deck_ai::BackendConfig::OpenAi(own) if own.base_url == "http://127.0.0.1:9/v1"
    ));

    fixture.click(cx, "remove-provider");
    fixture.click(cx, "ok");
    settle(cx, "removing", |_| {
        settings().provider("endpoint").is_none()
    });
    fixture.press(cx, "escape");
    assert!(!fixture.shows(cx, "ai-providers"));
}

#[gpui_kit::test]
fn the_provider_and_the_model_belong_to_the_conversation(cx: &mut TestAppContext) {
    let fixture = open(cx);
    fixture.ask(cx, "hello");
    fixture.answered(cx, 2);
    fixture.click(cx, "ai-model");
    settle(cx, "the models", |cx| {
        fixture.hub.read_with(cx, |hub, _| {
            matches!(
                hub.models("claude"),
                Some(rizzy_deck::pages::ai::hub::Models::Ready(models)) if !models.is_empty()
            )
        })
    });
    // One that no list has.
    fixture.write(cx, "opus-next");
    fixture.press(cx, "enter");
    let session = fixture.session(cx);
    let model = |cx: &TestAppContext| {
        session.read_with(cx, |session, _| session.conversation().model.clone())
    };
    assert_eq!(model(cx).as_deref(), Some("opus-next"));

    // Another provider has other models.
    fixture
        .app
        .services
        .settings
        .update(|settings: &mut AiSettings| {
            let mut other = settings.provider("claude").unwrap().clone();
            other.id = "claude-2".into();
            other.name = "Second Claude".into();
            settings.providers.push(other);
        })
        .unwrap();
    settle(cx, "the second provider", |cx| {
        fixture.hub.read_with(cx, |hub, _| {
            hub.provider("claude-2").is_some_and(|p| p.is_ready())
        })
    });
    fixture.click(cx, "ai-provider");
    fixture.write(cx, "second");
    fixture.press(cx, "enter");
    assert_eq!(model(cx), None);
    let id = session.read_with(cx, |session, _| session.id().clone());
    let store = fixture.app.services.ai.conversations().clone();
    settle(cx, "saving the choice", |_| {
        store.load(&id).unwrap().provider.as_deref() == Some("claude-2")
    });

    // Escape closes the list and nothing else.
    fixture.click(cx, "ai-provider");
    assert!(fixture.shows(cx, "ai-picker"));
    fixture.press(cx, "escape");
    assert!(!fixture.shows(cx, "ai-picker"));
}

#[gpui_kit::test]
fn conversations_are_found_renamed_and_deleted(cx: &mut TestAppContext) {
    let fixture = open(cx);
    for text in ["apples", "pears"] {
        fixture.press(cx, mod_key!("n"));
        fixture.ask(cx, text);
        fixture.answered(cx, 2);
    }
    settle(cx, "saving", |cx| {
        fixture.hub.read_with(cx, |hub, _| {
            hub.list().len() == 2 && hub.list().iter().all(|known| known.messages == 2)
        })
    });
    let title = |cx: &TestAppContext| {
        fixture
            .session(cx)
            .read_with(cx, |session, _| session.conversation().title.clone())
    };
    fixture.press(cx, mod_key!("f"));
    fixture.write(cx, "app");
    fixture.press(cx, "enter");
    fixture.until(cx, "reading", |session| !session.is_loading());
    assert_eq!(title(cx), "apples");
    // Enter went to the question.
    fixture.write(cx, "draft");
    fixture
        .session(cx)
        .read_with(cx, |session, _| assert_eq!(session.draft(), "draft"));

    fixture.press(cx, mod_key!("f"));
    fixture.press(cx, "escape");
    fixture.act(cx, |window, cx| window.click("ai-list", cx));
    fixture.press(cx, "f2");
    fixture.act(cx, |window, cx| {
        window.input("Fruit", cx);
        window.press("enter", cx);
    });
    assert_eq!(title(cx), "Fruit");
    // Enter is on Cancel, so that it takes intent to delete.
    fixture.press(cx, "delete");
    fixture.click(cx, "ok");
    settle(cx, "deleting", |cx| {
        fixture.hub.read_with(cx, |hub, _| hub.list().len() == 1)
    });
    let store = fixture.app.services.ai.conversations().clone();
    settle(cx, "deleting the file", |_| {
        store.list().unwrap().len() == 1
    });
    fixture
        .session(cx)
        .read_with(cx, |session, _| assert!(session.is_blank()));
}

#[gpui_kit::test]
fn commands_and_waiting_prompts_reach_the_page(cx: &mut TestAppContext) {
    let fixture = open(cx);
    let services = fixture.app.services.clone();
    let invoke = |command: &str, args: deck_core::serde_json::Value| {
        services
            .commands
            .invoke(&Invocation::with_args(command, args))
    };
    invoke(
        "ai.ask",
        deck_core::serde_json::json!({"prompt": "from a macro"}),
    )
    .unwrap();
    fixture.answered(cx, 2);
    let first = fixture.session(cx);
    first.read_with(cx, |session, _| {
        assert_eq!(texts(session)[1], "You asked: from a macro");
    });
    assert!(invoke("ai.ask", deck_core::serde_json::json!({"text": 1})).is_err());

    invoke("ai.new_chat", deck_core::serde_json::Value::Null).unwrap();
    settle(cx, "a new chat", |cx| fixture.session(cx) != first);
    services.ai.ask(Prompt {
        text: "not yet".into(),
        submit: false,
    });
    settle(cx, "the text in the field", |cx| {
        fixture
            .session(cx)
            .read_with(cx, |session, _| session.draft() == "not yet")
    });
    fixture.press(cx, "enter");
    fixture.answered(cx, 2);

    invoke("ai.providers", deck_core::serde_json::Value::Null).unwrap();
    settle(cx, "the providers", |cx| {
        fixture
            .hub
            .read_with(cx, |hub, _| *hub.place() != Place::Chat)
    });
    invoke("ai.focus", deck_core::serde_json::Value::Null).unwrap();
    settle(cx, "the question", |cx| {
        fixture
            .hub
            .read_with(cx, |hub, _| *hub.place() == Place::Chat)
    });
    fixture.write(cx, "typed");
    fixture
        .session(cx)
        .read_with(cx, |session, _| assert_eq!(session.draft(), "typed"));
}

#[gpui_kit::test]
fn a_long_answer_costs_only_what_is_in_sight(cx: &mut TestAppContext) {
    let fixture = open(cx);
    // A conversation of 400 turns with some length to each.
    let mut long = Conversation::new();
    let paragraph = "Some **text** with `code` in it, and more words than fit one line. ".repeat(6);
    for index in 0..200 {
        long.push_user(format!("Question {index}"));
        long.push(Turn::new(Message::assistant(paragraph.clone())));
    }
    fixture.app.services.ai.conversations().save(&long).unwrap();
    fixture.hub.update(cx, |hub, cx| hub.open(&long.id, cx));
    fixture.until(cx, "reading", |session| !session.is_loading());
    fixture.ask(cx, "a long one");
    fixture.until(cx, "the first words", |s| s.live_text().is_some());

    let thread = fixture
        .page
        .read_with(cx, |page, _| page.thread_view().clone());
    let before = thread.read_with(cx, |thread, _| thread.rows_built());
    let (mut frames, mut total, mut slowest) = (0, Duration::ZERO, Duration::ZERO);
    let (hub, window) = (fixture.hub.clone(), fixture.window);
    settle(cx, "the long answer", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        let begin = Instant::now();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        slowest = slowest.max(begin.elapsed());
        total += begin.elapsed();
        frames += 1;
        hub.read_with(cx, |hub, cx| !hub.current().read(cx).is_answering())
    });
    let built = thread.read_with(cx, |thread, _| thread.rows_built()) - before;
    let length = fixture.session(cx).read_with(cx, |session, _| {
        assert_eq!(session.turns().len(), 402);
        session.turns()[401].message.content.len()
    });
    println!(
        "{length} bytes in 350 pieces after 401 turns: {frames} frames, {built} rows built, \
         {:?} per frame, {slowest:?} for the slowest",
        total / frames
    );
    // The end stays in sight.
    assert!(!thread.read_with(cx, |thread, cx| thread.is_scrolled_up(cx)));
    assert!(frames > 20, "it did not stream: {frames}");
    // A frame costs the rows on the screen and next to it, not the 402 of the thread.
    assert!(
        built <= frames as usize * 12,
        "{built} rows in {frames} frames"
    );
}

/// The last words and the end of the answer arrive together.
#[gpui_kit::test]
fn the_last_words_are_shown(cx: &mut TestAppContext) {
    let fixture = open(cx);
    fixture.ask(cx, "slow");
    fixture.until(cx, "the first words", |s| s.live_text().is_some());
    fixture.answered(cx, 2);
    let thread = fixture
        .page
        .read_with(cx, |page, _| page.thread_view().clone());
    settle(cx, "the whole answer", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let shown = thread.read_with(cx, |thread, cx| thread.shown_text(1, cx));
        shown.is_some_and(|shown| shown.trim() == "The beginning, and the end.")
    });
}

#[gpui_kit::test]
fn a_problem_of_the_service_is_shown(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = Backends {
        ai: Some(Arc::new(|| {
            Err(
                ServiceError::unavailable(ServiceId::Ai, "The key store is locked.")
                    .with_fix("Unlock it and start again."),
            )
        })),
        ..app.backends()
    };
    app.run(backends).unwrap();
    app.install(cx);
    let (_, window) = app.open_page::<AiPage>(cx);
    let hub = cx.update(|cx| hub(cx));
    settle(cx, "the problem", |cx| {
        hub.read_with(cx, |hub, _| hub.problem().is_some())
    });
    let (problem, fix) = hub.read_with(cx, |hub, _| hub.problem().unwrap());
    assert!(problem.contains("key store is locked"), "{problem}");
    assert_eq!(fix, "Unlock it and start again.");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.input("anyone?", cx);
        window.press("enter", cx);
    })
    .unwrap();
    hub.read_with(cx, |hub, cx| assert!(hub.current().read(cx).is_blank()));
}

#[gpui_kit::test]
fn an_unfinished_answer_survives_quitting(cx: &mut TestAppContext) {
    let fixture = open(cx);
    fixture.ask(cx, "please wait");
    fixture.until(cx, "the first words", |s| s.live_text().is_some());
    let id = fixture
        .session(cx)
        .read_with(cx, |session, _| session.id().clone());
    cx.quit();
    let saved = fixture.app.services.ai.conversations().load(&id).unwrap();
    assert_eq!(saved.turns.len(), 2);
    assert_eq!(saved.turns[1].message.role, Role::Assistant);
    assert_eq!(saved.turns[1].message.content, "This is the start of a");
}

#[gpui_kit::test]
fn the_palette_answers_and_the_page_goes_on(cx: &mut TestAppContext) {
    let mut fixture = open(cx);
    let mut palette = None;
    let window: AnyWindowHandle = {
        let palette = &mut palette;
        cx.add_window(|window, cx| {
            let view = cx.new(|cx| PaletteView::new(window, cx));
            *palette = Some(view.clone());
            Root::new(view, window, cx)
        })
        .into()
    };
    let palette = palette.unwrap();
    let page = std::mem::replace(&mut fixture.window, window);
    fixture.act(cx, |window, cx| {
        palette.update(cx, |palette, cx| {
            palette.focus(window, cx);
            palette.set_query("@ why is the sky blue", window, cx);
        });
    });
    let asked = |cx: &TestAppContext| {
        palette.read_with(cx, |palette, _| {
            palette.selected_row().map(|row| row.id.to_string())
        })
    };
    settle(cx, "the row to ask", |cx| {
        asked(cx).as_deref() == Some("ai:ask")
    });
    fixture.press(cx, "enter");
    let store = fixture.app.services.ai.conversations().clone();
    let shown = |cx: &mut TestAppContext, id: &'static str| {
        let mut shown = false;
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            shown = window.try_find(id).is_some();
        })
        .unwrap();
        shown
    };
    settle(cx, "the answer view", |cx| shown(cx, "answer-retry"));
    fixture.press(cx, mod_key!("shift-c"));
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        copied.as_deref(),
        Some("You asked: why is the sky blue"),
        "the answer is copied"
    );

    // The same question to another provider.
    fixture
        .app
        .services
        .settings
        .update(|settings: &mut AiSettings| {
            let mut other = settings.provider("claude").unwrap().clone();
            other.id = "claude-2".into();
            other.name = "Second Claude".into();
            settings.providers.push(other);
        })
        .unwrap();
    settle(cx, "the second provider", |cx| {
        fixture.hub.read_with(cx, |hub, _| {
            hub.provider("claude-2").is_some_and(|p| p.is_ready())
        })
    });
    fixture.press(cx, mod_key!("shift-r"));
    assert!(fixture.shows(cx, "ai-picker"));
    fixture.write(cx, "second");
    fixture.press(cx, "enter");
    settle(cx, "the second answer", |cx| {
        shown(cx, "answer-retry");
        let list = store.list().unwrap_or_default();
        list.first().is_some_and(|entry| {
            let conversation = store.load(&entry.id).unwrap();
            conversation.provider.as_deref() == Some("claude-2") && conversation.turns.len() == 2
        })
    });

    // The page takes the conversation over, and the next question belongs to it.
    settle(cx, "the end of the answer", |cx| shown(cx, "answer-retry"));
    fixture.press(cx, "enter");
    let session = fixture.session(cx);
    session.read_with(cx, |session, _| {
        assert_eq!(
            texts(session),
            ["why is the sky blue", "You asked: why is the sky blue"]
        );
    });
    fixture.window = page;
    fixture.act(cx, |window, cx| {
        let hub = hub(cx);
        hub.update(cx, |hub, cx| hub.want_focus(cx));
        window.render_frame(cx);
    });
    fixture.ask(cx, "and at night?");
    fixture.answered(cx, 4);
    assert_eq!(fixture.session(cx), session);
}

#[gpui_kit::test]
fn leaving_the_palette_stops_its_answer(cx: &mut TestAppContext) {
    let mut fixture = open(cx);
    let mut outcome = None;
    fixture.act(cx, |window, cx| {
        let answer = rizzy_deck::pages::ai::answer::ask(
            Prompt {
                text: "please wait".into(),
                submit: true,
            },
            window,
            cx,
        );
        outcome = Some(answer);
    });
    let Some(Outcome::Push(view)) = outcome else {
        panic!("an answer has a view");
    };
    assert_eq!(view.title, "please wait");
    let store = fixture.app.services.ai.conversations().clone();
    fixture.window = cx
        .add_window(|window, cx| Root::new(view.view, window, cx))
        .into();
    let window = fixture.window;
    // Its first words need a moment, and nothing outside of the view tells that they are there.
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(20));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    settle(cx, "what there was of it", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        store
            .list()
            .unwrap_or_default()
            .iter()
            .any(|entry| store.load(&entry.id).is_ok_and(|it| it.turns.len() == 2))
    });
}
