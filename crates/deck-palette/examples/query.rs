//! Runs queries against this machine's programs and browsers and prints what a UI would show.
//!
//! `cargo run -p deck-palette --example query -- "fire" "g rust la"`; with `--enter` first, it also
//! does what Enter does on the first row of the last query.

use deck_core::prelude::*;
use deck_palette::{Accessory, Palette, PaletteDeps, Results};
use std::time::{Duration, Instant};

fn main() {
    let mut inputs: Vec<String> = std::env::args().skip(1).collect();
    let enter = inputs.first().is_some_and(|arg| arg == "--enter");
    if enter {
        inputs.remove(0);
    }
    let paths = Paths::with_root(std::env::temp_dir().join("deck-palette-example"));
    let settings = SettingsStore::in_memory();
    let deps = PaletteDeps::system(settings, CommandRegistry::new(), &paths);

    let start = Instant::now();
    deps.apps.refresh();
    println!("{} apps in {:?}", deps.apps.get().len(), start.elapsed());
    let start = Instant::now();
    deps.browsers.refresh();
    println!("browsers in {:?}:", start.elapsed());
    for browser in deps.browsers.get().iter() {
        println!(
            "  {} ({}, {:?}{})",
            browser.name,
            browser.id,
            browser.family,
            if browser.is_default { ", default" } else { "" }
        );
    }

    let palette = Palette::new(deps);
    let updates = palette.updates();
    let mut last = None;
    for input in &inputs {
        let start = Instant::now();
        let mut results = palette.query(input);
        println!("\n> {input}   ({:?})", start.elapsed());
        while results.pending {
            match updates.recv_timeout(Duration::from_secs(5)) {
                Ok(newer) if newer.generation == results.generation => results = newer,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        print(&results);
        last = results.items.into_iter().next();
    }
    if let (true, Some(item)) = (enter, last) {
        println!("\n{:?}", palette.choose(&item, &item.primary.action));
    }
}

fn print(results: &Results) {
    for (section, items) in results.sections() {
        println!("  {}", section.title());
        for item in items {
            let accessories = item.accessories.iter().map(|accessory| match accessory {
                Accessory::Text(text) => text.clone(),
                Accessory::Tag(tag) => format!("[{tag}]"),
                Accessory::Shortcut(shortcut) => shortcut.to_string(),
            });
            println!(
                "    {:5.1} {} - {}  {}  {:?}  +{}",
                item.score,
                item.title,
                item.subtitle,
                accessories.collect::<Vec<_>>().join(" "),
                item.icon,
                item.secondary.len()
            );
        }
    }
}
