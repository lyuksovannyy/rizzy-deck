use super::*;
use crate::backend::fake::Fake;
use crate::content::PNG;
use crate::ignore::SourceApp;
use std::sync::atomic::{AtomicU64, Ordering};
use tempfile::TempDir;

struct Setup {
    dir: TempDir,
    fake: Fake,
    engine: Engine,
    time: Arc<AtomicU64>,
    focused: Arc<Mutex<Focus>>,
}

impl Setup {
    fn new(config: Config) -> Self {
        Self::at(tempfile::tempdir().unwrap(), config)
    }

    fn at(dir: TempDir, config: Config) -> Self {
        let time = Arc::new(AtomicU64::new(1_000_000));
        let focused = Arc::new(Mutex::new(Focus::default()));
        let options = Options {
            clock: {
                let time = time.clone();
                Box::new(move || time.load(Ordering::Relaxed))
            },
            focused: {
                let focused = focused.clone();
                Box::new(move || focused.lock().clone())
            },
            ..Options::new(dir.path().join("clipboard"), config)
        };
        let (engine, aside) = Engine::open(options).unwrap();
        assert_eq!(aside, None);
        let fake = Fake::new();
        engine.attach(Arc::new(fake.clone())).unwrap();
        Self {
            dir,
            fake,
            engine,
            time,
            focused,
        }
    }

    /// Quits and starts again.
    fn again(self, config: Config) -> Self {
        let Self { dir, engine, .. } = self;
        drop(engine);
        Self::at(dir, config)
    }

    fn copy(&self, text: &str) {
        self.time.fetch_add(1, Ordering::Relaxed);
        self.fake.copy(Content::text(text));
    }

    fn list(&self) -> Vec<Arc<Entry>> {
        self.engine.snapshot().entries.clone()
    }

    fn pins(&self) -> Vec<Arc<Entry>> {
        self.engine.snapshot().pinned.clone()
    }

    fn texts(&self) -> Vec<String> {
        self.list().iter().map(|entry| entry.text.clone()).collect()
    }

    fn files(&self) -> Vec<String> {
        let blobs = self.dir.path().join("clipboard/blobs");
        let files = blobs.read_dir().unwrap().flatten();
        files
            .map(|file| file.file_name().into_string().unwrap())
            .collect()
    }

    fn index(&self) -> PathBuf {
        self.dir.path().join("clipboard/index.json")
    }
}

/// An image of one color.
fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(width, height, image::Rgb([200, 30, 40]));
    let mut data = std::io::Cursor::new(Vec::new());
    image.write_to(&mut data, image::ImageFormat::Png).unwrap();
    data.into_inner()
}

#[test]
fn what_is_copied_is_kept_once_with_the_newest_on_top() {
    let setup = Setup::new(Config::default());
    let events = setup.engine.subscribe();
    for text in ["one", "two", "one", "  \n "] {
        setup.copy(text);
    }
    assert_eq!(setup.texts(), ["one", "two"]);
    assert_eq!(setup.list()[0].copies, 2);
    assert_eq!(events.drain().filter(|e| *e == Event::Changed).count(), 3);
}

/// Paths as this system writes them.
fn as_here(paths: &str) -> String {
    match cfg!(windows) {
        true => paths.replace('/', "\\"),
        false => paths.to_owned(),
    }
}

#[test]
fn every_format_comes_back_as_it_was() {
    let setup = Setup::new(Config::default());
    let rich = Content::text("bold")
        .with(HTML, *b"<b>bold</b>")
        .with(content::RTF, *b"{\\rtf1 \\b bold}")
        .with("chromium/x-web-custom-data", *b"\0\xff\x01");
    setup
        .fake
        .copy(rich.clone().with("application/x-unknown", *b"?"));
    let long = "a long text\n".repeat(5000);
    setup.fake.copy(Content::text(long.clone()));
    let image = Content::new().with(PNG, png(1200, 300));
    setup.fake.copy(image.clone());
    let files = Content::new().with(URIS, uris_of(&["/tmp/a b", "/tmp/c"]).into_bytes());
    setup.fake.copy(files.clone());

    let setup = setup.again(Config::default());
    let list = setup.list();
    let kinds: Vec<Kind> = list.iter().map(|entry| entry.kind).collect();
    assert_eq!(kinds, [Kind::Files, Kind::Image, Kind::Text, Kind::Text]);
    let content = |index: usize| setup.engine.content_of(&list[index]).unwrap();

    assert_eq!(content(3), rich);
    assert!(list[3].is_formatted());
    assert_eq!(content(2), Content::text(long.clone()));
    assert!(!list[2].is_whole());
    assert_eq!(setup.engine.text_of(&list[2]).unwrap(), long);
    assert_eq!(content(1), image);
    let picture = list[1].picture.as_ref().unwrap();
    assert_eq!((picture.width, picture.height), (1200, 300));
    let pixels = setup.engine.scaled_image(&list[1], 600, 150);
    let pixels = pixels.unwrap().unwrap();
    assert_eq!((pixels.width, pixels.height), (600, 150));
    assert_eq!(pixels.rgba[..4], [200, 30, 40, 255]);
    assert_eq!(setup.engine.scaled_image(&list[2], 1, 1).unwrap(), None);
    let thumbnail = setup.engine.thumbnail(&list[1]).unwrap().unwrap();
    let thumbnail = image::load_from_memory(&thumbnail).unwrap();
    assert_eq!((thumbnail.width(), thumbnail.height()), (640, 160));
    assert_eq!(content(0).files(), files.files());
    assert_eq!(list[0].text, as_here("/tmp/a b\n/tmp/c"));
    assert_eq!(
        content(0).plain_text().unwrap(),
        as_here("/tmp/a b\n/tmp/c")
    );
}

#[test]
fn a_photo_is_shown_upright() {
    let mut photo = std::io::Cursor::new(Vec::new());
    let picture = image::RgbImage::new(6, 2);
    picture
        .write_to(&mut photo, image::ImageFormat::Jpeg)
        .unwrap();
    let mut photo = photo.into_inner();
    // A note that it is to be turned to the right.
    let note =
        b"\xff\xe1\0\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    photo.splice(2..2, *note);
    let setup = Setup::new(Config::default());
    setup.fake.copy(Content::new().with("image/jpeg", photo));
    let entry = &setup.list()[0];
    let picture = entry.picture.as_ref().unwrap();
    assert_eq!((picture.width, picture.height), (2, 6));
    let pixels = setup.engine.scaled_image(entry, 2, 6).unwrap().unwrap();
    assert_eq!((pixels.width, pixels.height), (2, 6));
}

