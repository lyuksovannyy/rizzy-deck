//! Where the notices of others are for the program that runs.
//!
//! Every package has them in a folder, but each kind in another place, and a checkout has each beside what it is
//! about. So the folder is looked for from where the program is. A program that was copied by hand has none.
//!
//! | Package | From the folder of the program |
//! |---|---|
//! | Linux, `tar.gz` as unpacked; Windows, both kinds; what the scripts build | `licenses` |
//! | Linux, installed by `install.sh` or `setup.sh`; AppImage | `share/licenses/rizzy-deck` beside it |
//! | macOS | `Resources/licenses` beside it |
//!
//! Only the one of a checkout was seen with the real program; the others are tested with made-up folders.

use std::path::{Path, PathBuf};

/// A notice that is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    pub file: PathBuf,
    /// How to tell a person where it is: from the root of a checkout, else the whole path.
    pub shown: String,
}

impl Notice {
    /// The folder it is in.
    pub fn folder(&self) -> &Path {
        self.file.parent().unwrap_or(&self.file)
    }
}

/// Finds a notice by its name in a package, and by its path in the repository.
pub(crate) fn find(in_package: &str, in_repository: &str) -> Option<Notice> {
    let program = std::env::current_exe().ok()?;
    // A link to it may be anywhere. Windows would answer with a form of the path that nobody knows.
    let program = match cfg!(windows) {
        true => program,
        false => program.canonicalize().unwrap_or(program),
    };
    let image = std::env::var_os("APPDIR").filter(|_| cfg!(target_os = "linux"));
    let image = image.and_then(|image| Path::new(&image).canonicalize().ok());
    in_a_package(&program, image.as_deref(), in_package).or_else(|| {
        // The build may be in a folder far from the checkout. Cargo says for `cargo run` where the package is, and
        // whoever starts the program by hand is mostly in the checkout.
        let package = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
        let places = [Some(program), package, std::env::current_dir().ok()];
        in_a_checkout(places.iter().flatten().map(PathBuf::as_path), in_repository)
    })
}

/// `image` is where the contents of the AppImage are that runs, if it is one.
fn in_a_package(program: &Path, image: Option<&Path>, name: &str) -> Option<Notice> {
    let beside = program.parent()?;
    let mut folders = vec![beside.join("licenses")];
    if let Some(above) = beside.parent() {
        folders.push(above.join("share/licenses/rizzy-deck"));
        folders.push(above.join("Resources/licenses"));
    }
    let mut files = folders.into_iter().map(|folder| folder.join(name));
    let file = files.find(|file| file.is_file())?;
    let mut shown = file.display().to_string();
    // What an AppImage tells is told to all that it starts, too, so it may be about another program.
    if image.is_some_and(|image| file.starts_with(image)) {
        shown.push_str(" (inside the AppImage, while it runs)");
    }
    Some(Notice { file, shown })
}

/// Looks in these places and all folders above them.
fn in_a_checkout<'a>(places: impl Iterator<Item = &'a Path>, path: &str) -> Option<Notice> {
    let mut files = places
        .flat_map(Path::ancestors)
        .map(|folder| folder.join(path));
    files.find(|file| file.is_file()).map(|file| Notice {
        file,
        shown: path.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "songs-notice.txt";

    /// Makes empty files in a new folder.
    fn with(files: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for file in files {
            let file = root.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        root
    }

    #[test]
    fn every_package_has_them_in_its_place() {
        for (program, folder) in [
            // tar.gz as unpacked, and Windows.
            ("rizzy-deck-1.0/rizzy-deck", "rizzy-deck-1.0/licenses"),
            ("Rizzy Deck/rizzy-deck.exe", "Rizzy Deck/licenses"),
            // Installed, and an AppImage.
            (".local/bin/rizzy-deck", ".local/share/licenses/rizzy-deck"),
            ("usr/bin/rizzy-deck", "usr/share/licenses/rizzy-deck"),
            (
                "Rizzy Deck.app/Contents/MacOS/rizzy-deck",
                "Rizzy Deck.app/Contents/Resources/licenses",
            ),
        ] {
            let root = with(&[program, &format!("{folder}/{NAME}")]);
            let program = root.path().join(program);
            let found = in_a_package(&program, None, NAME).unwrap();
            assert_eq!(found.folder(), root.path().join(folder));
            assert_eq!(found.shown, found.file.display().to_string());
            std::fs::remove_file(&found.file).unwrap();
            assert_eq!(in_a_package(&program, None, NAME), None, "{folder}");
        }
    }

    #[test]
    fn an_image_says_that_the_place_is_inside() {
        let root = with(&[&format!("usr/share/licenses/rizzy-deck/{NAME}")]);
        let program = root.path().join("usr/bin/rizzy-deck");
        let found = in_a_package(&program, Some(root.path()), NAME).unwrap();
        assert!(
            found
                .shown
                .ends_with("(inside the AppImage, while it runs)")
        );
        // One that was started by another AppImage.
        let other = tempfile::tempdir().unwrap();
        let found = in_a_package(&program, Some(other.path()), NAME).unwrap();
        assert!(found.shown.ends_with(NAME));
    }

    #[test]
    fn a_checkout_is_found_from_within_and_shown_without_where_it_is() {
        let path = "crates/deck-songs/data/NOTICE.txt";
        let root = with(&[
            path,
            "target/debug/rizzy-deck",
            "crates/deck-app/Cargo.toml",
        ]);
        let far = tempfile::tempdir().unwrap();
        for place in ["target/debug/rizzy-deck", "crates/deck-app", ""] {
            let places = [far.path().to_owned(), root.path().join(place)];
            let found = in_a_checkout(places.iter().map(PathBuf::as_path), path).unwrap();
            assert_eq!(found.shown, path);
            assert_eq!(found.file, root.path().join(path));
        }
        assert_eq!(in_a_checkout([far.path()].into_iter(), path), None);
    }
}
