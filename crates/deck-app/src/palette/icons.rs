//! The icons of the search engine's rows, as the palette draws them.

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

/// The icons that Explorer shows for programs and files, kept as pictures. Not run on Windows yet.
#[cfg(windows)]
mod file_icon {
    use deck_core::fs::write_atomic;
    use deck_core::paths::Paths;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, LazyLock, Mutex, PoisonError};

    /// In pixels, enough for displays with a large scale.
    const SIDE: u16 = 64;

    /// What was looked for. `None` is not found, or not found yet.
    static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Option<Arc<Path>>>>> =
        LazyLock::new(Mutex::default);

    /// The picture of a file's icon. Windows takes too long for a key press, so an unknown one is
    /// asked for in the background, for the next time.
    pub fn find(file: &Path) -> Option<Arc<Path>> {
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = known.get(file) {
            return found.clone();
        }
        known.insert(file.to_owned(), None);
        let file = file.to_owned();
        let looked = crate::services::spawn("file icon", move || match load(&file) {
            Ok(picture) => {
                let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
                known.insert(file, Some(picture.into()));
            }
            Err(error) => log::debug!("no icon for {}: {error}", file.display()),
        });
        if let Err(error) = looked {
            log::warn!("an icon was not looked for: {error}");
        }
        None
    }

    fn load(file: &Path) -> Result<PathBuf, String> {
        let folder = Paths::resolve()
            .and_then(|paths| paths.cache_subdir("file-icons"))
            .map_err(|error| error.to_string())?;
        // Entries of "shell:AppsFolder" are no files and have no time.
        let changed = std::fs::metadata(file).and_then(|about| about.modified());
        let picture = folder.join(super::cache_name(file, changed.ok()));
        if picture.is_file() {
            return Ok(picture);
        }
        let icon = deck_palette::windows_shell::icon(file, SIDE).map_err(|e| e.to_string())?;
        let png = super::png(icon.width, icon.height, icon.pixels)?;
        write_atomic(&picture, png).map_err(|error| error.to_string())?;
        Ok(picture)
    }
}

/// Linux has names of icons instead. macOS hands out the icons of files as bitmaps only, through
/// calls that are not made here yet.
#[cfg(not(windows))]
mod file_icon {
    use std::path::Path;
    use std::sync::Arc;

    pub fn find(_: &Path) -> Option<Arc<Path>> {
        None
    }
}

/// The name of the picture of a file's icon. A file that was changed gets a new one.
#[cfg(any(windows, test))]
fn cache_name(file: &Path, changed: Option<std::time::SystemTime>) -> String {
    let changed = changed
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_nanos());
    // FNV-1a: unlike the hasher of the standard library, the same in every build.
    let name = file.as_os_str().as_encoded_bytes().iter();
    let hash = (name.copied().chain(changed.to_le_bytes()))
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{hash:016x}.png")
}

/// A PNG of pixels as Windows has them: blue first, and colors multiplied with the opacity.
#[cfg(any(windows, test))]
fn png(width: u32, height: u32, mut pixels: Vec<u8>) -> Result<Vec<u8>, String> {
    // Icons from before Windows XP have no opacity, which then reads as zero.
    let is_opaque = pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        if is_opaque {
            pixel[3] = 255;
            continue;
        }
        let alpha = u32::from(pixel[3]);
        if alpha == 0 {
            continue;
        }
        for color in &mut pixel[..3] {
            let full = (u32::from(*color) * 255 + alpha / 2) / alpha;
            *color = full.min(255) as u8;
        }
    }
    let picture = image::RgbaImage::from_raw(width, height, pixels)
        .ok_or("the picture is smaller than it says")?;
    let mut file = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut file, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    Ok(file.into_inner())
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

    #[test]
    fn icons_of_windows_become_pictures() {
        let read = |pixels: &[u8]| {
            let file = png(2, 1, pixels.to_vec()).unwrap();
            image::load_from_memory(&file)
                .unwrap()
                .into_rgba8()
                .into_raw()
        };
        // Orange at half opacity, and nothing.
        assert_eq!(
            read(&[0, 64, 128, 128, 0, 0, 0, 0]),
            [255, 128, 0, 128, 0, 0, 0, 0]
        );
        // An old icon says nothing about opacity.
        assert_eq!(
            read(&[1, 2, 3, 0, 4, 5, 6, 0]),
            [3, 2, 1, 255, 6, 5, 4, 255]
        );
        assert!(png(2, 2, vec![0; 4]).is_err());
    }

    #[test]
    fn a_changed_file_gets_a_new_picture() {
        let file = Path::new("a.lnk");
        let time = |seconds| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds));
        assert_eq!(cache_name(file, time(1)), cache_name(file, time(1)));
        assert_ne!(cache_name(file, time(1)), cache_name(file, time(2)));
        assert_ne!(cache_name(file, None), cache_name(Path::new("b.lnk"), None));
    }
}