fn passwords(passwords: Passwords) -> Config {
    Config {
        passwords,
        ..Config::default()
    }
}

/// A password as a password manager copies it.
fn copy_secret(setup: &Setup, text: &str) {
    setup.time.fetch_add(1, Ordering::Relaxed);
    let secret = Content::text(text).with(content::KDE_SECRET, *b"secret");
    setup.fake.copy(secret);
}

/// What would give a text away: the text, its digest, which confirms a guess, and its base64.
fn traces(text: &str) -> [String; 3] {
    let encoded = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, text);
    [text.to_owned(), hash_of(text.as_bytes()), encoded]
}

#[test]
fn secrets_are_not_even_read_if_none_are_wanted() {
    let setup = Setup::new(passwords(Passwords::Never));
    let secret = Content::text("hunter2");
    setup
        .fake
        .copy_as(secret.clone(), true, None, Selection::Clipboard);
    let marked = secret.clone().with(content::KDE_SECRET, *b"secret");
    setup.fake.copy(marked.clone());
    assert_eq!(setup.texts(), [""; 0]);
    assert_eq!(setup.fake.asked(), [""; 0]);
    assert_eq!(setup.engine.status().skipped, None);
    // Not when the user pins the clipboard, nor by hand.
    setup.fake.copy_as(secret, true, None, Selection::Clipboard);
    for refused in [setup.engine.capture(), setup.engine.add(marked, None)] {
        assert!(matches!(
            refused,
            Err(ClipboardError::NotKept(Skipped::Sensitive))
        ));
    }
    setup.engine.flush();
    assert_eq!(setup.files(), [""; 0]);
    assert!(!is_on_disk(setup.dir.path(), "hunter2"));
}

#[test]
fn a_secret_is_there_until_the_engine_stops_and_never_on_the_disk() {
    assert_eq!(Config::default().passwords, Passwords::UntilQuit);
    let setup = Setup::new(Config::default());
    setup.copy("before");
    copy_secret(&setup, "hunter2-correct-horse");
    // One that is longer than what fits into the index.
    let long = "long-secret ".repeat(3000);
    copy_secret(&setup, &long);
    let list = setup.list();
    assert_eq!(list.len(), 3);
    let (id, entry) = (list[1].id, &list[1]);
    assert!(entry.is_secret());
    assert_eq!((entry.text.as_str(), entry.text_size), ("", 0));
    assert_eq!(entry.masked(1000), crate::Masked::secret());
    assert_eq!(list[0].masked(1000), entry.masked(1000));

    // Whatever is done with it.
    setup.engine.set_pinned(&[id], true);
    setup.engine.set_note(id, "the bank").unwrap();
    setup.engine.used(list[0].id);
    copy_secret(&setup, "hunter2-correct-horse");
    // And cut out of the field where it was pasted, without a mark.
    setup.copy("hunter2-correct-horse");
    let merged = setup.engine.merge(&[list[2].id, id], "+").unwrap();
    assert!(setup.engine.snapshot().entry(merged).unwrap().is_secret());
    let removed = setup.engine.remove(&[list[0].id]);
    setup.engine.flush();
    setup.engine.restore(removed);
    setup.engine.pause(None).unwrap();
    setup.engine.resume().unwrap();
    setup.engine.flush();
    let dir = setup.dir.path();
    for trace in [
        traces("hunter2-correct-horse"),
        traces(&long),
        traces("before+hunter2-correct-horse"),
    ] {
        for trace in trace {
            assert!(!is_on_disk(dir, &trace), "{trace}");
        }
    }
    assert!(!is_on_disk(dir, "the bank"), "nor that there is one");
    assert!(is_on_disk(dir, "before"));
    assert_eq!(setup.files(), [""; 0]);

    // It is pasted like anything else, and marked again.
    let content = setup.engine.content(id).unwrap();
    assert_eq!(content.plain_text().unwrap(), "hunter2-correct-horse");
    assert!(content.get(content::KDE_SECRET).is_some());
    assert_eq!(
        setup.engine.text_of(&setup.pins()[0]).unwrap(),
        "hunter2-correct-horse"
    );
    assert!(setup.engine.edit(id, "x").is_err());

    let setup = setup.again(Config::default());
    assert_eq!(setup.texts(), ["before"]);
    assert!(setup.pins().is_empty());
}

#[test]
fn no_search_finds_what_is_in_a_secret() {
    let setup = Setup::new(passwords(Passwords::Always));
    let app = SourceApp {
        name: "Vault".into(),
        ids: vec!["vault".into()],
    };
    let secret = Content::text("hunter2 zebra");
    setup
        .fake
        .copy_as(secret, true, Some(app), Selection::Clipboard);
    let found = |query: &str| {
        let (query, kind) = (query.to_owned(), None);
        let search = crate::Search { query, kind };
        search.run(&setup.engine.snapshot()).entries.len()
    };
    for query in ["hunter2", "zebra", "h", "2", "hz", "vault hunter2", "•"] {
        assert_eq!(found(query), 0, "{query}");
    }
    // By where it is from, and by what the user wrote.
    assert_eq!(found("vault"), 1);
    let id = setup.list()[0].id;
    setup.engine.set_note(id, "the bank").unwrap();
    assert_eq!(found("bank"), 1);
}

#[test]
fn secrets_are_saved_only_if_the_user_wants_that() {
    let setup = Setup::new(passwords(Passwords::Always));
    copy_secret(&setup, "hunter2");
    let id = setup.list()[0].id;
    setup.engine.set_pinned(&[id], true);
    setup.engine.flush();
    assert!(is_on_disk(setup.dir.path(), "hunter2"));
    let setup = setup.again(passwords(Passwords::Always));
    let entry = setup.pins()[0].clone();
    assert!(entry.is_secret() && entry.text.is_empty());
    assert_eq!(setup.engine.text_of(&entry).unwrap(), "hunter2");

    // It leaves the disk at once, and stays until the engine stops.
    setup
        .engine
        .configure(passwords(Passwords::UntilQuit))
        .unwrap();
    assert!(!is_on_disk(setup.dir.path(), "hunter2"));
    assert_eq!(setup.pins().len(), 1);
    setup
        .engine
        .configure(passwords(Passwords::Always))
        .unwrap();
    assert!(is_on_disk(setup.dir.path(), "hunter2"));

    // The setting may have changed while the engine did not run.
    let setup = setup.again(Config::default());
    assert_eq!(setup.pins().len(), 0);
    assert!(!is_on_disk(setup.dir.path(), "hunter2"));

    copy_secret(&setup, "hunter2");
    setup.copy("other");
    setup.engine.configure(passwords(Passwords::Never)).unwrap();
    assert_eq!(setup.texts(), ["other"]);
}

