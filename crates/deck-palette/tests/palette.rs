//! The palette as a UI drives it, without a desktop.

use deck_core::prelude::*;
use deck_core::settings::{Appearance, Theme};
use deck_palette::apps::{App, AppAction, Launch};
use deck_palette::browsers::{Browser, BrowserFamily, BrowserLaunch, URL};
use deck_palette::cache::Catalog;
use deck_palette::engines::SearchEngine;
use deck_palette::item::Section;
use deck_palette::open::{CommandLine, OpenError, Opener};
use deck_palette::providers::{CalcResult, Calculator, Fetch, FetchError};
use deck_palette::settings::{Alias, QuickLink};
use deck_palette::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_secs(20);

#[derive(Default)]
struct FakeOpener(Mutex<Vec<String>>);

impl FakeOpener {
    fn note(&self, what: String) -> Result<(), OpenError> {
        self.0.lock().unwrap().push(what);
        Ok(())
    }
}

impl Opener for FakeOpener {
    fn open_url(&self, url: &str) -> Result<(), OpenError> {
        self.note(format!("url {url}"))
    }
    fn open_path(&self, path: &Path) -> Result<(), OpenError> {
        self.note(format!("path {}", path.display()))
    }
    fn reveal_path(&self, path: &Path) -> Result<(), OpenError> {
        self.note(format!("reveal {}", path.display()))
    }
    fn run(&self, line: &CommandLine) -> Result<(), OpenError> {
        self.note(format!("run {} {}", line.program, line.args.join(" ")))
    }
}

struct Sums;

impl Calculator for Sums {
    fn evaluate(&self, text: &str) -> Option<CalcResult> {
        let sum = text
            .split('+')
            .map(|part| part.trim().parse::<i64>().ok())
            .sum::<Option<i64>>()?;
        Some(CalcResult {
            display: sum.to_string(),
            copy: sum.to_string(),
            alternatives: vec![("Hexadecimal".into(), format!("{sum:#x}"))],
            ..CalcResult::default()
        })
    }
}

struct Suggest;

