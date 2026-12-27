//! Icons.
//!
//! The complete Lucide catalog, about 1 MB. Anything that shows an icon names it by its Lucide file
//! name without the extension, such as "sliders-horizontal" (<https://lucide.dev/icons>), so a page
//! or a command that needs another one has nothing to register.

use gpui_kit::SharedString;

/// Every icon of the application, for `with_assets`.
pub use gpui_kit::assets::AllAssets as Assets;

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
    // Icons are written in small letters, which other texts are not.
    names.retain(|name| {
        (name.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AssetSource as _;

    #[test]
    fn has_icons_nobody_listed() {
        for name in ["search", "sliders-horizontal", "puzzle", "drum", "webcam"] {
            assert!(Assets.load(&icon_path(name)).unwrap().is_some(), "{name}");
        }
        assert!(Assets.load("icons/nope.svg").is_err());
    }
}