#[test]
fn a_secret_is_kept_from_a_password_manager_and_not_from_an_app_that_the_user_named() {
    let mut config = Config::default();
    config.ignored.push("Diary".into());
    let setup = Setup::new(config);
    let from = |name: &str, marked| {
        let owner = SourceApp {
            name: name.into(),
            ids: vec![name.to_lowercase()],
        };
        let text = Content::text(format!("{name} {marked}"));
        (setup.fake).copy_as(text, marked, Some(owner), Selection::Clipboard);
    };
    from("KeePassXC", false);
    from("Diary", true);
    assert_eq!(setup.list().len(), 0);
    from("KeePassXC", true);
    let list = setup.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].app.as_deref(), Some("KeePassXC"));
}

#[test]
fn of_a_secret_only_the_text_is_kept() {
    let setup = Setup::new(Config::default());
    let mark = |content: Content| content.with(content::KDE_SECRET, *b"secret");
    setup
        .fake
        .copy(mark(Content::text("pass").with(HTML, *b"<b>pass</b>")));
    assert_eq!(setup.fake.asked(), [TEXT]);
    setup.fake.copy(mark(Content::new().with(PNG, png(2, 2))));
    setup.fake.copy(mark(Content::text("  ")));
    assert_eq!(setup.list().len(), 1);
    assert!(setup.engine.capture().is_err());

    // Pinned while it is on the clipboard, it is a secret as well.
    setup.engine.pause(None).unwrap();
    copy_secret(&setup, "hunter2");
    let id = setup.engine.capture().unwrap();
    assert!(setup.engine.snapshot().entry(id).unwrap().is_secret());
    assert_eq!(setup.engine.status().skipped, None);
}

#[test]
fn secrets_are_not_exported() {
    let setup = Setup::new(passwords(Passwords::Always));
    copy_secret(&setup, "hunter2");
    setup.copy("text");
    let ids: Vec<EntryId> = setup.list().iter().map(|entry| entry.id).collect();
    let file = setup.dir.path().join("pins.json");
    assert_eq!(setup.engine.export(&file, &ids).unwrap(), 1);
    assert!(!std::fs::read_to_string(file).unwrap().contains("hunter2"));
}

/// The index of a version that had tabs, as that version wrote it: ids, times and pins in two tabs
/// of the user next to the default one.
const TABS: &str = include_str!("../tests/data/index-with-tabs.json");

