//! Tries the real clipboard of the session it runs in: **it replaces what is on it**.
//!
//! Run it only inside a session of its own, such as the one that `scripts/clipboard-session.sh`
//! starts. It refuses to run without `RIZZY_DECK_CLIPBOARD_TEST=1`, which that script sets.
//!
//! It starts itself as other applications: `hold <what>` copies and stays the owner, `paste` prints
//! what it gets. `lost` waits until the compositor or the X server is gone and says so.

use deck_clipboard::backend::{self, Backend};
use deck_clipboard::content::{Content, HTML, PNG, TEXT, URIS, uris_of};
use deck_clipboard::{Config, Engine, Event, Kind, Options, Passwords, Skipped};
use std::io::Read as _;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn main() -> Outcome {
    if std::env::var_os("RIZZY_DECK_CLIPBOARD_TEST").is_none_or(|value| value != "1") {
        return Err("this replaces the clipboard; run scripts/clipboard-session.sh".into());
    }
    env_logger::init();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["hold", what] => return hold(what),
        ["paste"] => return paste(),
        ["lost"] => return lost(),
        _ => {}
    }
    let dir = std::env::temp_dir().join(format!("rizzy-deck-session-{}", std::process::id()));
    let mut config = Config::default();
    config.keep.max_text = 5_000_000;
    let (engine, _) = Engine::open(Options::new(&dir, config))?;
    let ours: Arc<dyn Backend> = backend::open()?.into();
    println!("recording through {}", ours.name());
    engine.attach(ours.clone())?;
    let outcome = check(&engine, &*ours);
    engine.stop();
    std::fs::remove_dir_all(&dir)?;
    outcome
}

/// Three million bytes, more than any pipe or X11 request holds.
fn long() -> String {
    "0123456789\n".repeat(280_000)
}

fn image() -> Vec<u8> {
    let image = image::RgbImage::from_fn(800, 600, |x, y| image::Rgb([x as u8, y as u8, 9]));
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("writing to memory");
    png.into_inner()
}

fn content(what: &str) -> Content {
    match what {
        "text" => Content::text("plain Grüße"),
        "rich" => Content::text("bold").with(HTML, *b"<b>bold</b>"),
        "long" => Content::text(long()),
        "image" => Content::new().with(PNG, image()),
        "huge" => Content::new().with(PNG, vec![7; 70_000_000]),
        "files" => Content::new().with(URIS, uris_of(&["/tmp/a b"]).into_bytes()),
        _ => Content::text("hunter2"),
    }
}

