//! The files beside the opened one.

use crate::kind::{self, FileType};
use std::cmp::Ordering;
use std::io;
use std::path::{Path, PathBuf};

/// The files in the folder of `file` that `is_wanted` by their names, in the order of [`compare`]. `file` itself is
/// one of them whatever it is called, unless it is gone. Hidden files are left out.
pub fn beside(file: &Path, is_wanted: impl Fn(&FileType) -> bool) -> io::Result<Vec<PathBuf>> {
    let Some(folder) = file.parent() else {
        return Ok(vec![file.to_owned()]);
    };
    let mut files = list(folder, is_wanted)?;
    if !files.iter().any(|other| other == file) && file.is_file() {
        let at = files.partition_point(|other| compare(other, file).is_lt());
        files.insert(at, file.to_owned());
    }
    Ok(files)
}

/// The files in a folder that `is_wanted` by their names, in the order of [`compare`]. Hidden files are left out.
pub fn list(folder: &Path, is_wanted: impl Fn(&FileType) -> bool) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in folder.read_dir()? {
        // One that vanishes meanwhile is no reason to show none of the others.
        let Ok(entry) = entry else { continue };
        let is_hidden = entry.file_name().as_encoded_bytes().starts_with(b".");
        let path = entry.path();
        if is_hidden || !kind::by_name(&path).is_some_and(&is_wanted) {
            continue;
        }
        let is_file = match entry.file_type() {
            Ok(it) if it.is_symlink() => path.is_file(),
            Ok(it) => it.is_file(),
            Err(_) => false,
        };
        if is_file {
            files.push(path);
        }
    }
    files.sort_by(|a, b| compare(a, b));
    Ok(files)
}

/// The file that is `step` places from `current` in a list of [`beside`], also if that is not in it any more. `None`
/// past the ends.
pub fn neighbor<'a>(files: &'a [PathBuf], current: &Path, step: isize) -> Option<&'a PathBuf> {
    let at = match files.iter().position(|file| file == current) {
        Some(at) => at.checked_add_signed(step)?,
        None => {
            // Between two of them.
            let next = files.partition_point(|file| compare(file, current).is_lt());
            let step = if step > 0 { step - 1 } else { step };
            next.checked_add_signed(step)?
        }
    };
    files.get(at)
}

/// The order of names as a person expects it: "2" before "10", and "b" between "A" and "C".
pub fn compare(a: &Path, b: &Path) -> Ordering {
    let name = |path: &Path| {
        let name = path.file_name().unwrap_or(path.as_os_str());
        name.to_string_lossy().into_owned()
    };
    natural(&name(a), &name(b)).then_with(|| a.cmp(b))
}

fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (left, right) = (number(&mut a), number(&mut b));
            left.len().cmp(&right.len()).then_with(|| left.cmp(right))
        } else {
            (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
            x.to_lowercase().cmp(y.to_lowercase())
        };
        if order.is_ne() {
            return order;
        }
    }
}

/// Takes the number at the start, without its leading zeros. However long it is, it is compared as a text.
fn number<'a>(text: &mut &'a str) -> &'a str {
    let end = text.find(|c: char| !c.is_ascii_digit());
    let (number, rest) = text.split_at(end.unwrap_or(text.len()));
    *text = rest;
    number.trim_start_matches('0')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kind::Kind;

    fn names(files: &[PathBuf]) -> Vec<&str> {
        let names = files.iter().map(|file| file.file_name().unwrap());
        names.map(|name| name.to_str().unwrap()).collect()
    }

    fn folder(names: &[&str]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for name in names {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        folder
    }

    #[test]
    fn numbers_are_counted() {
        let mut names = [
            "IMG_10.png",
            "b.png",
            "img_2.png",
            "IMG_002.png",
            "C.png",
            "99999999999999999999999999.png",
            "ä.png",
            "a.png",
            "img_2b.png",
            "1.png",
        ];
        names.sort_by(|a, b| compare(Path::new(a), Path::new(b)));
        assert_eq!(
            names,
            [
                "1.png",
                "99999999999999999999999999.png",
                "a.png",
                "b.png",
                "C.png",
                "IMG_002.png",
                "img_2.png",
                "img_2b.png",
                "IMG_10.png",
                "ä.png",
            ]
        );
    }

    #[test]
    fn what_is_beside_is_of_the_same_kind() {
        let folder = folder(&[
            "b.PNG",
            "a.jpg",
            "c.mp3",
            "notes.txt",
            ".hidden.png",
            "photo",
        ]);
        std::fs::create_dir(folder.path().join("folder.png")).unwrap();
        let pictures = |it: &FileType| it.kind != Kind::Sound;
        let of = |name: &str| beside(&folder.path().join(name), pictures).unwrap();
        assert_eq!(names(&of("a.jpg")), ["a.jpg", "b.PNG"]);
        assert_eq!(names(&of("photo")), ["a.jpg", "b.PNG", "photo"]);
        assert_eq!(names(&of(".hidden.png")), [".hidden.png", "a.jpg", "b.PNG"]);
        assert_eq!(names(&of("gone.png")), ["a.jpg", "b.PNG"]);
        assert!(beside(&folder.path().join("nowhere/a.png"), pictures).is_err());
    }

    #[test]
    fn one_goes_on_from_a_file_that_is_gone() {
        let files = ["1.png", "2.png", "4.png"].map(PathBuf::from);
        let to = |current: &str, step| {
            let found = neighbor(&files, Path::new(current), step);
            found.map(|file| file.to_str().unwrap())
        };
        assert_eq!(to("1.png", 1), Some("2.png"));
        assert_eq!(to("1.png", -1), None);
        assert_eq!(to("4.png", 1), None);
        assert_eq!(to("3.png", 1), Some("4.png"));
        assert_eq!(to("3.png", -1), Some("2.png"));
        assert_eq!(to("0.png", -1), None);
        assert_eq!(to("5.png", 1), None);
        assert_eq!(to("5.png", -1), Some("4.png"));
        assert_eq!(neighbor(&[], Path::new("a"), 1), None);
    }
}
