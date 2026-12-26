//! Entries in words and icons.

use deck_clipboard::{Entry, Kind};
use gpui_kit::SharedString;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// How much of a text a row shows at most, in characters. More does not fit into any window.
const ROW_TEXT: usize = 200;

/// The Lucide name of the icon of a kind.
pub fn icon_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "text-align-start",
        Kind::Link => "link",
        Kind::Image => "image",
        Kind::Files => "files",
        Kind::Color => "palette",
    }
}

/// What the filter for a kind is called.
pub fn plural(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "Text",
        Kind::Link => "Links",
        Kind::Image => "Images",
        Kind::Files => "Files",
        Kind::Color => "Colors",
    }
}

/// What an entry holds, in one line.
pub fn content_line(entry: &Entry) -> String {
    match entry.kind {
        Kind::Image => match &entry.picture {
            Some(picture) => format!("Image, {} \u{d7} {}", picture.width, picture.height),
            None => "Image".to_owned(),
        },
        Kind::Files => {
            let names: Vec<_> = entry.text.lines().map(file_name).collect();
            match names.as_slice() {
                [one] => (*one).to_owned(),
                several => format!("{} files: {}", several.len(), several.join(", ")),
            }
        }
        Kind::Text | Kind::Link | Kind::Color => one_line(&entry.text),
    }
}

/// The first words of a text in one line.
fn one_line(text: &str) -> String {
    let mut line = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        if count > 0 {
            line.push(' ');
        }
        for char in word.chars().take(ROW_TEXT - count.min(ROW_TEXT)) {
            line.push(char);
            count += 1;
        }
        count += 1;
        if count >= ROW_TEXT {
            line.push('\u{2026}');
            break;
        }
    }
    line
}

/// The name of an entry: its note if it has one, else what it holds.
pub fn title_of(entry: &Entry) -> SharedString {
    if entry.note.is_empty() {
        content_line(entry).into()
    } else {
        one_line(&entry.note).into()
    }
}

/// The last part of a path as the history writes it.
pub fn file_name(path: &str) -> &str {
    let name = Path::new(path).file_name().and_then(|name| name.to_str());
    name.unwrap_or(path)
}

/// Now, in seconds since 1970.
pub fn now() -> u64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    time.map_or(0, |time| time.as_secs())
}

/// How long ago something was.
pub fn ago(then: u64, now: u64) -> String {
    let count = |count: u64, one: &str| match count {
        1 => format!("1 {one} ago"),
        _ => format!("{count} {one}s ago"),
    };
    match now.saturating_sub(then) {
        0..60 => "just now".to_owned(),
        age @ 60..3600 => format!("{} min ago", age / 60),
        age @ 3600..86_400 => format!("{} h ago", age / 3600),
        age @ 86_400..2_592_000 => count(age / 86_400, "day"),
        age @ 2_592_000..31_536_000 => count(age / 2_592_000, "month"),
        age => count(age / 31_536_000, "year"),
    }
}

/// How much something takes.
pub fn bytes(size: u64) -> String {
    let scaled = |unit: f64, name: &str| {
        let value = size as f64 / unit;
        match value < 10.0 {
            true => format!("{value:.1} {name}"),
            false => format!("{value:.0} {name}"),
        }
    };
    match size {
        0..1000 => format!("{size} B"),
        1000..1_000_000 => scaled(1e3, "KB"),
        1_000_000..1_000_000_000 => scaled(1e6, "MB"),
        _ => scaled(1e9, "GB"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_an_icon() {
        use gpui_kit::AssetSource as _;
        for kind in Kind::ALL {
            let path = crate::assets::icon_path(icon_of(kind));
            assert!(crate::assets::Assets.load(&path).is_ok(), "{path}");
        }
    }

    #[test]
    fn a_long_text_is_cut_to_one_line() {
        assert_eq!(one_line("  a\n\tb  c "), "a b c");
        let long = one_line(&"word ".repeat(1000));
        assert!(long.chars().count() <= ROW_TEXT + 2, "{}", long.len());
        assert!(long.ends_with('…'));
        assert!(one_line(&"ä".repeat(5000)).chars().count() <= ROW_TEXT + 2);
    }

    #[test]
    fn ages_and_sizes_are_short() {
        assert_eq!(ago(100, 100), "just now");
        // The clock was set back.
        assert_eq!(ago(200, 100), "just now");
        assert_eq!(ago(0, 300), "5 min ago");
        assert_eq!(ago(0, 90_000), "1 day ago");
        assert_eq!(ago(0, 5_300_000), "2 months ago");
        assert_eq!(ago(0, 63_100_000), "2 years ago");
        assert_eq!(bytes(12), "12 B");
        assert_eq!(bytes(1500), "1.5 KB");
        assert_eq!(bytes(3_000_000), "3.0 MB");
        assert_eq!(bytes(34_000_000), "34 MB");
    }
}
