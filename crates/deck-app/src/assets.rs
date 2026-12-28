//! Icons.
//!
//! The complete Lucide catalog, about 1 MB. Anything that shows an icon names it by its Lucide file
//! name without the extension, such as "sliders-horizontal" (<https://lucide.dev/icons>), so a page
//! or a command that needs another one has nothing to register.
//!
//! Lucide has no brands. The [marks](Mark) of Shazam and the music providers are beside it, in
//! `assets/marks`, where `NOTICE.txt` says where they come from.

use gpui_kit::assets::AllAssets;
use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

/// Every icon of the application, for `with_assets`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Mark::ALL.iter().find(|mark| mark.path == path) {
            Some(mark) => Ok(Some(Cow::Borrowed(mark.drawing))),
            None => AllAssets.load(path),
        }
    }

    /// Without the marks, which nobody can choose for something else.
    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        AllAssets.list(path)
    }
}

/// The mark of somebody else, in one color like an icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// Whose it is. For a music provider, its id.
    id: &'static str,
    path: &'static str,
    drawing: &'static [u8],
}

macro_rules! mark {
    ($id:literal) => {
        Mark {
            id: $id,
            path: concat!("marks/", $id, ".svg"),
            drawing: include_bytes!(concat!("../assets/marks/", $id, ".svg")),
        }
    };
}

impl Mark {
    /// The one of Shazam, which is no music provider.
    pub const SHAZAM: Self = mark!("shazam");

    const ALL: [Self; 10] = [
        Self::SHAZAM,
        mark!("apple-music"),
        mark!("bandcamp"),
        mark!("deezer"),
        mark!("genius"),
        mark!("soundcloud"),
        mark!("spotify"),
        mark!("tidal"),
        mark!("youtube"),
        mark!("youtube-music"),
    ];

    /// The one with this id.
    pub fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mark| mark.id == id)
    }

    /// Its path in [`Assets`].
    pub fn path(self) -> SharedString {
        self.path.into()
    }
}

/// The path of an icon named as in Lucide.
pub fn icon_path(name: &str) -> SharedString {
    format!("icons/{name}.svg").into()
}

/// Panics unless there is such an icon.
#[cfg(test)]
pub(crate) fn assert_icon_exists(name: &str) {
    use gpui_kit::AssetSource as _;
    let found = Assets.load(&icon_path(name));
    assert!(found.is_ok_and(|icon| icon.is_some()), "no icon {name:?}");
}

/// Every text in the source of a page that may be the name of an icon: one that a call is given which
/// draws one.
#[cfg(test)]
pub(crate) fn icons_in(source: &str) -> Vec<&str> {
    // Without the tests, which have texts of their own.
    let source = source.split("#[cfg(test)]\nmod tests").next();
    let source = source.unwrap_or_default();
    let calls = [
        "icon(\"",
        ".icon(\"",
        ".with_icon(\"",
        "EmptyState::new(\"",
        "Some(\"",
    ];
    let mut names = Vec::new();
    for call in calls {
        for (at, _) in source.match_indices(call) {
            let rest = &source[at + call.len()..];
            names.extend(rest.split('"').next());
        }
    }
    // The second text of an IconToggle.
    for (at, _) in source.match_indices("IconToggle::new(") {
        let texts: Vec<&str> = source[at..].splitn(5, '"').collect();
        if let [_, _, between, name, _] = texts[..]
            && between.trim() == ","
        {
            names.push(name);
        }
    }
    // The second argument of an `icon_button`, whatever the first one is.
    for (at, call) in source.match_indices("icon_button(") {
        let (mut depth, mut rest) = (0, source[at + call.len()..].char_indices());
        let comma = rest.find(|(_, c)| {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
            depth < 0 || (depth == 0 && *c == ',')
        });
        let second = comma.map(|(comma, _)| source[at + call.len() + comma + 1..].trim_start());
        let name = second.and_then(|second| second.strip_prefix('"')?.split('"').next());
        names.extend(name);
    }
    // Icons are written in small letters, which other texts are not.
    names.retain(|name| {
        (name.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn has_icons_nobody_listed() {
        for name in ["search", "sliders-horizontal", "puzzle", "drum", "webcam"] {
            assert!(Assets.load(&icon_path(name)).unwrap().is_some(), "{name}");
        }
        assert!(Assets.load("icons/nope.svg").is_err());
    }

    #[test]
    fn marks_are_drawn_and_not_offered_as_icons() {
        for mark in Mark::ALL {
            let drawing = Assets.load(&mark.path()).unwrap().unwrap();
            let drawing = std::str::from_utf8(&drawing).unwrap();
            // The theme gives them their color.
            assert!(
                !drawing.contains("fill") && drawing.contains("<path"),
                "{mark:?}"
            );
            assert_eq!(Mark::of(mark.id), Some(mark));
        }
        assert!(
            Assets
                .list("")
                .unwrap()
                .iter()
                .all(|path| !path.contains("marks/"))
        );
    }

    #[test]
    fn icons_are_found_in_a_source() {
        let source = r#"icon("a", 14.0); icon_button(("file", index), "b", "Open"); icon_button(id, name);
            IconToggle::new("mute", "c", "Mute"); icon_button("d", "e", "Close"); "f""#;
        let mut names = icons_in(source);
        names.sort_unstable();
        assert_eq!(names, ["a", "b", "c", "e"]);
    }
}
