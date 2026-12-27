use super::*;
use crate::services::headless::{FakeEditor, Headless};
use crate::services::state::lock;
use crate::services::{Backends, ServiceError, ServiceId};
use deck_clipboard::content::{HTML, URIS};
use deck_input::SimulatedEvent;
use deck_layout::testing::{ru, us};

/// The application with somebody's editor in front.
struct Test {
    app: Headless,
    editor: FakeEditor,
    _folder: tempfile::TempDir,
}

fn mine() -> Content {
    Content::text("mine").with(HTML, *b"<b>mine</b>")
}

fn start_with(change: impl FnOnce(&Headless, Backends) -> Backends) -> Test {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    app.layouts.set_up(vec![us(), ru()]);
    app.desktop.focus_app("org.kde.kate");
    let backends = Backends {
        windows: Some(app.desktop.opener()),
        ..app.backends()
    };
    let backends = change(&app, backends);
    app.run(backends).unwrap();
    app.services.input.wait_for_window(Duration::from_secs(10));
    app.clipboard.copy(mine());
    app.requests.try_iter().for_each(drop);
    Test {
        editor: FakeEditor::open(&app.typed, &app.clipboard),
        app,
        _folder: folder,
    }
}

fn start() -> Test {
    start_with(|_, backends| backends)
}

impl Test {
    fn courier(&self) -> Courier {
        Courier::new(&self.app.services)
    }

    /// Presses the shortcut. Returns the title of the notice and what the palette is to ask.
    fn fix(&self) -> (Option<String>, Option<TextToFix>) {
        let fixing = self.app.services.layouts.begin().unwrap();
        self.courier().fix_selection(fixing);
        self.outcome()
    }

    fn outcome(&self) -> (Option<String>, Option<TextToFix>) {
        let (mut title, mut asked) = (None, None);
        for request in self.app.requests.try_iter() {
            match request {
                Request::Notify(notice) => {
                    let all = format!("{} {}", notice.title, notice.body);
                    assert!(!all.contains("ghb") && !all.contains("при"), "{all}");
                    title = Some(notice.title);
                }
                Request::FixText(text) => asked = Some(text),
                _ => {}
            }
        }
        (title, asked)
    }

    fn set(&self, change: impl FnOnce(&mut LayoutSettings)) {
        (self.app.services.settings)
            .update::<LayoutSettings>(change)
            .unwrap();
    }

    /// Waits until the services know which window has the keyboard.
    fn focus(&self, app: &str) {
        self.app.desktop.focus_app(app);
        self.until(|| {
            let window = self.app.services.input.focused_window().unwrap();
            window.is_some_and(|window| window.app_id == app)
        });
    }

    fn until(&self, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Nothing was pasted or switched, the clipboard is as it was, and the history knows of nothing.
    #[track_caller]
    fn is_untouched(&self) {
        assert_eq!(self.editor.pasted(), [""; 0]);
        self.is_clean();
        assert!(self.app.layouts.switches().is_empty());
    }

    #[track_caller]
    fn is_clean(&self) {
        assert_eq!(self.app.clipboard.paste(), mine());
        let engine = self.app.services.clipboard.engine().unwrap();
        let entries = engine.snapshot().entries;
        let texts: Vec<_> = entries.iter().map(|entry| &*entry.text).collect();
        assert_eq!(texts, ["mine"]);
    }
}

#[test]
fn a_selection_is_replaced_and_the_layout_switched() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.editor.pasted(), ["привет мир"]);
    assert_eq!(test.app.layouts.switches(), [1]);
    test.is_clean();
    assert!(test.app.clipboard.puts()[0].passing);
    // The next one, now that the other layout is active.
    test.editor.select("руддщ цщкдв");
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.editor.pasted()[1], "hello world");
    assert_eq!(test.app.layouts.switches(), [1, 0]);
    test.is_clean();
}

/// The two examples that the user gave, on a system with English, Russian and Dutch dates.
#[test]
fn dutch_that_was_typed_in_russian_goes_to_the_layout_for_it() {
    let test = start();
    test.set(|it| it.languages = vec!["us: en, nl".into()]);
    test.app.services.layouts.switch_to(&ru().id).unwrap();
    test.editor.select("рфддщ цукудв!");
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.editor.pasted(), ["hallo wereld!"]);
    assert_eq!(test.app.layouts.switches(), [1, 0]);
}