impl Fetch for Suggest {
    fn get(&self, _: &str) -> Result<String, FetchError> {
        Ok(r#"["x",["rust book","rust async"]]"#.into())
    }
}

fn app(id: &str, name: &str) -> App {
    App {
        id: id.into(),
        name: name.into(),
        description: String::new(),
        keywords: Vec::new(),
        icon: None,
        path: Some(format!("/apps/{id}").into()),
        launch: Launch::Command(CommandLine::new(id, [""; 0])),
        actions: Vec::new(),
    }
}

fn browser(id: &str, family: BrowserFamily, is_default: bool) -> Browser {
    Browser {
        id: id.into(),
        name: id.to_uppercase(),
        icon: None,
        family,
        launch: BrowserLaunch::Command(CommandLine::new(id, [URL])),
        is_default,
    }
}

struct Deck {
    palette: Palette,
    opener: Arc<FakeOpener>,
    settings: SettingsStore,
    commands: CommandRegistry,
    invoked: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

fn deck_with(change: impl FnOnce(&mut PaletteDeps)) -> Deck {
    let dir = tempfile::tempdir().unwrap();
    let settings = SettingsStore::in_memory();
    let commands = CommandRegistry::new();
    let invoked = Arc::new(AtomicUsize::new(0));
    let handler: CommandHandler = {
        let invoked = invoked.clone();
        Arc::new(move |_| {
            invoked.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    };
    commands.register(
        Command::new("recorder.toggle", "Toggle Recording")
            .with_category("Recorder")
            .with_keywords(["capture"])
            .with_shortcut("Ctrl+Shift+F9".parse().unwrap()),
        handler.clone(),
    );
    commands.register(
        Command::new("recorder.replay", "Save Replay").with_category("Recorder"),
        handler.clone(),
    );
    commands.register(
        Command::new("soundboard.play", "Play a Sound").with_needed_args(),
        handler.clone(),
    );
    commands.register(Command::new("soundboard.stop", "Stop All Sounds"), handler);
    let mut files = app("files", "Files");
    files.actions.push(AppAction {
        id: "new".into(),
        name: "New Window".into(),
        icon: None,
        launch: Launch::Command(CommandLine::new("files", ["--new"])),
    });
    let opener = Arc::new(FakeOpener::default());
    let mut deps = PaletteDeps {
        settings: settings.clone(),
        commands: commands.clone(),
        shortcut_of: None,
        calculator: Some(Arc::new(Sums)),
        fetch: Some(Arc::new(Suggest)),
        opener: opener.clone(),
        apps: Catalog::fixed(vec![files, app("firefox", "Firefox")]),
        browsers: Catalog::fixed(vec![
            browser("brave", BrowserFamily::Chromium, true),
            browser("firefox", BrowserFamily::Firefox, false),
        ]),
        usage_file: Some(dir.path().join("usage.json")),
        start: Start::default(),
        more_settings: Vec::new(),
    };
    change(&mut deps);
    Deck {
        palette: Palette::new(deps),
        opener,
        settings,
        commands,
        invoked,
        _dir: dir,
    }
}

fn deck() -> Deck {
    deck_with(|_| {})
}

impl Deck {
    fn set(&self, change: impl FnOnce(&mut PaletteSettings)) {
        self.settings.update(change).unwrap();
    }

    fn titles(&self, input: &str) -> Vec<String> {
        let items = self.palette.query(input).items;
        items.into_iter().map(|item| item.title).collect()
    }

    /// Queries, does what Enter does on the first row and returns what was opened.
    fn enter(&self, input: &str) -> String {
        let results = self.palette.query(input);
        self.choose(&results.items[0], &results.items[0].primary.action)
    }

    fn choose(&self, item: &Item, action: &Action) -> String {
        let performed = self.palette.choose(item, action).unwrap();
        assert_eq!(performed, Performed::Done);
        self.opener.0.lock().unwrap().pop().unwrap_or_default()
    }

    /// The last result of the current query, once nothing is pending.
    fn settled(&self, generation: u64) -> Results {
        let updates = self.palette.updates();
        loop {
            let results = updates.recv_timeout(SOON).unwrap();
            if results.generation == generation && !results.pending {
                return results;
            }
        }
    }
}

fn find<'a>(item: &'a Item, title: &str) -> &'a Action {
    let found = item.secondary.iter().find(|action| action.title == title);
    let titles: Vec<_> = item.secondary.iter().map(|a| &a.title).collect();
    &found
        .unwrap_or_else(|| panic!("{title} is not in {titles:?}"))
        .action
}

#[test]
fn commands_are_found_shown_and_run() {
    let deck = deck();
    let results = deck.palette.query("rec");
    let item = &results.items[0];
    assert_eq!(item.title, "Toggle Recording");
    assert_eq!(item.title_matches, vec![7..10]);
    let shortcut = "Ctrl+Shift+F9".parse().unwrap();
    assert_eq!(
        item.accessories,
        [
            Accessory::Text("Recorder".into()),
            Accessory::Shortcut(shortcut)
        ]
    );
    deck.choose(item, &item.primary.action);
    assert_eq!(deck.invoked.load(Ordering::SeqCst), 1);
    assert_eq!(deck.titles("capture")[0], "Toggle Recording");
    // Only commands.
    assert_eq!(deck.titles(">f"), Vec::<String>::new());
    assert_eq!(deck.titles("> stop"), ["Stop All Sounds"]);
    assert_eq!(deck.titles(">").len(), 3);
    // One that needs arguments would only fail from here.
    assert!(!deck.titles("> play").contains(&"Play a Sound".to_owned()));
    // Commands come and go.
    deck.commands.unregister("soundboard.stop");
    assert!(deck.titles("> stop").is_empty());
    let gone = Action::Invoke(Invocation::new("soundboard.stop"));
    assert!(matches!(
        deck.palette.perform(&gone),
        Err(PerformError::Command(CommandError::NotFound(_)))
    ));
}

#[test]
fn applications_are_launched() {
    let deck = deck();
    assert_eq!(deck.enter("fire"), "run firefox ");
    let results = deck.palette.query("files");
    let item = &results.items[0];
    assert_eq!(
        deck.choose(item, find(item, "New Window")),
        "run files --new"
    );
    let reveal = find(item, "Show in File Manager");
    assert_eq!(deck.choose(item, reveal), "reveal /apps/files");
    let gone = Action::LaunchApp {
        app: "gone".into(),
        action: None,
    };
    assert!(matches!(
        deck.palette.perform(&gone),
        Err(PerformError::Open(OpenError::UnknownApp(_)))
    ));
}

#[test]
fn used_rows_rise_and_are_recent() {
    let deck = deck();
    assert!(deck.palette.query("").items[0].section != Section::Recent);
    assert_eq!(deck.titles(">re")[0], "Save Replay");
    let toggle = deck.palette.query("toggle rec").items[0].clone();
    for _ in 0..4 {
        deck.palette.record_use(&toggle);
    }
    assert_eq!(deck.titles(">re")[0], "Toggle Recording");
    let empty = deck.palette.query("");
    assert_eq!(empty.items[0].title, "Toggle Recording");
    assert_eq!(empty.items[0].section, Section::Recent);
    let sections: Vec<_> = empty
        .sections()
        .map(|(s, items)| (s.title(), items.len()))
        .collect();
    assert_eq!(
        sections,
        [("Recent", 1), ("Commands", 2), ("Applications", 2)],
        "the example of a calculation is gone"
    );
    assert!(deck.palette.forget_use(&toggle.id));
    assert_eq!(deck.titles(">re")[0], "Save Replay");

    // Searches leave no trace.
    deck.enter("some private question");
    assert!(
        deck.palette
            .query("")
            .items
            .iter()
            .all(|i| i.section != Section::Recent)
    );
}

#[test]
fn an_exact_alias_is_first() {
    let deck = deck();
    deck.set(|settings| {
        settings.aliases = vec![Alias {
            alias: "fi".into(),
            item: "command:soundboard.stop".into(),
        }];
    });
    let first = deck.palette.query("fi").items[0].clone();
    assert_eq!(first.title, "Stop All Sounds");
    assert_eq!(first.accessories, [Accessory::Tag("fi".into())]);
    assert_eq!(deck.titles("fir")[0], "Firefox");

    // Even before a calculation or an address.
    deck.set(|settings| {
        settings.aliases = ["1+1", "x.org"]
            .map(|alias| Alias {
                alias: alias.into(),
                item: "command:soundboard.stop".into(),
            })
            .into();
    });
    for input in ["1+1", "x.org"] {
        assert_eq!(deck.titles(input)[0], "Stop All Sounds");
    }
}

#[test]
fn settings_are_flipped_chosen_or_opened() {
    let deck = deck();
    let item = deck.palette.query("close to tray").items[0].clone();
    assert_eq!(item.section, Section::Settings);
    assert_eq!(item.accessories, [Accessory::Text("On".into())]);
    assert_eq!(item.primary.title, "Turn Off");
    let done = deck.palette.choose(&item, &item.primary.action).unwrap();
    assert_eq!(done, Performed::Changed);
    assert!(
        !deck
            .settings
            .get::<deck_core::settings::General>()
            .close_to_tray
    );
    let again = deck.palette.refresh().unwrap();
    assert_eq!(again.items[0].primary.title, "Turn On");

    let theme = deck.palette.query("theme").items[0].clone();
    let open = Performed::PushView(View::Settings {
        focus: Some("appearance.theme".into()),
    });
    let done = deck.palette.perform(&theme.primary.action).unwrap();
    assert_eq!(done, open);
    let _ = deck.palette.perform(find(&theme, "Set to Light")).unwrap();
    assert_eq!(deck.settings.get::<Appearance>().theme, Theme::Light);
}

#[test]
fn calculations_are_on_top() {
    let deck = deck();
    let results = deck.palette.query("1 + 2");
    let item = &results.items[0];
    assert_eq!(
        (item.title.as_str(), &item.section),
        ("3", &Section::Answer)
    );
    assert_eq!(item.primary.action, Action::CopyText("3".into()));
    assert_eq!(
        *find(item, "Copy Calculation"),
        Action::CopyText("1 + 2 = 3".into())
    );
    assert_eq!(
        *find(item, "Copy Hexadecimal (0x3)"),
        Action::CopyText("0x3".into())
    );
    // Not for a mere number, unless it is asked for.
    assert_ne!(deck.palette.query("42").items[0].section, Section::Answer);
    let forced = deck.palette.query("=42").items;
    assert_eq!(forced.len(), 1);
    assert_eq!(
        *find(&forced[0], "Continue with Result"),
        Action::SetQuery("=42".into())
    );
    assert!(deck.titles("=hello").is_empty());
}

#[test]
fn any_text_can_be_searched_or_asked() {
    let deck = deck();
    let items = deck.palette.query("zzz qqq").items;
    let titles: Vec<_> = items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, ["Search Google for “zzz qqq”", "Ask AI"]);
    let google = "https://www.google.com/search?q=zzz%20qqq";
    assert_eq!(
        deck.choose(&items[0], &items[0].primary.action),
        format!("url {google}")
    );
    assert_eq!(
        deck.choose(&items[0], find(&items[0], "Open in FIREFOX")),
        format!("run firefox {google}")
    );
    assert_eq!(
        deck.choose(&items[0], find(&items[0], "Open in Incognito Window")),
        format!("run brave --incognito {google}")
    );
    assert_eq!(
        deck.choose(&items[0], find(&items[0], "Search Wikipedia")),
        "url https://en.wikipedia.org/w/index.php?search=zzz%20qqq"
    );
    let others = items[0]
        .secondary
        .iter()
        .filter(|a| a.title.starts_with("Search "));
    assert_eq!(others.count(), 16);
    let chat = |submit| View::AiChat {
        prompt: "zzz qqq".into(),
        submit,
    };
    assert_eq!(items[1].primary.action, Action::PushView(chat(true)));
    let asked = deck.palette.query("@zzz qqq").items;
    assert_eq!(asked.len(), 1);
    assert_eq!(
        *find(&asked[0], "Edit in Chat First"),
        Action::PushView(chat(false))
    );
}

#[test]
fn the_default_browser_and_engine_are_settings() {
    let deck = deck();
    deck.set(|settings| {
        settings.default_browser = "firefox".into();
        settings.engines = vec![SearchEngine::new("my", "Mine", "m", "https://my.org/%s")];
    });
    // The user's engine is offered, and valid, once the palette knows it.
    let mine = deck.palette.query("mine").items[0].clone();
    assert_eq!(mine.primary.action, Action::SetQuery("m ".into()));
    let done = deck
        .palette
        .perform(find(&mine, "Make Default Search Engine"));
    assert_eq!(done.unwrap(), Performed::Changed);
    assert_eq!(deck.enter("? a/b"), "run firefox https://my.org/a%2Fb");
    let first = deck
        .palette
        .query("x y z")
        .items
        .into_iter()
        .find(|i| i.id == "web:search");
    let private = find(first.as_ref().unwrap(), "Open in Private Window").clone();
    let _ = deck.palette.perform(&private).unwrap();
    assert_eq!(
        deck.opener.0.lock().unwrap().pop().unwrap(),
        "run firefox --private-window https://my.org/x%20y%20z"
    );
    // One that was removed gives way to the system's.
    deck.set(|settings| settings.default_browser = "gone".into());
    assert_eq!(deck.enter("m x"), "run brave https://my.org/x");
    let gone = Action::OpenUrl {
        url: "https://x.org".into(),
        browser: Some("gone".into()),
        private: false,
    };
    assert!(matches!(
        deck.palette.perform(&gone),
        Err(PerformError::Open(OpenError::UnknownBrowser(_)))
    ));
}

#[test]
fn a_new_engine_is_valid_whatever_the_browser_scan_does() {
    let scans = Arc::new(AtomicUsize::new(0));
    let deck = deck_with(|deps| {
        deps.browsers = Catalog::new(None, move || {
            // Every scan finds something else.
            let id = format!("browser{}", scans.fetch_add(1, Ordering::SeqCst));
            vec![browser(&id, BrowserFamily::Firefox, true)]
        });
    });
    let browsers = deck.palette.browsers().clone();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        /// Also when an assertion fails, or else the scope would wait forever.
        struct Stop<'a>(&'a AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let _stop = Stop(&stop);
        scope.spawn(|| {
            while !stop.load(Ordering::SeqCst) {
                browsers.refresh();
            }
        });
        for i in 0..500 {
            let id = format!("mine{i}");
            let engine = SearchEngine::new(&id, "Mine", "m", "https://my.org/%s");
            deck.set(|settings| settings.engines = vec![engine]);
            let _ = deck.palette.query("mine");
            let set = deck.settings.set_value("palette.default_engine", id);
            assert!(set.is_ok(), "{set:?}");
        }
    });
    // The last browser is offered, too.
    let last = browsers.get()[0].id.to_string();
    deck.settings
        .set_value("palette.default_browser", last)
        .unwrap();
}

