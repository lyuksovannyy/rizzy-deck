//! Compares the tables with the test file of the Unicode standard, which
//! `data/generate.py` stores beside this.

use deck_emoji::{Catalog, Kind, Tone, bare};
use std::collections::{HashMap, HashSet};

/// The sequence, the name and the group of every fully-qualified emoji.
fn standard() -> Vec<(String, &'static str, &'static str)> {
    let mut group = "";
    let mut list = Vec::new();
    for line in include_str!("data/emoji-test.txt").lines() {
        if let Some(name) = line.strip_prefix("# group: ") {
            group = name;
        }
        if !line.contains("; fully-qualified") {
            continue;
        }
        let (codes, rest) = line.split_once(';').unwrap();
        let text = codes.split_whitespace().map(|code| {
            let code = u32::from_str_radix(code, 16).unwrap();
            char::from_u32(code).unwrap()
        });
        // "# 😀 E1.0 grinning face"
        let name = rest.split_once('#').unwrap().1.trim();
        let name = name.splitn(3, ' ').nth(2).unwrap();
        list.push((text.collect(), name, group));
    }
    list
}

/// Every emoji in every form, with its entry.
fn ours() -> Vec<(&'static str, usize)> {
    let entries = Catalog::get().entries().iter().enumerate();
    entries
        .filter(|(_, entry)| entry.kind == Kind::Emoji)
        .flat_map(|(index, entry)| {
            let tones = entry.tones().map(move |variant| (variant.text, index));
            std::iter::once((entry.text(), index)).chain(tones)
        })
        .collect()
}

#[test]
fn every_emoji_is_there_exactly_once() {
    let standard = standard();
    assert_eq!(standard.len(), 3963, "Unicode Emoji 18.0");
    let mut count: HashMap<&str, usize> = HashMap::new();
    for (text, _) in ours() {
        *count.entry(text).or_default() += 1;
    }
    for (text, name, _) in &standard {
        assert_eq!(count.remove(text.as_str()), Some(1), "{text} {name}");
    }
    assert!(count.is_empty(), "not in the standard: {count:?}");
}

#[test]
fn every_emoji_is_in_a_known_group() {
    let catalog = Catalog::get();
    let known: Vec<_> = catalog.categories().iter().map(|it| it.id).collect();
    assert_eq!(
        known,
        [
            "smileys",
            "people",
            "nature",
            "food",
            "travel",
            "activities",
            "objects",
            "signs",
            "flags",
            "arrows",
            "math",
            "box",
            "geometric",
            "symbols",
            "dingbats",
            "currency",
            "punctuation",
            "letterlike",
            "small",
            "greek",
            "latin",
            "music",
            "games",
            "braille",
            "enclosed",
            "kaomoji"
        ]
    );
    // The categories have the names of the standard's groups, so its order is ours.
    let mut order: Vec<&str> = Vec::new();
    for (text, name, group) in standard() {
        if !order.contains(&group) {
            order.push(group);
        }
        let index = catalog.find(&text).unwrap_or_else(|| panic!("{name}"));
        // A variant is listed with its base, which has the same group.
        let place = order.iter().position(|it| *it == group).unwrap();
        assert_eq!(catalog.category_of(index).id, known[place], "{name}");
    }
    for category in catalog.categories() {
        assert!(!category.entries.is_empty(), "{}", category.id);
        assert_ne!(category.id, category.title);
        if category.kind != Kind::Symbol {
            let groups = &category.groups;
            assert_eq!(groups[0].entries.start, category.entries.start);
            assert_eq!(groups.last().unwrap().entries.end, category.entries.end);
        }
    }
}

#[test]
fn variants_belong_to_their_base() {
    let catalog = Catalog::get();
    let entry = |text: &str| catalog.find(text).unwrap();
    let is_tone = |c: &char| ('\u{1f3fb}'..='\u{1f3ff}').contains(c);
    for (text, index) in ours() {
        let own = &catalog.entries()[index];
        let digits = text.chars().filter(is_tone).count();
        assert_eq!(digits > 0, text != own.text(), "{text}");
        // One person keeps the characters of the emoji; two may be spelled out.
        if digits == 1 {
            let without: String = text.chars().filter(|c| !is_tone(c)).collect();
            assert_eq!(bare(&without), bare(own.text()), "{text}");
        }
        if let Some(base) = own.base {
            assert!(catalog.entries()[base].base.is_none());
            assert!(catalog.family(base).contains(&index), "{text}");
        }
    }
    for (variant, base) in [
        ("🏃‍♀️", "🏃"),
        ("🏃‍♂️‍➡️", "🏃"),
        ("👩‍⚕️", "🧑‍⚕️"),
        ("👨‍👩‍👧", "👪"),
        ("👩‍❤️‍💋‍👨", "💏"),
        ("👭", "🧑‍🤝‍🧑"),
        ("🤼‍♀️", "🤼"),
    ] {
        assert_eq!(
            catalog.entries()[entry(variant)].base,
            Some(entry(base)),
            "{variant}"
        );
    }
    let shown = catalog.entries().iter();
    let bases = shown.filter(|entry| entry.kind == Kind::Emoji && entry.base.is_none());
    assert_eq!(bases.count(), 1717);
}