#[test]
fn an_index_with_tabs_is_read_as_one_history() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("clipboard/index.json");
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, TABS).unwrap();
    // Fewer than there are, and all of them are older than a day.
    let mut config = Config::default();
    config.limits.entries = 2;
    config.limits.age = Some(1);
    let setup = Setup::at(dir, config.clone());
    let shown = |setup: &Setup| {
        let texts = |list: Vec<Arc<Entry>>| -> Vec<String> {
            list.iter().map(|entry| entry.text.clone()).collect()
        };
        (texts(setup.pins()), texts(setup.list()))
    };
    let all = (
        vec!["a pinned text".to_owned(), "ssh build".into()],
        vec![
            "newest".to_owned(),
            "from the tab Work".into(),
            "in both".into(),
            "a snippet".into(),
            "oldest".into(),
        ],
    );
    assert_eq!(shown(&setup), all);
    let entry = setup.list()[2].clone();
    assert_eq!((entry.copied, entry.note.as_str()), (300, "a note"));

    // Without a change the file is as it was, and nothing is lost by looking at it.
    assert_eq!(std::fs::read_to_string(&index).unwrap(), TABS);
    let setup = setup.again(config.clone());
    assert_eq!(shown(&setup), all);
    // The limits hold again when something is copied. They spare the pins.
    setup.copy("another");
    assert_eq!(setup.texts(), ["another"]);
    assert_eq!(setup.pins().len(), 2);
    let setup = setup.again(Config::default());
    assert_eq!(setup.texts(), ["another"]);
    assert_eq!(setup.pins().len(), 2);
    let saved = std::fs::read_to_string(&index).unwrap();
    assert!(saved.starts_with(r#"{"version":2,"#) && !saved.contains("tabs"));
}

/// Something else than a copy may be saved first.
#[test]
fn what_came_from_tabs_is_spared_after_other_changes_too() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("clipboard/index.json");
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, TABS).unwrap();
    let mut config = Config::default();
    config.limits.entries = 2;
    config.limits.age = Some(1);
    let setup = Setup::at(dir, config.clone());
    let id = setup.list()[4].id;
    setup.engine.set_note(id, "a new note").unwrap();
    setup.engine.set_pinned(&[setup.list()[3].id], true);
    let setup = setup.again(config.clone());
    let saved = std::fs::read_to_string(&index).unwrap();
    assert!(saved.starts_with(r#"{"version":2,"#) && saved.contains(r#""joined":true"#));
    assert_eq!((setup.pins().len(), setup.list().len()), (3, 4));
    assert_eq!(
        setup.engine.snapshot().entry(id).unwrap().note,
        "a new note"
    );

    // The settings end it, for good and even if all entries fit.
    let mut large = config.clone();
    large.limits = Limits::default();
    setup.engine.configure(large).unwrap();
    assert_eq!(setup.list().len(), 4);
    let setup = setup.again(config);
    assert!(!std::fs::read_to_string(&index).unwrap().contains("joined"));
    assert_eq!((setup.pins().len(), setup.list().len()), (3, 0));
}

#[test]
fn a_damaged_index_with_tabs_is_set_aside() {
    let whole: serde_json::Value = serde_json::from_str(TABS).unwrap();
    let mut without_entries = whole.clone();
    without_entries["history"]["tabs"][1]
        .as_object_mut()
        .unwrap()
        .remove("entries");
    let mut without_tabs = whole;
    without_tabs["history"]
        .as_object_mut()
        .unwrap()
        .remove("tabs");
    let broken = [
        TABS[..TABS.len() / 2].to_owned(),
        without_entries.to_string(),
        without_tabs.to_string(),
    ];
    for broken in broken {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.json"), &broken).unwrap();
        let options = Options::new(dir.path(), Config::default());
        let (engine, aside) = Engine::open(options).unwrap();
        engine.add(Content::text("new"), None).unwrap();
        drop(engine);
        let kept = std::fs::read_to_string(aside.unwrap().kept).unwrap();
        assert_eq!(kept, broken);
    }
}

#[test]
fn ignored_applications_are_not_read() {
    let setup = Setup::new(Config::default());
    let app = |name: &str, id: &str| SourceApp {
        name: name.into(),
        ids: vec![id.into()],
    };
    *setup.focused.lock() = app("KeePassXC", "org.keepassxc.KeePassXC").into();
    setup.copy("hunter2");
    assert_eq!(setup.fake.asked(), [""; 0]);

    // What the system says about the owner counts more than who has the focus.
    let owner = Some(app("Editor", "editor"));
    let text = Content::text("a line");
    setup.fake.copy_as(text, false, owner, Selection::Clipboard);
    *setup.focused.lock() = app("Firefox", "firefox").into();
    setup.copy("a page");
    let list = setup.list();
    assert_eq!(setup.texts(), ["a page", "a line"]);
    assert_eq!(list[0].app.as_deref(), Some("Firefox"));
    assert_eq!(list[1].app.as_deref(), Some("Editor"));
}

#[test]
fn a_pause_ends_by_itself_and_outlives_a_restart() {
    let setup = Setup::new(Config::default());
    setup.engine.pause(None).unwrap();
    setup.copy("not this");
    assert_eq!(
        setup.engine.status().skipped.map(|(why, _)| why),
        Some(Skipped::Paused)
    );
    let setup = setup.again(Config::default());
    assert_eq!(setup.engine.status().paused, Some(Pause { until: None }));
    setup.copy("nor this");
    setup.engine.resume().unwrap();
    setup.copy("this");
    setup.engine.pause(Some(Duration::from_secs(60))).unwrap();
    setup.copy("not now");
    setup.time.fetch_add(60, Ordering::Relaxed);
    setup.copy("again");
    assert_eq!(setup.texts(), ["again", "this"]);
    assert_eq!(setup.engine.status().paused, None);
}

#[test]
fn a_pause_that_is_over_ends_without_a_copy() {
    let setup = Setup::new(Config::default());
    let events = setup.engine.subscribe();
    setup.engine.pause(Some(Duration::from_secs(1))).unwrap();
    setup.time.fetch_add(2, Ordering::Relaxed);
    let until = Instant::now() + Duration::from_secs(5);
    while setup.engine.status().paused.is_some() && Instant::now() < until {
        let _ = events.recv_deadline(until);
    }
    assert_eq!(setup.engine.status().paused, None);
}

#[test]
fn limits_hold_for_new_entries_and_when_they_change() {
    let mut config = Config::default();
    config.limits.entries = 3;
    config.keep.max_text = 10;
    let setup = Setup::new(config.clone());
    for text in ["a", "b", "c", "d", "longer than that"] {
        setup.copy(text);
    }
    assert_eq!(setup.texts(), ["d", "c", "b"]);
    assert_eq!(
        setup.engine.status().skipped.map(|(why, _)| why),
        Some(Skipped::TooLarge)
    );
    let oldest = setup.list()[2].id;
    setup.engine.set_pinned(&[oldest], true);
    config.limits.entries = 1;
    setup.engine.configure(config).unwrap();
    assert_eq!(setup.texts(), ["d"]);
    assert_eq!(setup.pins().len(), 1);
}

#[test]
fn the_budget_deletes_the_files_of_old_images() {
    let mut config = Config::default();
    let one = png(300, 300).len() as u64;
    config.limits.bytes = one * 5;
    let setup = Setup::new(config);
    for width in 300..310 {
        let image = Content::new().with(PNG, png(width, 300));
        setup.fake.copy(image);
    }
    setup.engine.flush();
    let left = setup.list().len();
    assert!((1..=5).contains(&left), "{left}");
    assert!(setup.engine.status().size <= one * 5);
    // An image of this size is its own thumbnail, or has one more file for it.
    assert!(setup.files().len() <= left * 2);
}

#[test]
fn kinds_that_are_not_wanted_are_left_alone() {
    let mut config = Config::default();
    config.keep.images = false;
    config.keep.formatted = false;
    let setup = Setup::new(config);
    setup.fake.copy(Content::new().with(PNG, png(2, 2)));
    let html = Content::text("text").with(HTML, *b"<b>text</b>");
    setup.fake.copy(html);
    let list = setup.list();
    assert_eq!(list.len(), 1);
    assert_eq!(
        setup.engine.content_of(&list[0]).unwrap(),
        Content::text("text")
    );
}

#[test]
fn the_primary_selection_is_watched_only_when_asked_for() {
    let select = |setup: &Setup| {
        let text = Content::text("selected");
        setup.fake.copy_as(text, false, None, Selection::Primary);
    };
    let setup = Setup::new(Config::default());
    select(&setup);
    assert_eq!(setup.texts(), [""; 0]);
    let config = Config {
        primary: true,
        ..Config::default()
    };
    setup.engine.configure(config).unwrap();
    select(&setup);
    assert_eq!(setup.texts(), ["selected"]);
}

#[test]
fn links_dragged_from_a_browser_are_text() {
    let setup = Setup::new(Config::default());
    let link = Content::new()
        .with(URIS, *b"https://a.example/\r\n")
        .with("text/x-moz-url", *b"x");
    setup.fake.copy(link);
    let list = setup.list();
    assert_eq!(list[0].kind, Kind::Link);
    assert_eq!(list[0].text, "https://a.example/");
}

#[test]
fn removed_entries_keep_their_files_until_the_undo_is_gone() {
    let setup = Setup::new(Config::default());
    setup.fake.copy(Content::new().with(PNG, png(900, 900)));
    let id = setup.list()[0].id;
    let removed = setup.engine.remove(&[id]);
    setup.engine.flush();
    assert_eq!(setup.files().len(), 2);
    setup.engine.restore(removed);
    assert_eq!(setup.list().len(), 1);
    assert!(setup.engine.content(id).is_ok());
    drop(setup.engine.remove(&[id]));
    setup.engine.flush();
    assert_eq!(setup.files(), [""; 0]);
}

#[test]
fn clearing_deletes_the_files_even_while_a_view_shows_them() {
    let setup = Setup::new(Config::default());
    setup.fake.copy(Content::new().with(PNG, png(900, 900)));
    setup.fake.copy(Content::new().with(PNG, png(900, 800)));
    let pinned = setup.list()[0].id;
    setup.engine.set_pinned(&[pinned], true);
    let shown = setup.engine.snapshot();
    setup.engine.clear(false).unwrap();
    assert_eq!(setup.files().len(), 2, "the pinned image and its thumbnail");
    assert!(setup.engine.content(pinned).is_ok());
    setup.engine.clear(true).unwrap();
    assert_eq!(setup.files(), [""; 0]);
    assert!(
        !std::fs::read_to_string(setup.index())
            .unwrap()
            .contains("image/png")
    );
    assert!(setup.engine.content_of(&shown.pinned[0]).is_err());
}

#[test]
fn texts_are_edited_and_noted() {
    let setup = Setup::new(Config::default());
    let html = Content::text("old").with(HTML, *b"<b>old</b>");
    setup.fake.copy(html);
    setup.copy("#102030");
    let id = setup.list()[1].id;
    setup.engine.set_note(id, "  a note ").unwrap();
    setup.engine.edit(id, "https://new.example").unwrap();
    let entry = setup.list()[1].clone();
    assert_eq!((entry.kind, entry.note.as_str()), (Kind::Link, "a note"));
    assert_eq!(
        setup.engine.content(id).unwrap(),
        Content::text("https://new.example")
    );
    assert!(setup.engine.edit(id, "  ").is_err());
    // Another entry with the same text goes.
    setup.engine.edit(id, "#102030").unwrap();
    assert_eq!(setup.texts(), ["#102030"]);
    assert!(setup.list()[0].color.is_some());

    setup.fake.copy(Content::new().with(PNG, png(2, 2)));
    let image = setup.list()[0].id;
    assert!(setup.engine.edit(image, "text").is_err());
    assert!(setup.engine.edit(EntryId(99), "text").is_err());
}

#[test]
fn entries_are_merged_in_the_given_order() {
    let setup = Setup::new(Config::default());
    for text in ["one", "two", "three"] {
        setup.copy(text);
    }
    let list = setup.list();
    let ids = [list[2].id, list[0].id];
    setup.engine.merge(&ids, "\n").unwrap();
    assert_eq!(setup.texts()[0], "one\nthree");
    assert_eq!(setup.texts().len(), 4);
    assert!(setup.engine.merge(&ids[..1], "\n").is_err());

    for files in [&["/a", "/b"][..], &["/b", "/c"]] {
        setup
            .fake
            .copy(Content::new().with(URIS, uris_of(files).into_bytes()));
    }
    let list = setup.list();
    setup.engine.merge(&[list[1].id, list[0].id], "\n").unwrap();
    assert_eq!(setup.list()[0].kind, Kind::Files);
    assert_eq!(setup.texts()[0], as_here("/a\n/b\n/c"));
}

#[test]
fn the_clipboard_is_pinned_even_during_a_pause() {
    let setup = Setup::new(Config::default());
    assert!(matches!(setup.engine.capture(), Err(ClipboardError::Empty)));
    setup.engine.pause(None).unwrap();
    setup.copy("this one");
    let id = setup.engine.capture().unwrap();
    setup.engine.set_pinned(&[id], true);
    assert_eq!(setup.pins()[0].text, "this one");
    assert_eq!(setup.engine.capture().unwrap(), id);
}

#[test]
fn pins_are_there_after_a_restart() {
    let setup = Setup::new(Config::default());
    for text in ["a", "b", "c"] {
        setup.copy(text);
    }
    let list = setup.list();
    setup.engine.set_pinned(&[list[2].id, list[1].id], true);
    setup.engine.move_pin(list[1].id, -1);
    let before = (setup.pins(), setup.list());
    let setup = setup.again(Config::default());
    assert_eq!((setup.pins(), setup.list()), before);
    setup.copy("d");
    assert!(setup.list()[0].id > list[0].id, "ids are not used again");
}

#[test]
#[cfg(unix)]
fn the_files_are_for_their_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let setup = Setup::new(Config::default());
    setup.fake.copy(Content::new().with(PNG, png(2, 2)));
    setup.engine.pause(None).unwrap();
    setup.engine.flush();
    let dir = setup.dir.path().join("clipboard");
    let mut seen = 0;
    for (path, expected) in [(dir.clone(), 0o700), (dir.join("blobs"), 0o700)] {
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), expected);
        for file in path.read_dir().unwrap().flatten() {
            if file.path().is_file() {
                assert_eq!(mode(&file.path()), 0o600, "{:?}", file.path());
                seen += 1;
            }
        }
    }
    assert!(seen >= 3, "{seen}");
}

