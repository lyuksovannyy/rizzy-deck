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