fn hold(what: &str) -> Outcome {
    let backend = backend::open()?;
    let put = backend.set(&content(what), what == "secret")?;
    println!("ready");
    let until = Instant::now() + Duration::from_secs(20);
    while backend.has(put) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn paste() -> Outcome {
    let current = backend::open()?.current()?;
    for format in current.content.formats() {
        println!("{} {}", format.data.len(), format.mime);
    }
    Ok(())
}

fn lost() -> Outcome {
    let dir = tempfile::tempdir()?;
    let (engine, _) = Engine::open(Options::new(dir.path(), Config::default()))?;
    let events = engine.subscribe();
    engine.attach(backend::open()?.into())?;
    println!("watching");
    while !matches!(
        events.recv_timeout(Duration::from_secs(20))?,
        Event::Lost(_)
    ) {}
    println!("lost; again: {}", backend::open().is_ok());
    engine.stop();
    println!("stopped");
    Ok(())
}

fn run(arguments: &[&str]) -> Outcome<Child> {
    let mut command = Command::new(std::env::current_exe()?);
    Ok(command.args(arguments).stdout(Stdio::piped()).spawn()?)
}

/// Lets another process copy.
fn copy(what: &str) -> Outcome<Child> {
    let mut child = run(&["hold", what])?;
    let mut ready = [0; 6];
    let output = child.stdout.as_mut().ok_or("no output")?;
    output.read_exact(&mut ready)?;
    Ok(child)
}

/// What another process gets when it pastes, as "<size> <type>" lines.
fn pasted() -> Outcome<String> {
    let child = run(&["paste"])?;
    let output = child.wait_with_output()?;
    Ok(String::from_utf8(output.stdout)?)
}

fn expect(what: &str, holds: bool) -> Outcome {
    println!("{} {what}", if holds { "ok  " } else { "FAIL" });
    if holds { Ok(()) } else { Err(what.into()) }
}

fn check(engine: &Engine, ours: &dyn Backend) -> Outcome {
    let events = engine.subscribe();
    let news = |wait: u64| {
        let until = Instant::now() + Duration::from_millis(wait);
        while let Ok(event) = events.recv_deadline(until) {
            if event == Event::Changed {
                return true;
            }
        }
        false
    };
    let kinds = [
        ("text", Kind::Text),
        ("rich", Kind::Text),
        ("long", Kind::Text),
        ("image", Kind::Image),
        ("files", Kind::Files),
    ];
    let mut holders = Vec::new();
    for (what, kind) in kinds {
        let start = Instant::now();
        holders.push(copy(what)?);
        expect(&format!("{what}: recorded"), news(5000))?;
        let entry = engine.snapshot().entries[0].clone();
        let is_same = match kind {
            Kind::Files => engine.content_of(&entry)?.files() == content(what).files(),
            _ => engine.content_of(&entry)? == content(what),
        };
        expect(
            &format!("{what}: the same formats"),
            is_same && entry.kind == kind,
        )?;
        println!("     after {:?}", start.elapsed());
    }
    holders.push(copy("secret")?);
    expect("secret: recorded", news(5000))?;
    let entry = engine.snapshot().entries[0].clone();
    let is_hidden = entry.is_secret() && entry.text.is_empty();
    expect("secret: hidden", is_hidden)?;
    let put = ours.set(&engine.content_of(&entry)?, false)?;
    let is_marked = ours.has(put) && ours.current()?.sensitive;
    expect("secret: marked again when it is put back", is_marked)?;
    drop(engine.remove(&[entry.id]));
    let none = Config {
        passwords: Passwords::Never,
        ..engine.config()
    };
    engine.configure(none)?;
    news(700);
    holders.push(copy("secret")?);
    expect("secret: not recorded if none are wanted", !news(700))?;
    expect("secret: refused", {
        matches!(
            engine.capture(),
            Err(deck_clipboard::ClipboardError::NotKept(Skipped::Sensitive))
        )
    })?;

    let entries = engine.snapshot().entries.clone();
    for (entry, (what, _)) in entries.iter().rev().zip(kinds) {
        let content = engine.content_of(entry)?;
        let put = ours.set(&content, false)?;
        expect(&format!("{what}: put back"), ours.has(put))?;
        let since = Instant::now();
        let pasted = pasted()?;
        let complete = (content.formats().iter())
            .all(|format| pasted.contains(&format!("{} {}\n", format.data.len(), format.mime)));
        expect(&format!("{what}: pasted elsewhere, whole"), complete)?;
        let was_read = ours.wait_until_read(since, Duration::from_secs(1));
        expect(&format!("{what}: known to be read"), was_read)?;
    }
    expect("own content: not recorded again", !news(700))?;

    // A copy that the application asks for itself.
    let changes = ours.changes();
    ours.set(&Content::text("ours"), false)?;
    expect("changes: not by own content", ours.changes() == changes)?;
    let skip = engine.skip_next(Duration::from_secs(5));
    holders.push(copy("text")?);
    expect("skipped: not recorded", !news(700))?;
    expect("skipped: a change all the same", ours.changes() > changes)?;
    drop(skip);
    let changes = ours.changes();
    holders.push(copy("text")?);
    expect("after the skipped one: recorded", news(5000))?;
    expect("the same text again: a change", ours.changes() > changes)?;

    // Pasting something and putting the old content back.
    holders.push(copy("rich")?);
    news(1000);
    let old = ours.current()?;
    let is_whole = old.is_whole() && old.content.get(TEXT).is_some();
    expect("restore: saved", is_whole)?;
    let passing = ours.set(&Content::text("passing"), true)?;
    let back = ours.set(&old.content, old.sensitive)?;
    expect(
        "restore: the puts are told apart",
        !ours.has(passing) && ours.has(back),
    )?;
    let restored = pasted()?;
    let is_back = restored.contains("4 text/plain") && restored.contains("11 text/html");
    expect("restore: the old formats are back", is_back)?;
    holders.push(copy("text")?);
    news(1000);
    expect("another copy: no longer ours", !ours.has(back))?;
    // Too much to keep a copy of, so it cannot be put back.
    holders.push(copy("huge")?);
    news(1000);
    let huge = ours.current()?;
    let is_told = !huge.is_whole() && huge.content.get(PNG).is_none();
    expect("a huge image: known not to be whole", is_told)?;
    for mut holder in holders {
        let _ = holder.kill();
        holder.wait()?;
    }
    Ok(())
}