#[test]
fn the_layout_stays_if_the_user_wants_that() {
    let test = start();
    test.set(|it| it.switch_after = false);
    test.editor.select("ghbdtn vbh");
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.editor.pasted(), ["привет мир"]);
    assert!(test.app.layouts.switches().is_empty());
}

#[test]
fn a_layout_that_is_not_switched_is_told() {
    let test = start();
    test.app.layouts.refuse_switch(true);
    test.editor.select("ghbdtn vbh");
    let title = test.fix().0.unwrap();
    assert!(
        title.starts_with("The text is fixed, but the keyboard layout is still"),
        "{title}"
    );
    assert_eq!(test.editor.pasted(), ["привет мир"]);
    test.is_clean();
}

#[test]
fn without_a_selection_the_old_clipboard_is_never_fixed() {
    let test = start();
    test.app.clipboard.copy(Content::text("ghbdtn vbh"));
    assert_eq!(test.fix(), (Some("Nothing is selected".into()), None));
    assert_eq!(test.editor.copies(), 1);
    assert_eq!(test.editor.pasted(), [""; 0]);
    assert_eq!(test.app.clipboard.paste(), Content::text("ghbdtn vbh"));
    assert!(test.app.clipboard.puts().is_empty());
}

#[test]
fn what_is_no_text_counts_as_nothing() {
    let test = start();
    let files = Content::text("/home/you/ghbdtn").with(URIS, *b"file:///home/you/ghbdtn\r\n");
    let picture = Content::new().with("image/png", [1, 2, 3]);
    // Editors copy the whole line where nothing is selected.
    let lines = ["ghbdtn vbh\n", "ghbdtn vbh\r\n", "\n"].map(Content::text);
    for content in lines.into_iter().chain([files, picture]) {
        test.editor.select_content(content);
        assert_eq!(test.fix(), (Some("Nothing is selected".into()), None));
        test.is_untouched();
    }
    // On Linux it can be told that a line is selected.
    if test.app.services.clipboard.backend().unwrap().has_primary() {
        test.app.clipboard.select(Some("ghbdtn vbh\n"));
        test.editor.select("ghbdtn vbh\n");
        assert_eq!(test.fix(), (None, None));
        assert_eq!(test.editor.pasted(), ["привет мир\n"]);
    }
    let pasted = test.editor.pasted().len();
    // Several lines are a selection.
    test.editor.select("ghbdtn\nvbh\n");
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.editor.pasted()[pasted..], ["привет\nмир\n"]);
}

#[test]
fn a_text_that_cannot_be_fixed_is_left_alone() {
    let test = start();
    test.editor.select("123");
    assert_eq!(test.fix(), (Some("Nothing to fix".into()), None));
    test.is_untouched();
    test.editor.select(&"ghbdtn ".repeat(MAX_CHARS / 7 + 1));
    assert_eq!(test.fix(), (Some("The text is too long".into()), None));
    test.is_untouched();
    test.app.layouts.set_up(vec![us()]);
    let copies = test.editor.copies();
    let title = test.fix().0;
    assert_eq!(title.unwrap(), "Only one keyboard layout is set up");
    assert_eq!(test.editor.copies(), copies);
}

#[test]
fn a_secret_is_not_read() {
    let test = start();
    test.editor.keep_secret();
    test.editor.select("ghbdtn vbh");
    assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    test.is_untouched();
}

#[test]
fn nothing_is_pressed_in_apps_to_leave_alone() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    let clipboard = |list: &[&str]| {
        let list = list.iter().map(|name| (*name).to_owned()).collect();
        let settings = &test.app.services.settings;
        settings
            .update::<ClipboardSettings>(|it| it.ignored_apps = list)
            .unwrap();
    };
    clipboard(&["Signal"]);
    for app in [
        "org.keepassxc.KeePassXC",
        "steam_app_620",
        "org.signal.Signal",
    ] {
        if app.starts_with("steam") && !cfg!(target_os = "linux") {
            continue;
        }
        test.focus(app);
        assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    }
    test.set(|it| it.ignored_apps = vec!["kate".into()]);
    test.focus("org.kde.kate");
    assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    assert_eq!(test.app.typed.events(), []);
    test.is_untouched();
}

