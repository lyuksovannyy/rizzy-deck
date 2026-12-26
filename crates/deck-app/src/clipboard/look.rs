//! Entries in words and icons.

use super::spoiler::Veil;
use deck_clipboard::{Entry, Kind};
use gpui_kit::SharedString;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// How much of a text a row shows at most, in characters. More does not fit into any window.
const ROW_TEXT: usize = 200;

/// How many bytes of a text are looked at for a row. With line breaks and indentation there have to be
/// more of them than are shown.
const ROW_BYTES: usize = 4096;

/// What an entry is called: its kind, or that it is a password.
pub fn kind_name(entry: &Entry) -> &'static str {
    match entry.is_secret() {
        true => "Password",
        false => entry.kind.name(),
    }
}

/// The Lucide name of the icon of an entry.
pub fn icon_of(entry: &Entry) -> &'static str {
    match entry.is_secret() {
        true => SECRET_ICON,
        false => kind_icon(entry.kind),
    }
}

const SECRET_ICON: &str = "key-round";

fn kind_icon(kind: Kind) -> &'static str {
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

/// What the filter shows.
pub fn kinds(kind: Option<Kind>) -> &'static str {
    kind.map_or("All kinds", plural)
}

/// What an entry holds, in one line, as far as it may be read.
pub fn content_line(entry: &Entry, veil: &Veil) -> String {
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
        Kind::Text | Kind::Link | Kind::Color => one_line(&veil.text(entry, ROW_BYTES).text),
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

/// The name of an entry: its note if it has one, else what it holds, as far as it may be read.
pub fn title_of(entry: &Entry, veil: &Veil) -> SharedString {
    if entry.note.is_empty() {
        content_line(entry, veil).into()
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

/// Terminals and code editors by the names that entries have for them.
const CODING: [&str; 21] = [
    "alacritty",
    "code",
    "codium",
    "emacs",
    "foot",
    "ghostty",
    "gnome terminal",
    "intellij",
    "jetbrains",
    "kitty",
    "konsole",
    "neovide",
    "ptyxis",
    "sublime text",
    "terminal",
    "vim",
    "vscode",
    "vscodium",
    "wezterm",
    "yakuake",
    "zed",
];

/// Whether a text reads better in a font whose letters are all as wide: code, commands, and what
/// comes from a terminal.
pub fn is_code(text: &str, app: Option<&str>) -> bool {
    let text = text.trim_end();
    let app = app.unwrap_or_default().to_lowercase();
    if CODING.iter().any(|name| app == *name) {
        return true;
    }
    let is_pair = |open, close| text.trim_start().starts_with(open) && text.ends_with(close);
    if is_pair('{', '}') || is_pair('[', ']') {
        return true;
    }
    let lines: Vec<_> = (text.lines().take(100))
        .filter(|line| !line.trim().is_empty())
        .collect();
    let is_coded = |line: &&&str| {
        let line = line.trim_end();
        line.starts_with("    ")
            || line.starts_with('\t')
            || line.ends_with(['{', '}', ';', '\\'])
            || line.ends_with("=>")
            || line.contains("();")
            || line.contains("</")
    };
    let coded = lines.iter().filter(is_coded).count();
    lines.len() > 1 && coded * 2 >= lines.len()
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
        for icon in Kind::ALL.map(kind_icon).into_iter().chain([SECRET_ICON]) {
            let path = crate::assets::icon_path(icon);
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
    fn code_is_told_from_prose() {
        for (text, app) in [
            ("fn main() {\n    println!();\n}", None),
            ("{\"a\": 1}", Some("Kate")),
            ("ls -l", Some("Konsole")),
            ("<ul>\n  <li>a</li>\n</ul>", None),
        ] {
            assert!(is_code(text, app), "{text}");
        }
        for (text, app) in [
            ("Ana Meyer\n12 Harbour Street\n20457 Hamburg", Some("Kate")),
            ("Notes\n  - one\n  - two", None),
            ("one line;", None),
            ("", None),
        ] {
            assert!(!is_code(text, app), "{text}");
        }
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
