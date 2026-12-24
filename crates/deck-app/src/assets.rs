//! Icons.
//!
//! The Kit's default icons plus the ones this application needs from the same catalog (Lucide). A
//! command names its icon by file name without the extension, such as "sliders-horizontal"; add the
//! icon to `Extra` when it is not part of the default set, or nothing is drawn.

use gpui_kit::assets::{Assets as KitAssets, icon_assets};
use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

icon_assets!(
    Extra,
    [
        AppWindow,
        ArrowLeft,
        ArrowRight,
        ArrowUpDown,
        Blend,
        Calculator,
        CircleDot,
        Command,
        CornerDownLeft,
        EyeOff,
        FolderOpen,
        Keyboard,
        KeyboardMusic,
        Moon,
        Music,
        Palette,
        Plus,
        Power,
        Puzzle,
        RotateCcw,
        Search,
        SearchX,
        Settings,
        SlidersHorizontal,
        SlidersVertical,
        Sparkles,
        Sun,
        SunMoon,
        SwatchBook,
        Trash,
        Video,
        Wand,
        Workflow,
        X,
        Zap,
    ]
);

/// Every icon of the application.
#[derive(Debug, Clone, Copy, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Extra.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => KitAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = KitAssets.list(path)?;
        all.extend(Extra.list(path)?);
        all.sort();
        all.dedup();
        Ok(all)
    }
}

/// The path of an icon named as in Lucide.
pub fn icon_path(name: &str) -> SharedString {
    format!("icons/{name}.svg").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_the_default_and_the_extra_icons() {
        for name in ["search", "sliders-horizontal", "puzzle"] {
            assert!(Assets.load(&icon_path(name)).unwrap().is_some(), "{name}");
        }
        assert!(Assets.load("icons/nope.svg").is_err());
    }
}