#[test]
fn a_full_screen_window_gets_neither_keys_nor_a_notice() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    let window = |fullscreen| FocusedWindow {
        app_id: "a.game".into(),
        fullscreen: Some(fullscreen),
        ..FocusedWindow::default()
    };
    let focus = |fullscreen| {
        test.app.desktop.focus(Some(window(fullscreen)));
        test.until(|| {
            let now = test.app.services.input.focused_window().unwrap();
            now == Some(window(fullscreen))
        });
    };
    focus(true);
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.app.typed.events(), []);
    test.is_untouched();
    test.set(|it| it.skip_fullscreen = false);
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.editor.pasted(), ["привет мир"]);
}

#[test]
fn a_window_without_a_name_is_left_alone() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    for window in [None, Some(FocusedWindow::default())] {
        test.app.desktop.focus(window.clone());
        test.until(|| test.app.services.input.focused_window().unwrap() == window);
        assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    }
    assert_eq!(test.app.typed.events(), []);

    let blind = start_with(|_, backends| Backends {
        windows: None,
        ..backends
    });
    assert_eq!(blind.fix(), (Some("Nothing was changed".into()), None));
    assert_eq!(blind.app.typed.events(), []);
}

#[test]
fn a_clipboard_that_cannot_be_brought_back_is_not_touched() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    test.app.clipboard.hold_back(&["application/x-a-table"]);
    assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    assert_eq!(test.app.typed.events(), []);
    test.is_untouched();
}

#[test]
fn it_waits_until_the_modifiers_are_let_go() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    *lock(&test.app.held) = Some(Modifiers::META);
    std::thread::scope(|scope| {
        let fix = scope.spawn(|| test.fix());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(test.app.typed.events(), []);
        *lock(&test.app.held) = Some(Modifiers::NONE);
        assert_eq!(fix.join().unwrap(), (None, None));
    });
    assert_eq!(test.editor.pasted(), ["привет мир"]);

    *lock(&test.app.held) = Some(Modifiers::CTRL);
    let pressed = test.app.typed.events().len();
    assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    assert_eq!(test.app.typed.events().len(), pressed);

    // A desktop that does not tell.
    *lock(&test.app.held) = None;
    test.editor.select("ghbdtn vbh");
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.editor.pasted().len(), 2);
}

#[test]
fn keys_that_are_refused_leave_everything_as_it_was() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    for key in [Key::C, Key::V] {
        test.app.typed.fail_on(Some(SimulatedEvent::Key(key, true)));
        assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
        test.is_untouched();
    }
    let refuse = || Err(ServiceError::unavailable(ServiceId::Input, "no permission"));
    let test = start_with(|_, backends| Backends {
        input: Some(std::sync::Arc::new(refuse)),
        ..backends
    });
    assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    test.is_untouched();
}

#[test]
fn nothing_is_pasted_into_another_window() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    // The user changes to it while the text is copied.
    let desktop = test.app.desktop.clone();
    (test.app.clipboard).read_late(move || desktop.focus_app("firefox"));
    assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    test.is_untouched();
}

#[test]
fn what_the_user_copies_meanwhile_stays() {
    let test = start();
    test.editor.select("ghbdtn vbh");
    let clipboard = test.app.clipboard.clone();
    test.editor.before_paste(move || {
        // It reads first what it pastes.
        clipboard.paste();
        clipboard.copy(Content::text("newer"));
    });
    test.fix();
    assert_eq!(test.app.clipboard.paste(), Content::text("newer"));
}

#[test]
fn an_empty_clipboard_is_empty_again() {
    let test = start();
    test.app.clipboard.copy(Content::new());
    test.editor.select("ghbdtn vbh");
    assert_eq!(test.fix(), (None, None));
    assert_eq!(test.editor.pasted(), ["привет мир"]);
    assert!(test.app.clipboard.paste().is_empty());
}