#[test]
fn in_memory_nothing_is_on_disk() {
    let setup = Setup::new(Config::default());
    setup.copy("on disk");
    setup.fake.copy(Content::new().with(PNG, png(2, 2)));
    setup.engine.flush();
    assert!(setup.index().exists());
    let config = Config {
        in_memory: true,
        ..Config::default()
    };
    setup.engine.configure(config.clone()).unwrap();
    setup.copy("in memory");
    setup.fake.copy(Content::new().with(PNG, png(3, 3)));
    setup.engine.flush();
    assert!(!setup.index().exists());
    assert_eq!(setup.files(), [""; 0]);
    assert_eq!(setup.list().len(), 4);
    for entry in setup.list() {
        assert!(!setup.engine.content_of(&entry).unwrap().is_empty());
    }

    // Back again, everything is written.
    setup.engine.configure(Config::default()).unwrap();
    let setup = setup.again(config.clone());
    assert_eq!(setup.list().len(), 4);
    assert!(!setup.index().exists());
    let setup = setup.again(config);
    assert_eq!(setup.list().len(), 0);
}

#[test]
fn a_damaged_index_is_set_aside_with_its_files() {
    let setup = Setup::new(Config::default());
    setup.fake.copy(Content::new().with(PNG, png(900, 900)));
    let index = setup.index();
    let Setup { dir, engine, .. } = setup;
    drop(engine);
    let good = std::fs::read_to_string(&index).unwrap();
    std::fs::write(&index, &good[..good.len() / 2]).unwrap();

    let options = || Options::new(dir.path().join("clipboard"), Config::default());
    let (engine, aside) = Engine::open(options()).unwrap();
    let aside = aside.unwrap();
    assert_eq!(aside.file, index);
    assert_eq!(
        std::fs::read_to_string(&aside.kept).unwrap(),
        good[..good.len() / 2]
    );
    engine.add(Content::text("new"), None).unwrap();
    drop(engine);
    let (engine, aside) = Engine::open(options()).unwrap();
    assert_eq!(aside, None);
    assert_eq!(engine.snapshot().entries.len(), 1);
    let blobs = dir.path().join("clipboard/blobs");
    assert_eq!(blobs.read_dir().unwrap().count(), 2);
}

