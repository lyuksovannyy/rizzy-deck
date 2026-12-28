//! Where a picture comes from that is not on the screen: the clipboard, its history, or a file.

use crate::services::{ScanSource, Services};
use deck_clipboard::content::{Content, URIS};
use deck_clipboard::{Entry, EntryId, Kind};
use deck_vision::picture::{Picture, PictureError};
use gpui_kit::{AppContext as _, AsyncApp, ClipboardEntry, ClipboardItem, PathPromptOptions};
use std::path::{Path, PathBuf};

const NO_PICTURE: &str = "The clipboard has no picture.";
const SEVERAL: &str = "The clipboard has several files. Copy one picture.";

/// What came of looking for a picture.
pub(super) enum Found {
    Picture(Picture),
    /// The user has changed their mind.
    Nothing,
    /// Only a window of ours that has the keyboard can see what is on the clipboard.
    OnClipboard,
}

/// Gets the picture. An error is a sentence for the user, and names no file.
pub(super) async fn find(
    source: ScanSource,
    services: &Services,
    cx: &mut AsyncApp,
) -> Result<Found, String> {
    let read: Box<dyn FnOnce() -> Result<Picture, String> + Send> = match source {
        // Whoever has a screen to look at asks for a part of it, and a camera has a window.
        ScanSource::Screen | ScanSource::Camera => return Ok(Found::Nothing),
        ScanSource::Clipboard => {
            let Ok(backend) = services.clipboard.backend() else {
                return Ok(Found::OnClipboard);
            };
            Box::new(move || {
                let current = backend.current().map_err(|error| error.to_string())?;
                of_content(&current.content)
            })
        }
        ScanSource::Entry(id) => {
            let services = services.clone();
            Box::new(move || of_entry(&services, id))
        }
        ScanSource::File(Some(file)) => Box::new(move || of_file(&file)),
        ScanSource::File(None) => match choose(cx).await? {
            Some(file) => Box::new(move || of_file(&file)),
            None => return Ok(Found::Nothing),
        },
    };
    let read = cx.background_spawn(async move { read() });
    read.await.map(Found::Picture)
}

/// Lets the user choose a picture.
pub(crate) async fn choose(cx: &mut AsyncApp) -> Result<Option<PathBuf>, String> {
    let files = choose_files(false, "Choose", cx).await?;
    Ok(files.into_iter().next())
}

/// Lets the user choose files, of which there are none if they have changed their mind. `button` is what the button of
/// the dialog says, where a system lets us.
pub(crate) async fn choose_files(
    multiple: bool,
    button: &'static str,
    cx: &mut AsyncApp,
) -> Result<Vec<PathBuf>, String> {
    let answer = cx.update(|cx| {
        cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple,
            prompt: Some(button.into()),
        })
    });
    match answer.await {
        Ok(Ok(files)) => Ok(files.unwrap_or_default()),
        Ok(Err(error)) => {
            log::warn!("no file dialog: {error}");
            Err("The file dialog could not be opened.".to_owned())
        }
        // The application quits.
        Err(_) => Ok(Vec::new()),
    }
}

/// Whether an entry of the history is one picture, or one file that is probably one.
pub(crate) fn is_picture(entry: &Entry) -> bool {
    match entry.kind {
        Kind::Image => true,
        // One path on each line.
        Kind::Files => {
            let mut files = entry.text.lines();
            let file = files.next().filter(|_| files.next().is_none());
            file.is_some_and(|file| has_picture_name(Path::new(file)))
        }
        _ => false,
    }
}

fn has_picture_name(file: &Path) -> bool {
    const ENDINGS: [&str; 10] = [
        "png", "jpg", "jpeg", "jfif", "webp", "bmp", "dib", "tif", "tiff", "gif",
    ];
    let ending = file.extension().and_then(|ending| ending.to_str());
    ending.is_some_and(|ending| {
        ENDINGS
            .iter()
            .any(|known| ending.eq_ignore_ascii_case(known))
    })
}

fn of_file(file: &Path) -> Result<Picture, String> {
    Picture::open(file).map_err(say)
}

fn say(error: PictureError) -> String {
    crate::services::sentence(&error.to_string())
}

fn of_entry(services: &Services, id: EntryId) -> Result<Picture, String> {
    let engine = services.clipboard.engine();
    let engine = engine.map_err(|error| error.to_string())?;
    let content = engine.content(id).map_err(|error| error.to_string())?;
    of_content(&content)
}