#[test]
fn what_is_not_clear_is_asked_and_then_pasted_over_the_selection() {
    let test = start();
    for text in ["hello world", "ghbdtn2"] {
        test.editor.select(text);
        let (notice, asked) = test.fix();
        assert_eq!(notice, None);
        assert_eq!(asked.unwrap().text, text);
        test.is_untouched();
    }
    test.editor.select("ghbdtn2");
    let Origin::Selection(selection) = test.fix().1.unwrap().origin else {
        panic!("it is selected");
    };
    let fixed = |text: &str| FixedText {
        text: text.to_owned(),
        layout: Some(ru().id),
    };
    test.courier().replace(&selection, fixed("привет2"));
    assert_eq!(test.outcome(), (None, None));
    assert_eq!(test.editor.pasted(), ["привет2"]);
    assert_eq!(test.app.layouts.switches(), [1]);
    test.is_clean();

    // Now it is gone, then it is another one, and then the window is.
    let copied = |case: &str| {
        test.courier().replace(&selection, fixed("привет2"));
        assert_eq!(test.outcome(), (Some(COPIED.into()), None), "{case}");
        assert_eq!(test.app.clipboard.paste(), Content::text("привет2"));
        assert_eq!(test.editor.pasted().len(), 1, "{case}");
        assert_eq!(test.app.layouts.switches(), [1], "{case}");
        test.app.clipboard.copy(mine());
    };
    copied("gone");
    test.editor.select("ghbdtn3");
    copied("another");
    test.editor.select("ghbdtn2");
    test.focus("firefox");
    copied("another window");
    test.focus("org.kde.kate");
    *lock(&test.app.held) = Some(Modifiers::SHIFT);
    copied("a key is held");
    *lock(&test.app.held) = Some(Modifiers::NONE);

    // Copying would lose this one.
    test.app.clipboard.hold_back(&["application/x-a-table"]);
    test.courier().replace(&selection, fixed("привет2"));
    assert_eq!(test.outcome().0.unwrap(), "Nothing was changed");
    assert_eq!(test.app.clipboard.paste(), mine());
}

#[test]
#[cfg(target_os = "linux")]
fn in_a_terminal_the_selection_is_read_and_nothing_is_pressed() {
    let test = start();
    test.focus("org.kde.konsole");
    assert_eq!(test.fix(), (Some("Nothing is selected".into()), None));
    test.app.clipboard.select(Some("ghbdtn vbh"));
    let (notice, asked) = test.fix();
    assert_eq!(notice, None);
    let asked = asked.unwrap();
    assert!(asked.text == "ghbdtn vbh" && asked.origin == Origin::Terminal);
    test.app.clipboard.select(Some("123"));
    assert_eq!(test.fix(), (Some("Nothing to fix".into()), None));
    let secret = Content::text("ghbdtn");
    let primary = deck_clipboard::backend::Selection::Primary;
    (test.app.clipboard).copy_as(secret, true, None, primary);
    assert_eq!(test.fix(), (Some("Nothing was changed".into()), None));
    let long = "g".repeat(MAX_CHARS + 1);
    test.app.clipboard.select(Some(&long));
    assert_eq!(test.fix(), (Some("The text is too long".into()), None));
    assert_eq!(test.app.typed.events(), []);
    test.is_untouched();
}

#[test]
fn one_line_with_its_end() {
    for line in ["a\n", "a b\r\n", "\n"] {
        assert!(is_whole_line(line), "{line:?}");
    }
    for text in ["", "a", "a\nb", "a\nb\n", "\na\n"] {
        assert!(!is_whole_line(text), "{text:?}");
    }
}

#[test]
fn no_debug_output_has_the_text() {
    let text = TextToFix::from("ghbdtn".to_owned());
    assert!(!format!("{:?}", Request::FixText(text)).contains("ghbdtn"));
}

#[test]
fn every_refusal_says_something() {
    let all = [
        Refusal::NothingSelected,
        Refusal::WholeLine,
        Refusal::NothingToFix,
        Refusal::OneLayout,
        Refusal::KeysHeld,
        Refusal::Moved,
        Refusal::NotWhole,
        Refusal::LeftAlone,
        Refusal::UnknownWindow,
        Refusal::Terminal,
        Refusal::TooLong,
        Refusal::NoClipboard("no access".into()),
        Refusal::Failed("no permission".into()),
    ];
    for refusal in all {
        let notice = refusal.notice().unwrap();
        assert!(notice.body.ends_with('.'), "{notice:?}");
        assert_eq!(notice.tag, TAG);
    }
    assert_eq!(Refusal::FullScreen.notice(), None);
}