#[test]
fn a_newer_index_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("index.json");
    let newer = r#"{"version": 99, "history": "something else"}"#;
    std::fs::write(&index, newer).unwrap();
    let opened = Engine::open(Options::new(dir.path(), Config::default()));
    assert!(matches!(opened, Err(ClipboardError::Newer(99))));
    assert_eq!(std::fs::read_to_string(&index).unwrap(), newer);
}

#[test]
fn an_entry_whose_file_is_gone_is_dropped() {
    let setup = Setup::new(Config::default());
    setup.copy("text");
    setup.fake.copy(Content::new().with(PNG, png(900, 900)));
    setup.engine.flush();
    for file in setup.files() {
        std::fs::remove_file(setup.dir.path().join("clipboard/blobs").join(file)).unwrap();
    }
    let image = setup.list()[0].clone();
    assert!(setup.engine.content_of(&image).is_err());
    let setup = setup.again(Config::default());
    assert_eq!(setup.texts(), ["text"]);
}

#[test]
fn a_history_that_cannot_be_saved_says_so_once() {
    let setup = Setup::new(Config::default());
    let index = setup.index();
    // A directory in its place cannot be replaced.
    std::fs::create_dir_all(index.join("in-the-way")).unwrap();
    let events = setup.engine.subscribe();
    let failed = |event: &Event| matches!(event, Event::NotSaved(_));
    setup.copy("a");
    setup.engine.flush();
    setup.copy("b");
    setup.engine.flush();
    assert_eq!(events.drain().filter(failed).count(), 1);
    std::fs::remove_dir_all(&index).unwrap();
    setup.engine.flush();
    assert!(events.drain().any(|event| event == Event::Saved));
    let setup = setup.again(Config::default());
    assert_eq!(setup.texts(), ["b", "a"]);
}

#[test]
fn pins_travel_in_a_file() {
    let setup = Setup::new(Config::default());
    setup.copy("text");
    setup.fake.copy(Content::new().with(PNG, png(20, 10)));
    let ids: Vec<EntryId> = setup.list().iter().map(|entry| entry.id).collect();
    setup.engine.set_note(ids[1], "mine").unwrap();
    let file = setup.dir.path().join("pins.json");
    assert_eq!(setup.engine.export(&file, &ids).unwrap(), 2);

    let other = Setup::new(Config::default());
    other.copy("text");
    assert_eq!(other.engine.import(&file).unwrap(), 2);
    assert_eq!(other.engine.import(&file).unwrap(), 0);
    let pins = other.pins();
    assert_eq!(pins.len(), 2);
    assert_eq!(pins[0].kind, Kind::Image);
    assert_eq!(pins[0].picture.as_ref().unwrap().width, 20);
    assert_eq!(other.texts(), [""; 0], "the pinned one is the same");

    for foreign in ["not json", "{}", r#"{"format":"other","version":1}"#] {
        std::fs::write(&file, foreign).unwrap();
        let error = other.engine.import(&file).unwrap_err();
        assert!(matches!(error, ClipboardError::Import(_)), "{error}");
    }
}

#[test]
fn a_clipboard_that_goes_away_is_reported() {
    let setup = Setup::new(Config::default());
    let events = setup.engine.subscribe();
    assert_eq!(setup.engine.status().backend, Some("test"));
    setup.fake.lose();
    assert!(events.drain().any(|event| matches!(event, Event::Lost(_))));
    assert_eq!(setup.engine.status().backend, None);
}

fn app(name: &str) -> SourceApp {
    SourceApp {
        name: name.into(),
        ids: vec![name.to_lowercase()],
    }
}

#[test]
fn an_entry_is_from_where_it_was_copied_and_not_from_where_it_was_read() {
    let setup = Setup::new(Config::default());
    // The user goes on to another window before the application hands the text over.
    let go_to = |name: &str| {
        let (focused, focus) = (setup.focused.clone(), Focus::from(app(name)));
        move || *focused.lock() = focus
    };
    go_to("KeePassXC")();
    setup.fake.read_late(go_to("Firefox"));
    setup.copy("hunter2");
    assert_eq!(setup.texts(), [""; 0]);
    setup.fake.read_late(go_to("KeePassXC"));
    setup.copy("a page");
    assert_eq!(setup.list()[0].app.as_deref(), Some("Firefox"));

    // It minimized itself when it had copied.
    *setup.focused.lock() = Focus {
        app: Some(app("Firefox")),
        before: vec![app("KeePassXC")],
    };
    setup.copy("hunter2");
    assert_eq!(setup.texts(), ["a page"]);
    assert_eq!(setup.fake.asked().len(), 1);
}

#[test]
fn a_plain_copy_does_not_take_the_formatting_away() {
    let setup = Setup::new(Config::default());
    let rich = Content::text("hello").with(HTML, *b"<b>hello</b>");
    setup.fake.copy(rich.clone());
    let id = setup.list()[0].id;
    for pinned in [true, false] {
        setup.engine.set_pinned(&[id], pinned);
        setup.copy("hello");
        setup.engine.flush();
        assert_eq!(setup.engine.content(id).unwrap(), rich);
    }
    // A format that the new copy has is the one of the new copy.
    let newer = Content::text("hello").with(HTML, *b"<i>hello</i>");
    setup.fake.copy(newer.clone());
    assert_eq!(setup.engine.content(id).unwrap(), newer);
}