/// The picture in one of the formats, or in the only file.
fn of_content(content: &Content) -> Result<Picture, String> {
    let images = (content.formats().iter()).filter(|format| format.mime.starts_with("image/"));
    first(images.map(|format| &*format.data), content.files())
}

/// The first of the images that can be read, or what is in the only file.
fn first<'a>(
    images: impl Iterator<Item = &'a [u8]>,
    files: Option<Vec<PathBuf>>,
) -> Result<Picture, String> {
    let mut last = NO_PICTURE.to_owned();
    for image in images {
        match Picture::decode(image) {
            Ok(picture) => return Ok(picture),
            Err(error) => last = say(error),
        }
    }
    match files.as_deref() {
        Some([file]) => of_file(file),
        Some([_, _, ..]) => Err(SEVERAL.to_owned()),
        _ => Err(last),
    }
}

/// The picture in what the toolkit has found on the clipboard.
pub(super) fn of_item(item: Option<ClipboardItem>) -> Result<Picture, String> {
    let entries = item.as_ref().map_or(&[][..], ClipboardItem::entries);
    let images = entries.iter().filter_map(|entry| match entry {
        ClipboardEntry::Image(image) => Some(&image.bytes[..]),
        _ => None,
    });
    let files = entries.iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(files) => Some(files.paths().to_vec()),
        // Some file managers copy the addresses as a text.
        ClipboardEntry::String(text) => {
            let content = Content::new().with(URIS, text.text().clone().into_bytes());
            content.files()
        }
        ClipboardEntry::Image(_) => None,
    });
    first(images, files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_clipboard::content::{PNG, uris_of};
    use gpui_kit::{ClipboardString, ExternalPaths, Image, ImageFormat};
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn png(width: u32) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(width, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        png.into_inner()
    }

    #[test]
    fn a_picture_is_taken_out_of_what_was_copied() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a b.png");
        std::fs::write(&file, png(5)).unwrap();
        let width = |content: Content| of_content(&content).map(|picture| picture.width());
        let files = |files: &[&PathBuf]| Content::new().with(URIS, uris_of(files).into_bytes());
        assert_eq!(width(Content::text("cells").with(PNG, png(3))), Ok(3));
        // An application may offer something odd besides.
        let odd = Content::new()
            .with("image/x-odd", *b"odd")
            .with(PNG, png(4));
        assert_eq!(width(odd), Ok(4));
        assert_eq!(width(files(&[&file])), Ok(5));
        assert_eq!(width(files(&[&file, &file])), Err(SEVERAL.into()));
        for nothing in [Content::new(), Content::text("a text")] {
            assert_eq!(width(nothing), Err(NO_PICTURE.into()));
        }
        let drawing = Content::new().with("image/svg+xml", *b"<svg/>");
        assert!(width(drawing).unwrap_err().contains("PNG"));
        let gone = width(files(&[&folder.path().join("secret-name.png")])).unwrap_err();
        assert!(!gone.contains("secret-name"), "{gone}");
    }

    #[test]
    fn the_toolkit_tells_it_in_its_own_way() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        std::fs::write(&file, png(5)).unwrap();
        let width = |entry: ClipboardEntry| {
            let item = ClipboardItem {
                entries: vec![entry],
            };
            of_item(Some(item)).map(|picture| picture.width())
        };
        let image = Image::from_bytes(ImageFormat::Png, png(3));
        assert_eq!(width(ClipboardEntry::Image(image)), Ok(3));
        let files = ExternalPaths(vec![file.clone()].into());
        assert_eq!(width(ClipboardEntry::ExternalPaths(files)), Ok(5));
        let text = |text: String| ClipboardEntry::String(ClipboardString::new(text));
        assert_eq!(width(text(uris_of(&[file]))), Ok(5));
        assert_eq!(width(text("a text".into())), Err(NO_PICTURE.into()));
        assert_eq!(of_item(None).unwrap_err(), NO_PICTURE);
    }

    #[test]
    fn pictures_are_known_by_their_names() {
        for (file, is_it) in [
            ("/home/you/a.PNG", true),
            ("b.jpeg", true),
            ("c.svg", false),
            ("png", false),
            ("d.png.txt", false),
        ] {
            assert_eq!(has_picture_name(Path::new(file)), is_it, "{file}");
        }
    }
}
