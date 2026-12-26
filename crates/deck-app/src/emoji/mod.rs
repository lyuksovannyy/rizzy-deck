//! The emoji picker: every emoji, the characters of Unicode that work like icons, and the query in
//! other letters.
//!
//! What there is to pick, and the search over it, is in [`deck_emoji`]. [`EmojiPicker`] shows it.
//! It is used twice: in a window of its own over the other applications, which hands what is picked
//! to them (see [`crate::services::deliver()`]), and on the page of the main window, which copies it.
//!
//! What was picked is kept by [`crate::services::Emoji`].

mod forms;
mod glyphs;
mod layout;
mod view;

pub use glyphs::{Coverage, Drawn, look};
pub use view::{EmojiPicker, PickerEvent, Place};

use gpui_kit::App;

/// What the picker shows when it opens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmojiStart {
    /// The category to begin at, by [`deck_emoji::Category::id`].
    pub category: Option<String>,
    /// Whether to put the selected or copied text into the search field, to write it in another
    /// style.
    pub style_text: bool,
}

/// Registers the font and the keys of the picker.
pub fn install(cx: &mut App) {
    glyphs::install(cx);
    view::bind_keys(cx);
}

/// The Lucide icon of a category or section.
pub(crate) fn category_icon(id: &str) -> &'static str {
    match id {
        "recent" | "frequent" => "clock",
        "smileys" => "face-slightly-smiling",
        "people" => "hand",
        "nature" => "leaf",
        "food" => "utensils",
        "travel" => "plane",
        "activities" => "trophy",
        "objects" => "lightbulb",
        "signs" => "heart",
        "flags" => "flag",
        "arrows" => "arrow-right",
        "math" => "sigma",
        "box" => "table",
        "geometric" => "shapes",
        "symbols" => "asterisk",
        "dingbats" => "scissors",
        "currency" => "dollar-sign",
        "punctuation" => "quote",
        "letterlike" => "copyright",
        "small" => "superscript",
        "greek" => "omega",
        "latin" => "case-sensitive",
        "music" => "music",
        "games" => "dices",
        "braille" => "grip-vertical",
        "enclosed" => "circle-parking",
        "kaomoji" => "face-grinning",
        _ => "type",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{Assets, icon_path};
    use deck_emoji::Catalog;
    use gpui_kit::AssetSource as _;

    #[test]
    fn every_category_has_an_icon_of_its_own() {
        let mut seen = std::collections::HashSet::new();
        for category in Catalog::get().categories() {
            let icon = category_icon(category.id);
            assert!(Assets.load(&icon_path(icon)).unwrap().is_some(), "{icon}");
            assert!(seen.insert(icon), "{icon} twice");
            assert_ne!(icon, "type", "{}", category.id);
        }
    }
}
