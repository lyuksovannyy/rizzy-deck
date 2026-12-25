//! The icons that the system shows for applications, as picture files. Asking the system takes
//! long, so it happens in the background and the answers are kept in the cache directory.

use deck_core::paths::Paths;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::UNIX_EPOCH;

/// Pixels on a side: a row's icon on a display of twice the usual density, and some to spare.
#[cfg(target_os = "macos")]
const SIZE: f64 = 64.0;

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
/// application.
fn keep(dir: &Path, file: &Path, read: impl Fn(&Path) -> Option<Vec<u8>>) -> Option<PathBuf> {
    // An update changes what is inside of a bundle, and not always the bundle's own date.
    let of = |path: &Path| std::fs::metadata(path)?.modified();
    let changed = of(&file.join("Contents/Info.plist")).or_else(|_| of(file));
    let changed = changed.ok()?.duration_since(UNIX_EPOCH).ok()?;
    let mut hasher = DefaultHasher::new();
    file.hash(&mut hasher);
    let name = format!("{:016x}-", hasher.finish());
    let picture = dir.join(format!("{name}{}.png", changed.as_millis()));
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
        let mut size = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE, SIZE));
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

/// Windows hands them out through calls that are not made here yet, and Linux has icon themes.
#[cfg(not(target_os = "macos"))]
fn read(_: &Path) -> Option<Vec<u8>> {
    None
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
        assert_eq!(keep(&cache, &app.join("missing"), read), None);
    }
}
