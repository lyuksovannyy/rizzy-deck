//! The icons that the system shows for applications, as picture files. Asking the system takes
//! long, so it happens in the background and the answers are kept in the cache directory. Windows and
//! macOS have them; Linux has icon themes instead. Not run on either yet.

use deck_core::paths::Paths;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::UNIX_EPOCH;

/// Pixels on a side: a row's icon on a display of twice the usual density, and some to spare.
#[cfg(any(windows, target_os = "macos"))]
const SIZE: u16 = 64;

/// What was asked for. `None` is not there, or not there yet.
static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Option<Arc<Path>>>>> = LazyLock::new(Mutex::default);

/// The picture for an application. An unknown one is asked for in the background, for the next
/// time.
pub fn find(file: &Path) -> Option<Arc<Path>> {
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(found) = known.get(file) {
        return found.clone();
    }
    known.insert(file.to_owned(), None);
    let file = file.to_owned();
    let asked = QUEUE.as_ref().map(|queue| queue.send(file));
    if !matches!(asked, Some(Ok(()))) {
        log::warn!("the icons of applications are not loaded");
    }
    None
}

/// One thread for all of them: a list of a hundred applications must not start a hundred threads.
static QUEUE: LazyLock<Option<deck_core::flume::Sender<PathBuf>>> = LazyLock::new(|| {
    let (queue, files) = deck_core::flume::unbounded::<PathBuf>();
    let started = crate::services::spawn("file icons", move || {
        let dir = Paths::resolve().map(|paths| paths.cache_dir.join("app-icons"));
        let Ok(dir) = dir else { return };
        for file in files {
            let picture = keep(&dir, &file, read);
            let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
            known.insert(file, picture.map(Into::into));
        }
    });
    started.ok().map(|_| queue)
});

/// The file with the picture, which is made with `read` unless there is one for this version of the
/// application. Entries of "shell:AppsFolder" on Windows are no files and have no time.
fn keep(dir: &Path, file: &Path, read: impl Fn(&Path) -> Option<Vec<u8>>) -> Option<PathBuf> {
    // An update changes what is inside of a bundle, and not always the bundle's own date.
    let of = |path: &Path| std::fs::metadata(path)?.modified();
    let changed = of(&file.join("Contents/Info.plist")).or_else(|_| of(file));
    let changed = changed
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    let changed = changed.map_or(0, |at| at.as_millis());
    let name = format!("{:016x}-", hash(file));
    let picture = dir.join(format!("{name}{changed}.png"));
    if picture.is_file() {
        return Some(picture);
    }
    let bytes = read(file)?;
    // Those of older versions.
    for old in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if old.file_name().to_string_lossy().starts_with(&name) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    match deck_core::fs::write_atomic(&picture, bytes) {
        Ok(()) => Some(picture),
        Err(error) => {
            log::warn!("an icon was not kept: {error}");
            None
        }
    }
}

/// FNV-1a: unlike the hasher of the standard library, the same in every build.
fn hash(file: &Path) -> u64 {
    let bytes = file.as_os_str().as_encoded_bytes().iter();
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Asks AppKit, whose answer has every size, and takes one as a PNG.
#[cfg(target_os = "macos")]
fn read(file: &Path) -> Option<Vec<u8>> {
    use objc2::AnyThread as _;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

    autoreleasepool(|_| {
        let path = NSString::from_str(file.to_str()?);
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
        let mut size = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(SIZE.into(), SIZE.into()),
        );
        // SAFETY: the rectangle lives through the call, and the other two may be missing.
        let image = unsafe { icon.CGImageForProposedRect_context_hints(&mut size, None, None) }?;
        let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
        // SAFETY: no properties, so none has a wrong type.
        let data = unsafe {
            bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        };
        Some(data?.to_vec())
    })
}

/// Asks the shell, which also knows the icons of shortcuts and of packaged applications.
#[cfg(windows)]
fn read(file: &Path) -> Option<Vec<u8>> {
    let icon = deck_palette::windows_shell::icon(file, SIZE).map_err(|error| error.to_string());
    match icon.and_then(|icon| png(icon.width, icon.height, icon.pixels)) {
        Ok(picture) => Some(picture),
        Err(error) => {
            log::debug!("no icon for {}: {error}", file.display());
            None
        }
    }
}

/// There are icon themes.
#[cfg(not(any(windows, target_os = "macos")))]
fn read(_: &Path) -> Option<Vec<u8>> {
    None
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
    use std::cell::Cell;
    use std::time::Duration;

    #[test]
    fn a_picture_is_made_once_for_each_version() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Music.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        let info = app.join("Contents/Info.plist");
        std::fs::write(&info, "1").unwrap();
        let cache = dir.path().join("cache");
        let asked = Cell::new(0);
        let read = |_: &Path| {
            asked.set(asked.get() + 1);
            Some(vec![asked.get()])
        };
        let first = keep(&cache, &app, read).unwrap();
        assert_eq!(keep(&cache, &app, read).as_ref(), Some(&first));
        assert_eq!(std::fs::read(&first).unwrap(), [1]);

        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        let file = std::fs::File::options().write(true).open(&info).unwrap();
        file.set_modified(later).unwrap();
        let second = keep(&cache, &app, read).unwrap();
        assert_eq!(std::fs::read(&second).unwrap(), [2]);
        assert!(!first.exists());
        assert_eq!(keep(&cache, &app.join("missing"), |_| None), None);
        // A packaged application of Windows is no file.
        let packaged = Path::new("shell:AppsFolder/Notes");
        let picture = keep(&cache, packaged, read).unwrap();
        assert_eq!(keep(&cache, packaged, |_| None), Some(picture));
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
}
