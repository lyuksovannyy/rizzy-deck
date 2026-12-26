//! Measures how long a large history takes to open, search, change and save.
//!
//! `cargo run --release -p deck-clipboard --example load -- 50000`

use deck_clipboard::content::{Content, HTML};
use deck_clipboard::{Config, Engine, Search};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let count: usize = match std::env::args().nth(1) {
        Some(count) => count.parse()?,
        None => 10_000,
    };
    let dir = std::env::temp_dir().join(format!("rizzy-deck-load-{}", std::process::id()));
    let mut config = Config::default();
    config.limits.entries = count;
    let options = || deck_clipboard::Options::new(&dir, config.clone());

    let (engine, _) = Engine::open(options())?;
    // Written as an import, because adding one by one would trim after each.
    let file = dir.join("import.json");
    let entries: Vec<_> = (0..count)
        .map(|index| {
            let text = format!(
                "Entry {index}: the quick brown fox jumps over the lazy dog, https://example.com/{index}"
            );
            let html = (index % 500 == 0).then(|| format!(r#",{{"mime":"{HTML}","text":"<b>{index}</b>"}}"#));
            let html = html.unwrap_or_default();
            format!(r#"{{"formats":[{{"mime":"text/plain;charset=utf-8","text":"{text}"}}{html}]}}"#)
        })
        .collect();
    let entries = entries.join(",");
    std::fs::write(
        &file,
        format!(r#"{{"format":"rizzy-deck-clipboard","version":1,"entries":[{entries}]}}"#),
    )?;
    let start = Instant::now();
    engine.import(&file)?;
    println!("import of {count}: {:?}", start.elapsed());
    let ids: Vec<_> = engine.snapshot().tabs[0]
        .pinned
        .iter()
        .map(|e| e.id)
        .collect();
    let start = Instant::now();
    engine.set_pinned(&ids, false);
    println!("unpin all: {:?}", start.elapsed());
    let start = Instant::now();
    engine.flush();
    println!("save: {:?}", start.elapsed());
    drop(engine);
    let size = std::fs::metadata(dir.join("index.json"))?.len();

    let start = Instant::now();
    let (engine, _) = Engine::open(options())?;
    println!("open ({} KB): {:?}", size / 1024, start.elapsed());
    let start = Instant::now();
    let snapshot = engine.snapshot();
    println!("snapshot: {:?}", start.elapsed());
    for query in ["fox", "qbf", "example.com/777", "nothing like this"] {
        let query = query.to_owned();
        let search = Search { query, kind: None };
        let start = Instant::now();
        let found = search.run(&snapshot.tabs[0]).entries.len();
        println!(
            "search {:?}: {found} in {:?}",
            search.query,
            start.elapsed()
        );
    }
    let start = Instant::now();
    engine.add(Content::text("one more"), None)?;
    println!("add: {:?}", start.elapsed());
    drop(engine);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}