const REOFFER: &str = "application/x-kde-onlyReplaceEmpty";

#[test]
fn what_a_clipboard_manager_offers_again_is_no_copy() {
    let setup = Setup::new(Config::default());
    setup.copy("one");
    setup.copy("two");
    let (before, asked) = (setup.list(), setup.fake.asked().len());
    for note in [REOFFER, "application/x-kde-syncselection"] {
        // Something from the history, and something that was removed from it or never kept.
        for text in ["one", "two", "gone"] {
            setup.fake.copy(Content::text(text).with(note, *b"1"));
        }
    }
    // The text of a macro, which is marked as a secret for other clipboard managers.
    let passing = Content::text("typed by a macro")
        .with(content::KDE_SECRET, *b"secret")
        .with("application/x-rizzy-deck-passing", *b"");
    setup.fake.copy(passing);
    assert_eq!(setup.list(), before);
    assert_eq!(setup.fake.asked().len(), asked, "it is not even read");
    assert_eq!(setup.engine.status().skipped, None);
}

#[test]
fn notes_are_neither_kept_nor_offered() {
    let setup = Setup::new(Config::default());
    setup.copy("text");
    let id = setup.list()[0].id;
    let noted = Content::text("text")
        .with(REOFFER, *b"1")
        .with("application/x-kde-source-id", *b":1.7")
        .with("TIMESTAMP", *b"0000");
    // From the user, from a file, or pinned while it is on the clipboard: the same entry.
    assert_eq!(setup.engine.add(noted.clone(), None).unwrap(), id);
    setup.fake.copy(noted.clone());
    assert_eq!(setup.engine.capture().unwrap(), id);
    assert_eq!(setup.texts(), ["text"]);
    assert_eq!(setup.engine.content(id).unwrap(), Content::text("text"));

    setup.fake.set(&noted, false).unwrap();
    assert_eq!(setup.fake.paste(), Content::text("text"));
    assert_eq!(setup.fake.current().unwrap().content, Content::text("text"));
}

#[test]
fn a_secret_that_is_put_back_stays_one() {
    let fake = Fake::new();
    let secret = Content::text("x").with(content::KDE_SECRET, *b"secret");
    fake.set(&secret, false).unwrap();
    assert!(fake.puts()[0].passing);
    assert!(fake.current().unwrap().sensitive);
}

/// Whether the text is in any file of the history.
fn is_on_disk(dir: &Path, text: &str) -> bool {
    dir.read_dir().unwrap().flatten().any(|file| {
        let path = file.path();
        if path.is_dir() {
            return is_on_disk(&path, text);
        }
        let data = std::fs::read(path).unwrap();
        data.windows(text.len()).any(|part| part == text.as_bytes())
    })
}

/// A folder with a secret in an index that is damaged and in a file that belongs to it.
fn damaged() -> TempDir {
    let setup = Setup::new(Config::default());
    setup.copy("hunter2");
    setup.copy(&"a long text with hunter2 in it\n".repeat(1000));
    let index = setup.index();
    let Setup { dir, engine, .. } = setup;
    drop(engine);
    let good = std::fs::read_to_string(&index).unwrap();
    std::fs::write(&index, &good[..good.len() - 20]).unwrap();
    // A crash while it was saved left this.
    let temporary = dir.path().join("clipboard/.rizzy-deck-abc.tmp");
    std::fs::write(temporary, "hunter2").unwrap();
    dir
}

#[test]
fn clearing_and_the_memory_mode_leave_nothing_of_a_damaged_history() {
    let options = |dir: &TempDir, in_memory| {
        let config = Config {
            in_memory,
            ..Config::default()
        };
        Options::new(dir.path().join("clipboard"), config)
    };
    let dir = damaged();
    let (engine, aside) = Engine::open(options(&dir, false)).unwrap();
    assert!(aside.is_some() && engine.has_damaged_index());
    assert!(is_on_disk(dir.path(), "hunter2"));
    engine.clear(false).unwrap();
    assert!(!engine.has_damaged_index());
    assert!(!is_on_disk(dir.path(), "hunter2"));

    let dir = damaged();
    let (engine, _) = Engine::open(options(&dir, false)).unwrap();
    engine.configure(options(&dir, true).config).unwrap();
    assert!(!is_on_disk(dir.path(), "hunter2"));

    let dir = damaged();
    let (_engine, aside) = Engine::open(options(&dir, true)).unwrap();
    assert_eq!(aside, None, "it is gone");
    assert!(!is_on_disk(dir.path(), "hunter2"));
}

#[test]
fn saved_passwords_do_not_stay_in_what_a_crash_left() {
    let leave = |dir: &Path| {
        let file = dir.join("clipboard/.rizzy-deck-abc.tmp");
        std::fs::write(file, "hunter2").unwrap();
    };
    let setup = Setup::new(passwords(Passwords::Always));
    leave(setup.dir.path());
    let default = passwords(Passwords::UntilQuit);
    setup.engine.configure(default.clone()).unwrap();
    assert!(!is_on_disk(setup.dir.path(), "hunter2"));
    // Or at the next start, if the setting changed meanwhile.
    leave(setup.dir.path());
    let setup = setup.again(default);
    assert!(!is_on_disk(setup.dir.path(), "hunter2"));
}

#[test]
fn a_damaged_index_can_be_deleted_alone() {
    let dir = damaged();
    let options = || Options::new(dir.path().join("clipboard"), passwords(Passwords::Always));
    let (engine, _) = Engine::open(options()).unwrap();
    engine.add(Content::text("new"), None).unwrap();
    let long = "another long text\n".repeat(1000);
    engine.add(Content::text(long.clone()), None).unwrap();
    // It is the user's to repair, so this setting does not delete it.
    engine.configure(Config::default()).unwrap();
    assert!(engine.has_damaged_index() && is_on_disk(dir.path(), "hunter2"));

    engine.delete_damaged_index().unwrap();
    assert!(!engine.has_damaged_index() && !is_on_disk(dir.path(), "hunter2"));
    drop(engine);
    let (engine, _) = Engine::open(options()).unwrap();
    let list = engine.snapshot().entries;
    assert_eq!(engine.text_of(&list[0]).unwrap(), long);
    assert_eq!(list[1].text, "new");
}

