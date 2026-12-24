//! Needs the internet: `cargo test -p deck-palette --test network -- --ignored`.
#![cfg(feature = "http")]

use deck_palette::engines;
use deck_palette::providers::{Fetch, HttpFetch, parse_suggestions};

#[test]
#[ignore = "asks the search engines"]
fn the_builtin_engines_give_suggestions() {
    let fetch = HttpFetch::new();
    let mut failed = Vec::new();
    for engine in engines::builtin() {
        let Some(url) = engine.suggest_url("weather to") else {
            continue;
        };
        match fetch.get(&url).and_then(|body| parse_suggestions(&body)) {
            Ok(texts) if texts.is_empty() => failed.push(format!("{}: nothing", engine.name)),
            Ok(texts) => println!("{}: {texts:?}", engine.name),
            Err(error) => failed.push(format!("{}: {error}", engine.name)),
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