#[test]
fn a_keyword_that_was_taken_is_not_offered() {
    let deck = deck();
    deck.set(|settings| {
        settings.engines = vec![SearchEngine::new("my", "Mine", "g", "https://my.org/%s")];
        settings.quick_links = vec![
            QuickLink {
                name: "Tube".into(),
                keyword: "yt".into(),
                target: "https://tube.org/{query}".into(),
                ..QuickLink::default()
            },
            QuickLink {
                name: "Second".into(),
                keyword: "yt".into(),
                target: "https://second.org/{query}".into(),
                ..QuickLink::default()
            },
        ];
    });
    let row = |input, id: &str| {
        let items = deck.palette.query(input).items;
        items.into_iter().find(|item| item.id == id).unwrap()
    };
    for (input, id, home) in [
        ("google", "engine:google", "https://www.google.com/"),
        ("youtube", "engine:youtube", "https://www.youtube.com/"),
        ("second", "link:Second", "https://second.org/"),
    ] {
        let row = row(input, id);
        assert_eq!(
            deck.choose(&row, &row.primary.action),
            format!("url {home}")
        );
    }
    assert!(row("google", "engine:google").accessories.is_empty());
    let set = |text: &str| Action::SetQuery(text.into());
    assert_eq!(row("mine", "engine:my").primary.action, set("g "));
    assert_eq!(row("tube", "link:Tube").primary.action, set("yt "));
}