#[test]
fn what_is_wrong_with_an_index_is_said_without_its_texts() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("index.json");
    for broken in [
        r#"{"version": 1, "history": {"next": 1, "tabs": "hunter2"}}"#,
        r#"{"version": "hunter2"}"#,
        "hunter2",
    ] {
        std::fs::write(&index, broken).unwrap();
        let options = Options::new(dir.path(), Config::default());
        let (_, aside) = Engine::open(options).unwrap();
        let reason = aside.unwrap().reason;
        assert!(reason.contains("line 1"), "{reason}");
        assert!(!reason.contains("hunter2"), "{reason}");
    }
}

#[test]
fn what_was_cleared_does_not_come_back_with_an_undo() {
    let setup = Setup::new(Config::default());
    setup.copy("a");
    setup.copy("b");
    let removed = setup.engine.remove(&[setup.list()[0].id]);
    setup.engine.clear(true).unwrap();
    setup.engine.restore(removed);
    assert_eq!(setup.texts(), [""; 0]);
}

#[test]
fn a_backend_can_be_replaced_after_it_was_lost() {
    let setup = Setup::new(Config::default());
    setup.fake.lose();
    setup.copy("unseen");
    let other = Fake::new();
    setup.engine.attach(Arc::new(other.clone())).unwrap();
    other.copy(Content::text("seen"));
    assert_eq!(setup.texts(), ["seen"]);
}

const A_WHILE: Duration = Duration::from_secs(60);

#[test]
fn only_the_next_copy_is_skipped_and_nobody_is_told() {
    let setup = Setup::new(Config::default());
    let events = setup.engine.subscribe();
    let before = setup.fake.changes();
    let skip = setup.engine.skip_next(A_WHILE);
    setup.copy("asked for");
    // The application fills the clipboard once more, for another format.
    setup.copy("asked for");
    assert!(setup.texts().is_empty());
    assert!(setup.fake.asked().is_empty(), "it is not even read");
    assert!(setup.fake.changes() > before);
    assert!(events.is_empty());
    assert_eq!(setup.engine.status().skipped, None);

    std::thread::sleep(SAME_COPY + Duration::from_millis(20));
    setup.copy("by the user");
    drop(skip);
    assert_eq!(setup.texts(), ["by the user"]);
}

#[test]
fn copies_are_kept_after_the_time_to_skip_one() {
    let setup = Setup::new(Config::default());
    drop(setup.engine.skip_next(A_WHILE));
    setup.copy("after it was dropped");
    let _skip = setup.engine.skip_next(Duration::from_millis(1));
    std::thread::sleep(Duration::from_millis(5));
    setup.copy("too late for it");
    assert_eq!(setup.texts(), ["too late for it", "after it was dropped"]);
}

#[test]
fn what_is_told_late_is_skipped_by_when_it_was_copied() {
    let setup = Setup::new(Config::default());
    let offer = |at| Offer {
        selection: Selection::Clipboard,
        types: vec![TEXT.to_owned()],
        sensitive: false,
        source: Focus::default(),
        at,
    };
    let wants = |at| {
        !Recorder::wants(&setup.engine.shared, &offer(at))
            .unwrap()
            .is_empty()
    };
    let earlier = Instant::now();
    let first = setup.engine.skip_next(A_WHILE);
    let during_first = Instant::now();
    drop(first);
    let between = Instant::now();
    let second = setup.engine.skip_next(A_WHILE);
    let during_second = Instant::now();
    assert!(wants(earlier), "the user copied it before");
    assert!(!wants(during_first));
    assert!(wants(between) || between == during_second);
    assert!(!wants(during_second));
    drop(second);
}

#[test]
fn a_selection_is_skipped_as_long_as_a_copy_would_be() {
    let config = Config {
        primary: true,
        ..Config::default()
    };
    let setup = Setup::new(config);
    let skip = setup.engine.skip_next(A_WHILE);
    setup.fake.select(Some("one"));
    setup.copy("asked for");
    setup.fake.select(Some("two"));
    assert!(setup.texts().is_empty());
    drop(skip);
    setup.fake.select(Some("three"));
    assert_eq!(setup.texts(), ["three"]);
}

#[test]
fn a_secret_is_skipped_like_everything_else() {
    let setup = Setup::new(passwords(Passwords::Always));
    let _skip = setup.engine.skip_next(A_WHILE);
    copy_secret(&setup, "hunter2");
    assert!(setup.list().is_empty());
}

#[test]
fn changes_count_what_others_copied() {
    let setup = Setup::new(Config::default());
    let fake = &setup.fake;
    let mut last = fake.changes();
    let mut has_changed = || std::mem::replace(&mut last, fake.changes()) != fake.changes();
    setup.copy("one");
    assert!(has_changed());
    setup.copy("one");
    assert!(has_changed(), "the same thing once more");
    fake.set(&Content::text("ours"), false).unwrap();
    assert!(!has_changed());
    fake.copy(Content::text("old").with("application/x-kde-onlyReplaceEmpty", *b"1"));
    assert!(!has_changed(), "a clipboard manager filled it again");
    fake.select(Some("selected"));
    assert!(!has_changed());
    copy_secret(&setup, "hunter2");
    assert!(has_changed());
}

#[test]
fn the_selected_text_is_read_unless_it_is_a_secret_or_too_long() {
    let fake = Fake::new();
    assert_eq!(fake.primary_text().unwrap(), None);
    fake.select(Some("ghbdtn"));
    assert_eq!(fake.primary_text().unwrap().as_deref(), Some("ghbdtn"));
    fake.select(None);
    assert_eq!(fake.primary_text().unwrap(), None);
    fake.copy_as(Content::text("hunter2"), true, None, Selection::Primary);
    let refused = fake.primary_text().unwrap_err();
    assert!(matches!(
        refused,
        ClipboardError::NotKept(Skipped::Sensitive)
    ));
    fake.select(Some(&"a".repeat(crate::backend::MAX_SELECTED + 1)));
    let refused = fake.primary_text().unwrap_err();
    assert!(matches!(
        refused,
        ClipboardError::NotKept(Skipped::TooLarge)
    ));
}
