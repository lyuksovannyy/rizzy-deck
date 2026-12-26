//! The icons of the search engine's rows, as the palette draws them.

use super::file_icon;
use super::model::RowIcon;
use crate::assets::{Assets, icon_path};
use deck_palette::Icon;
use gpui_kit::AssetSource as _;
use std::path::Path;

/// The icon for a row; `fallback` names the one for what has none, or none that can be shown.
pub(super) fn row_icon(icon: Option<&Icon>, fallback: &'static str) -> RowIcon {
    match icon {
        Some(Icon::Symbol(name)) => RowIcon::Named(symbol(name).unwrap_or(fallback.into()).into()),
        // SVG and PNG are what icon themes have; a program may point to anything.
        Some(Icon::Image(path)) if can_draw(path) => RowIcon::File(path.as_path().into()),
        Some(Icon::Emoji(emoji)) => RowIcon::Emoji(emoji.clone().into()),
        Some(Icon::Theme(name)) => match theme::find(name) {
            Some(path) => RowIcon::File(path),
            None => RowIcon::Named(fallback.into()),
        },
        Some(Icon::FileIcon(file)) => match file_icon::find(file) {
            Some(path) => RowIcon::File(path),
            None => RowIcon::Named(fallback.into()),
        },
        Some(Icon::Image(_)) | None => RowIcon::Named(fallback.into()),
    }
}

/// The image of an installed application, if it has one that can be shown.
pub(crate) fn app_image(app: &deck_palette::apps::App) -> Option<std::sync::Arc<Path>> {
    match row_icon(app.icon.as_ref(), "app-window") {
        RowIcon::File(path) => Some(path),
        _ => None,
    }
}

/// The Lucide name of an icon of the engine: most are the same, and search engines have a name of
/// their own, which Lucide, without brands, does not know.
fn symbol(name: &str) -> Option<String> {
    let name = match name {
        "app" => "app-window",
        "youtube" => "square-play",
        "github" => "folder-git-2",
        "wikipedia" | "mdn" | "docsrs" => "book-open",
        "crates" | "npm" => "package",
        "translate" => "languages",
        "maps" => "map",
        name => name,
    };
    Assets
        .load(&icon_path(name))
        .is_ok_and(|icon| icon.is_some())
        .then(|| name.to_owned())
}

fn can_draw(path: &Path) -> bool {
    let kind = path.extension().and_then(|kind| kind.to_str());
    kind.is_some_and(|kind| {
        ["png", "svg", "jpg", "jpeg", "webp", "gif", "bmp", "ico"]
            .iter()
            .any(|known| kind.eq_ignore_ascii_case(known))
    })
}

/// Icons of the desktop's theme that the engine did not find with the programs.
#[cfg(not(any(windows, target_os = "macos")))]
mod theme {
    use deck_palette::Icon;
    use deck_palette::apps::icons::IconFinder;
    use deck_palette::apps::xdg::XdgEnv;
    use std::collections::{HashMap, HashSet};
    use std::path::Path;
    use std::sync::{Arc, LazyLock, Mutex, PoisonError};

    /// What was looked for. `None` is not found, or not found yet.
    static KNOWN: LazyLock<Mutex<HashMap<String, Option<Arc<Path>>>>> =
        LazyLock::new(Mutex::default);

    /// The file of an icon. Looking through a theme takes too long for a key press, so an unknown
    /// name is looked up in the background, for the next time.
    pub fn find(name: &str) -> Option<Arc<Path>> {
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = known.get(name) {
            return found.clone();
        }
        known.insert(name.to_owned(), None);
        let name = name.to_owned();
        let looked = crate::services::spawn("theme icon", move || {
            let finder = IconFinder::new(&XdgEnv::from_env(), HashSet::from([name.clone()]));
            if let Some(Icon::Image(path)) = finder.find(&name) {
                let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
                known.insert(name, Some(path.into()));
            }
        });
        if let Err(error) = looked {
            log::warn!("an icon was not looked for: {error}");
        }
        None
    }
}

/// Only Linux desktops have icon themes.
#[cfg(any(windows, target_os = "macos"))]
mod theme {
    use std::path::Path;
    use std::sync::Arc;

    pub fn find(_: &str) -> Option<Arc<Path>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_of_the_engine_has_a_drawing() {
        for name in [
            "calculator",
            "command",
            "settings",
            "app",
            "link",
            "globe",
            "search",
        ] {
            assert!(symbol(name).is_some(), "{name}");
        }
        for engine in deck_palette::engines::builtin() {
            let icon = row_icon(Some(&engine.icon()), "search");
            assert!(matches!(icon, RowIcon::Named(_)), "{}", engine.id);
        }
        let missing = Icon::symbol("no-such-icon");
        assert_eq!(
            row_icon(Some(&missing), "globe"),
            RowIcon::Named("globe".into())
        );
        let photo = Icon::Image("/icons/a.PNG".into());
        assert!(matches!(row_icon(Some(&photo), "globe"), RowIcon::File(_)));
        let program = Icon::Image("/icons/a.xpm".into());
        assert_eq!(
            row_icon(Some(&program), "app-window"),
            RowIcon::Named("app-window".into())
        );
    }
}