#[test]
fn a_search_counts_for_the_engine_it_names() {
    let deck = deck();
    assert_eq!(
        deck.enter("w rust"),
        "url https://en.wikipedia.org/w/index.php?search=rust"
    );
    let empty = deck.palette.query("").items;
    assert_eq!(empty[0].id, "engine:wikipedia");
    assert_eq!(empty[0].section, Section::Recent);
    assert_ne!(empty[1].section, Section::Recent);
    // Typing the keyword is only the way there.
    let _ = deck
        .palette
        .choose(&empty[0], &empty[0].primary.action)
        .unwrap();
    assert!(deck.palette.forget_use("engine:wikipedia"));
    let _ = deck
        .palette
        .choose(&empty[0], &empty[0].primary.action)
        .unwrap();
    assert!(!deck.palette.forget_use("engine:wikipedia"));
}

#[test]
fn a_huge_word_only_finds_the_fallbacks() {
    let deck = deck();
    let items = deck.palette.query(&"x".repeat(1025)).items;
    let ids: Vec<_> = items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["web:search", "ai:ask"]);
}

#[test]
fn addresses_are_opened() {
    let deck = deck();
    let first = deck.palette.query("localhost:3000").items[0].clone();
    assert_eq!(first.section, Section::Url);
    assert_eq!(deck.enter("localhost:3000"), "url http://localhost:3000/");
    assert_eq!(deck.enter("example.com"), "url https://example.com/");
}