#[test]
fn skin_tones_are_told_apart() {
    let catalog = Catalog::get();
    let entry = |text: &str| &catalog.entries()[catalog.find(text).unwrap()];
    assert_eq!(entry("👋").tones().count(), 5);
    assert_eq!(entry("👋").toned(Tone::Medium), "👋🏽");
    assert_eq!(entry("😀").toned(Tone::Medium), "😀");
    // All the combinations of two people.
    for two in ["🤝", "🧑‍🤝‍🧑", "👭", "💏", "👩‍❤️‍👨"] {
        assert_eq!(entry(two).tones().count(), 25, "{two}");
        let same = entry(two).toned(Tone::Dark);
        assert_ne!(same, two);
        assert!(!same.contains('\u{1f3fb}'), "{same}");
    }
    assert_eq!(
        entry("🤝").name_of("🫱🏻‍🫲🏿"),
        "handshake: light skin tone, dark skin tone"
    );
    assert_eq!(entry("👋").name_of("👋🏿"), "waving hand: dark skin tone");
    assert_eq!(entry("👋").name_of("👋"), "waving hand");
}

#[test]
fn symbols_are_single_characters_without_duplicates() {
    let catalog = Catalog::get();
    let mut seen = HashSet::new();
    let pictures: HashSet<&str> = ours().into_iter().map(|(text, _)| text).collect();
    let mut symbols = 0;
    for entry in catalog.entries() {
        match entry.kind {
            Kind::Emoji => continue,
            Kind::Symbol => {
                symbols += 1;
                assert_eq!(entry.text().chars().count(), 1, "{}", entry.name);
            }
            Kind::Kaomoji => {}
        }
        assert!(seen.insert(entry.text()), "{} twice", entry.text());
        assert!(
            !pictures.contains(entry.text()),
            "{} is an emoji",
            entry.name
        );
        assert!(!entry.name.is_empty());
        let invisible = |c: char| c.is_whitespace() || ('\u{200b}'..='\u{200f}').contains(&c);
        if entry.kind == Kind::Symbol && entry.text().chars().all(invisible) {
            assert!(entry.label.is_some(), "{} cannot be seen", entry.name);
        }
    }
    assert_eq!(symbols, 5673);
}

#[test]
fn categories_begin_with_the_common_characters() {
    let catalog = Catalog::get();
    for (id, beginning) in [
        ("greek", "ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩαβγδεζηθικλμνξοπρςστυφχψω"),
        ("small", "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ⁿⁱ₀₁₂₃₄₅₆₇₈₉"),
        ("arrows", "←→↑↓"),
        ("currency", "$€£¥"),
        ("letterlike", "™"),
    ] {
        let entries = catalog.category(id).unwrap().entries.clone();
        let texts = catalog.entries()[entries].iter().map(|entry| entry.text());
        let first: String = texts.take(beginning.chars().count()).collect();
        assert_eq!(first, beginning, "{id}");
    }
}

#[test]
fn everything_has_a_name_and_emojis_have_shortcodes() {
    let entries = Catalog::get().entries();
    let emojis = entries.iter().filter(|entry| entry.kind == Kind::Emoji);
    let without: Vec<_> = emojis
        .filter(|entry| entry.shortcodes().next().is_none() || entry.version.is_empty())
        .map(|entry| entry.name)
        .collect();
    assert_eq!(without, [""; 0]);
}

/// Prints what a search costs: `cargo test --release -p deck-emoji -- --ignored --nocapture`.
#[test]
#[ignore = "measures time"]
fn how_long_it_takes() {
    let start = std::time::Instant::now();
    let catalog = Catalog::get();
    println!("reading the tables: {:?}", start.elapsed());
    let usage = deck_emoji::Usage::default();
    for query in [
        "h",
        "heart",
        "face with tears",
        "hello world",
        "strwberry",
        "arrow",
    ] {
        let start = std::time::Instant::now();
        let mut found = 0;
        for _ in 0..20 {
            let results = deck_emoji::search(catalog, query, &usage);
            found = results.emojis.len() + results.symbols.len();
        }
        println!("{query:?}: {:?}, {found} found", start.elapsed() / 20);
    }
}