#[test]
fn quick_links_open_pages_and_folders() {
    let deck = deck();
    let folder = std::env::temp_dir();
    deck.set(|settings| {
        settings.quick_links = vec![
            QuickLink {
                name: "Issue".into(),
                keyword: "is".into(),
                target: "https://x.org/issues/{query}".into(),
                browser: Some("firefox".into()),
                ..QuickLink::default()
            },
            QuickLink {
                name: "Temporary".into(),
                keyword: "tmp".into(),
                target: folder.to_string_lossy().into_owned(),
                ..QuickLink::default()
            },
        ];
    });
    assert_eq!(
        deck.enter("is a/7"),
        "run firefox https://x.org/issues/a%2F7"
    );
    let issue = deck.palette.query("issue").items[0].clone();
    assert_eq!(issue.primary.action, Action::SetQuery("is ".into()));
    assert_eq!(deck.enter("tmp"), format!("path {}", folder.display()));

    // Text can be a name in a path as well.
    let notes = folder.join("{query}.md").to_string_lossy().into_owned();
    deck.set(|settings| {
        settings.quick_links = vec![QuickLink {
            name: "Note".into(),
            keyword: "n".into(),
            target: notes,
            ..QuickLink::default()
        }];
    });
    let todo = folder.join("to do.md");
    assert_eq!(deck.enter("n to do"), format!("path {}", todo.display()));
    assert!(deck.titles("n ../secret").is_empty());
}

#[test]
fn suggestions_arrive_later_as_a_complete_list() {
    let deck = deck();
    let results = deck.palette.query("g rust");
    assert!(results.pending);
    assert_eq!(results.items.len(), 1);
    let settled = deck.settled(results.generation);
    let titles: Vec<_> = settled
        .items
        .iter()
        .map(|item| item.title.as_str())
        .collect();
    assert_eq!(
        titles,
        ["Search Google for “rust”", "rust book", "rust async"]
    );
    assert!(!deck.palette.query("rust").pending);
    deck.set(|settings| settings.suggestions = false);
    assert!(!deck.palette.query("g rust").pending);
}

#[test]
fn providers_can_be_switched_off() {
    let deck = deck();
    deck.set(|settings| {
        settings.show_commands = false;
        settings.show_web_search = false;
        settings.disabled_providers = vec!["ai".into()];
    });
    assert!(deck.titles("recording").is_empty());
    assert!(deck.titles("g zzz").is_empty());
    // Their prefixes and keywords are ordinary text then.
    deck.set(|settings| {
        settings.show_commands = true;
        settings.show_web_search = true;
        settings.disabled_providers = vec!["ai".into(), "web".into()];
        settings.quick_links = vec![QuickLink {
            name: "g @files".into(),
            target: "https://x.org".into(),
            ..QuickLink::default()
        }];
    });
    assert_eq!(deck.titles("@files"), ["g @files"]);
    assert_eq!(deck.titles("g @files"), ["g @files"]);
    let ids: Vec<_> = deck
        .palette
        .providers()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(
        ids,
        [
            "calculator",
            "commands",
            "applications",
            "quick_links",
            "settings",
            "web",
            "ai",
            "suggestions"
        ]
    );
}

/// Delivers row by row until it is cancelled.
struct Endless {
    cancelled: Arc<AtomicBool>,
}

impl StreamProvider for Endless {
    fn id(&self) -> &str {
        "endless"
    }
    fn title(&self) -> &str {
        "Endless"
    }
    fn query(&self, query: &Query, sink: &StreamSink) {
        if query.text() == "panic" {
            panic!("on purpose");
        }
        for i in 0.. {
            let id = format!("{} {i}", query.text());
            let copy = ItemAction::new("Copy", Action::CopyText(id.clone()));
            let item = Item::new(&id, &id, Section::Custom("Endless".into()), copy);
            if sink.push([item.with_score(50.0)]).is_err() {
                assert!(query.is_cancelled());
                self.cancelled.store(true, Ordering::SeqCst);
                return;
            }
            if query.text() == "short" && i == 1 {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn a_new_query_cancels_the_old_one() {
    let deck = deck();
    let cancelled = Arc::new(AtomicBool::new(false));
    deck.palette.add_stream_provider(Arc::new(Endless {
        cancelled: cancelled.clone(),
    }));
    let updates = deck.palette.updates();
    let first = deck.palette.query("long");
    let update = updates.recv_timeout(SOON).unwrap();
    assert_eq!(update.generation, first.generation);
    assert!(update.pending);
    assert!(update.items.iter().any(|item| item.id == "long 0"));

    let second = deck.palette.query("short");
    assert!(second.generation > first.generation);
    let settled = deck.settled(second.generation);
    assert!(cancelled.load(Ordering::SeqCst));
    let ids: Vec<_> = settled.items.iter().map(|item| item.id.as_str()).collect();
    assert!(
        ids.contains(&"short 0") && ids.contains(&"short 1"),
        "{ids:?}"
    );
    assert!(!ids.iter().any(|id| id.starts_with("long")));

    // A provider that panics neither blocks the query nor loses its thread.
    let third = deck.palette.query("panic");
    deck.settled(third.generation);
    let fourth = deck.palette.query("short");
    deck.settled(fourth.generation);

    cancelled.store(false, Ordering::SeqCst);
    deck.palette.query("long");
    updates.recv_timeout(SOON).unwrap();
    deck.palette.cancel();
    let start = Instant::now();
    while !cancelled.load(Ordering::SeqCst) {
        assert!(start.elapsed() < SOON);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(deck.palette.refresh(), None);
}

#[test]
fn programs_found_later_show_up() {
    let (go, wait) = deck_core::flume::bounded::<()>(1);
    let deck = deck_with(|deps| {
        deps.apps = Catalog::new(None, move || {
            wait.recv().unwrap();
            vec![app("late", "Latecomer")]
        });
    });
    let before = deck.palette.query("latecomer");
    assert!(before.items.iter().all(|item| item.id != "app:late"));
    go.send(()).unwrap();
    let after = deck.settled(before.generation);
    assert_eq!(after.items[0].id, "app:late");
}

#[test]
fn usage_survives_the_palette() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("palette/usage.json");
    let open = || {
        let file = file.clone();
        deck_with(move |deps| deps.usage_file = Some(file))
    };
    assert_eq!(open().enter("files"), "run files ");
    let recent = open().palette.query("").items[0].clone();
    assert_eq!(
        (recent.id.as_str(), recent.section),
        ("app:files", Section::Recent)
    );
}

/// Counts how often it was asked, and is slow the first time it is asked again.
struct Slow {
    state: AtomicUsize,
    asked: AtomicUsize,
    entered: deck_core::flume::Sender<()>,
}

impl Provider for Slow {
    fn id(&self) -> &str {
        "slow"
    }
    fn title(&self) -> &str {
        "Slow"
    }
    fn query(&self, _: &Query, sink: &mut Sink) {
        let state = self.state.load(Ordering::SeqCst).to_string();
        if self.asked.fetch_add(1, Ordering::SeqCst) == 1 {
            self.entered.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(200));
        }
        let copy = ItemAction::new("Copy", Action::CopyText(state.clone()));
        sink.push(Item::new("slow:row", state, Section::Commands, copy).with_score(100.0));
    }
}

#[test]
fn of_two_changes_at_once_the_later_one_stays() {
    let deck = deck();
    let (entered, inside) = deck_core::flume::unbounded();
    let provider = Arc::new(Slow {
        state: AtomicUsize::new(1),
        asked: AtomicUsize::new(0),
        entered,
    });
    deck.palette.add_provider(provider.clone());
    deck.palette.query("x");
    let first = {
        let show = deck.palette.show_again();
        std::thread::spawn(show)
    };
    inside.recv_timeout(SOON).unwrap();
    provider.state.store(2, Ordering::SeqCst);
    deck.palette.show_again()();
    first.join().unwrap();
    let last = deck.palette.updates().try_iter().last().unwrap();
    assert!(last.items.iter().any(|item| item.title == "2"));
}
