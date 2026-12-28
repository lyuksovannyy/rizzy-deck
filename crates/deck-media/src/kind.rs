//! What a file is.

use image::ImageFormat;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// How many bytes of the start of a file [`of`] needs at most.
pub const HEAD: usize = 4096;

/// What kind of file it is, for somebody who looks at it or listens to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Something that stands still.
    Picture,
    /// Pictures that follow each other, without a sound.
    Animation,
    /// A film.
    Video,
    /// Something to hear.
    Sound,
}

impl Kind {
    /// Whether somebody who goes through files of this kind wants to see the other one, too.
    pub fn goes_with(self, other: Self) -> bool {
        (self == Self::Sound) == (other == Self::Sound)
    }
}

/// Who reads the files of a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    /// This crate.
    Here(ImageFormat),
    /// It is drawn from lines and shapes, which the toolkit of the application does.
    Drawing,
    /// An external program.
    Ffmpeg,
}

/// A type of files.
#[derive(Debug, PartialEq, Eq)]
pub struct FileType {
    /// What it is called: "HEIC".
    pub name: &'static str,
    /// What its files are. A picture may turn out to be an animation when it is read.
    pub kind: Kind,
    /// Who reads it.
    pub reader: Reader,
    /// The ends of its names, in small letters. The usual one is first.
    pub extensions: &'static [&'static str],
    /// Its MIME types, with the other names that systems have for them.
    pub mimes: &'static [&'static str],
    /// Whether the first bytes always tell. Then a file that only has the name is something else.
    has_mark: bool,
}

const fn file_type(
    name: &'static str,
    kind: Kind,
    reader: Reader,
    extensions: &'static [&'static str],
    mimes: &'static [&'static str],
) -> FileType {
    FileType {
        name,
        kind,
        reader,
        extensions,
        mimes,
        has_mark: true,
    }
}

/// A type whose files may begin with anything.
const fn unmarked(file_type: FileType) -> FileType {
    FileType {
        has_mark: false,
        ..file_type
    }
}

use Kind::{Animation, Picture, Sound, Video};
use Reader::{Drawing, Ffmpeg, Here};

const PNG: &FileType = &file_type(
    "PNG",
    Picture,
    Here(ImageFormat::Png),
    &["png", "apng"],
    &["image/png", "image/apng", "image/vnd.mozilla.apng"],
);
const JPEG: &FileType = &file_type(
    "JPEG",
    Picture,
    Here(ImageFormat::Jpeg),
    &["jpg", "jpeg", "jpe", "jfif"],
    &["image/jpeg"],
);
const WEBP: &FileType = &file_type(
    "WebP",
    Picture,
    Here(ImageFormat::WebP),
    &["webp"],
    &["image/webp"],
);
const GIF: &FileType = &file_type(
    "GIF",
    Animation,
    Here(ImageFormat::Gif),
    &["gif"],
    &["image/gif"],
);
const BMP: &FileType = &file_type(
    "BMP",
    Picture,
    Here(ImageFormat::Bmp),
    &["bmp", "dib"],
    &["image/bmp", "image/x-bmp", "image/x-ms-bmp"],
);
const TIFF: &FileType = &file_type(
    "TIFF",
    Picture,
    Here(ImageFormat::Tiff),
    &["tiff", "tif"],
    &["image/tiff"],
);
const SVG: &FileType = &file_type("SVG", Picture, Drawing, &["svg"], &["image/svg+xml"]);
const HEIC: &FileType = &file_type(
    "HEIC",
    Picture,
    Ffmpeg,
    &["heic", "heif"],
    &["image/heic", "image/heif"],
);
const AVIF: &FileType = &file_type("AVIF", Picture, Ffmpeg, &["avif"], &["image/avif"]);
const JPEG_XL: &FileType = &file_type("JPEG XL", Picture, Ffmpeg, &["jxl"], &["image/jxl"]);

const MP4: &FileType = &file_type(
    "MP4",
    Video,
    Ffmpeg,
    &["mp4", "m4v", "3gp"],
    &["video/mp4", "video/x-m4v", "video/3gpp"],
);
const MOV: &FileType = &file_type(
    "QuickTime",
    Video,
    Ffmpeg,
    &["mov", "qt"],
    &["video/quicktime"],
);
const MATROSKA: &FileType = &file_type(
    "Matroska",
    Video,
    Ffmpeg,
    &["mkv"],
    &["video/x-matroska", "video/matroska"],
);
const WEBM: &FileType = &file_type("WebM", Video, Ffmpeg, &["webm"], &["video/webm"]);
const AVI: &FileType = &file_type(
    "AVI",
    Video,
    Ffmpeg,
    &["avi"],
    &["video/x-msvideo", "video/vnd.avi", "video/avi"],
);
const MPEG_TS: &FileType = &unmarked(file_type(
    "MPEG-TS",
    Video,
    Ffmpeg,
    &["ts", "m2ts", "mts"],
    &["video/mp2t"],
));
const MPEG: &FileType = &unmarked(file_type(
    "MPEG",
    Video,
    Ffmpeg,
    &["mpg", "mpeg", "vob"],
    &["video/mpeg"],
));
const OGG_VIDEO: &FileType = &file_type(
    "Ogg",
    Video,
    Ffmpeg,
    &["ogv"],
    &["video/ogg", "video/x-theora+ogg"],
);
const WMV: &FileType = &file_type("WMV", Video, Ffmpeg, &["wmv"], &["video/x-ms-wmv"]);
const FLV: &FileType = &file_type("FLV", Video, Ffmpeg, &["flv"], &["video/x-flv"]);

const MP3: &FileType = &unmarked(file_type(
    "MP3",
    Sound,
    Ffmpeg,
    &["mp3"],
    &["audio/mpeg", "audio/mp3"],
));
const WAV: &FileType = &file_type(
    "WAV",
    Sound,
    Ffmpeg,
    &["wav"],
    &["audio/x-wav", "audio/wav", "audio/vnd.wave"],
);
const FLAC: &FileType = &file_type(
    "FLAC",
    Sound,
    Ffmpeg,
    &["flac"],
    &["audio/flac", "audio/x-flac"],
);
const OGG: &FileType = &file_type(
    "Ogg",
    Sound,
    Ffmpeg,
    &["ogg", "oga"],
    &[
        "audio/ogg",
        "audio/x-vorbis+ogg",
        "audio/x-flac+ogg",
        "audio/x-speex+ogg",
    ],
);
const OPUS: &FileType = &file_type(
    "Opus",
    Sound,
    Ffmpeg,
    &["opus"],
    &["audio/opus", "audio/x-opus+ogg"],
);
const M4A: &FileType = &file_type(
    "M4A",
    Sound,
    Ffmpeg,
    &["m4a", "m4b"],
    &["audio/mp4", "audio/x-m4a", "audio/x-m4b"],
);
const AAC: &FileType = &unmarked(file_type("AAC", Sound, Ffmpeg, &["aac"], &["audio/aac"]));
const AIFF: &FileType = &file_type(
    "AIFF",
    Sound,
    Ffmpeg,
    &["aiff", "aif"],
    &["audio/x-aiff", "audio/aiff"],
);
const WMA: &FileType = &file_type("WMA", Sound, Ffmpeg, &["wma"], &["audio/x-ms-wma"]);

/// Every type there is.
pub const TYPES: &[&FileType] = &[
    PNG, JPEG, WEBP, GIF, BMP, TIFF, SVG, HEIC, AVIF, JPEG_XL, MP4, MOV, MATROSKA, WEBM, AVI,
    MPEG_TS, MPEG, OGG_VIDEO, WMV, FLV, MP3, WAV, FLAC, OGG, OPUS, M4A, AAC, AIFF, WMA,
];

/// What the name says.
pub fn by_name(file: &Path) -> Option<&'static FileType> {
    let ending = file.extension()?.to_str()?;
    let mut types = TYPES.iter().copied();
    types.find(|it| {
        let mut known = it.extensions.iter();
        known.any(|known| ending.eq_ignore_ascii_case(known))
    })
}

/// What the start of the file says, of which `head` has up to [`HEAD`] bytes. `None` if that is nothing known,
/// which it may still be for some types.
pub fn by_content(head: &[u8]) -> Option<&'static FileType> {
    let has = |at: usize, mark: &[u8]| head.get(at..at + mark.len()) == Some(mark);
    let contains = |word: &[u8]| head.windows(word.len()).any(|part| part == word);
    let found = match head {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => PNG,
        [0xff, 0xd8, 0xff, ..] => JPEG,
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => GIF,
        // "BM" alone may begin a text. Behind it is the size of the next part, one of a few.
        [b'B', b'M', ..]
            if matches!(
                head.get(14..18),
                Some([12 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0])
            ) =>
        {
            BMP
        }
        [b'I', b'I', 42 | 43, 0, ..] | [b'M', b'M', 0, 42 | 43, ..] => TIFF,
        [0xff, 0x0a, ..] => JPEG_XL,
        [0, 0, 0, 12, b'J', b'X', b'L', b' ', ..] => JPEG_XL,
        [b'R', b'I', b'F', b'F', ..] if has(8, b"WEBP") => WEBP,
        [b'R', b'I', b'F', b'F', ..] if has(8, b"AVI ") => AVI,
        [b'R', b'I', b'F', b'F', ..] if has(8, b"WAVE") => WAV,
        [b'F', b'O', b'R', b'M', ..] if has(8, b"AIFF") || has(8, b"AIFC") => AIFF,
        _ if has(4, b"ftyp") => by_brand(head),
        [0x1a, 0x45, 0xdf, 0xa3, ..] if contains(b"webm") => WEBM,
        [0x1a, 0x45, 0xdf, 0xa3, ..] => MATROSKA,
        [b'O', b'g', b'g', b'S', ..] if contains(b"theora") => OGG_VIDEO,
        [b'O', b'g', b'g', b'S', ..] if contains(b"OpusHead") => OPUS,
        [b'O', b'g', b'g', b'S', ..] => OGG,
        [b'f', b'L', b'a', b'C', ..] => FLAC,
        [b'I', b'D', b'3', ..] => MP3,
        [b'F', b'L', b'V', 1, ..] => FLV,
        [0, 0, 1, 0xba | 0xb3, ..] => MPEG,
        [0x47, ..] if has(188, &[0x47]) && has(376, &[0x47]) => MPEG_TS,
        // The type of WMV and WMA is the same, and only the name tells them apart.
        [0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, ..] => WMV,
        _ if is_drawing(head) => SVG,
        _ => return None,
    };
    Some(found)
}

/// The files that begin with a list of what they are compatible with.
fn by_brand(head: &[u8]) -> &'static FileType {
    let size = head[..4].try_into().map_or(0, u32::from_be_bytes) as usize;
    let end = size.clamp(12, HEAD).min(head.len());
    let brands = head.get(8..end).unwrap_or_default();
    let brands = brands.as_chunks::<4>().0;
    let is = |names: &[&[u8; 4]]| brands.iter().any(|brand| names.contains(&brand));
    if is(&[b"avif", b"avis"]) {
        AVIF
    } else if is(&[
        b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1",
    ]) {
        HEIC
    } else if brands.first() == Some(b"qt  ") {
        MOV
    } else if matches!(brands.first(), Some(b"M4A " | b"M4B ")) {
        M4A
    } else {
        MP4
    }
}

fn is_drawing(head: &[u8]) -> bool {
    let start = String::from_utf8_lossy(head);
    let start = start.trim_start_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
    start.starts_with('<') && start.contains("<svg")
}

/// What a file is: by its first bytes, of which `head` has up to [`HEAD`], and by its name only where those say
/// nothing. `None` for something else, such as a text that is called ".png".
pub fn of(head: &[u8], file: &Path) -> Option<&'static FileType> {
    let named = by_name(file);
    match by_content(head) {
        Some(WMV) if named == Some(WMA) => named,
        Some(found) => Some(found),
        None if head.is_empty() => None,
        None => named.filter(|named| !named.has_mark),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn name(head: &[u8], file: &str) -> Option<&'static str> {
        of(head, Path::new(file)).map(|found| found.name)
    }

    #[test]
    fn the_content_goes_before_the_name() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        assert_eq!(name(png, "photo.jpg"), Some("PNG"));
        assert_eq!(name(png, "photo"), Some("PNG"));
        assert_eq!(name(b"RIFF\x10\0\0\0WEBPVP8 ", "a.wav"), Some("WebP"));
        assert_eq!(name(b"RIFF\x10\0\0\0WAVEfmt ", "a.webp"), Some("WAV"));
        assert_eq!(name(b"RIFF\x10\0\0\0CDXAfmt ", "a.webp"), None);
    }

    #[test]
    fn only_a_name_makes_no_picture() {
        assert_eq!(name(b"", "a.png"), None);
        assert_eq!(name(b"", "a.mp3"), None);
        assert_eq!(name(b"Dear diary", "a.png"), None);
        assert_eq!(name(b"BMW and other cars", "a.bmp"), None);
        assert_eq!(name(b"Dear diary", "a.txt"), None);
        // These may begin in any way.
        assert_eq!(name(b"\xff\xfb\x90\x64", "a.MP3"), Some("MP3"));
    }

    #[test]
    fn drawings_are_told_from_other_xml() {
        let drawing = b"\xef\xbb\xbf<?xml version=\"1.0\"?>\n<!-- a -->\n<svg width=\"4\">";
        assert_eq!(name(drawing, "a"), Some("SVG"));
        assert_eq!(name(b"<html><p>about svg</p>", "a.svg"), None);
    }

    #[test]
    fn brands_say_what_is_inside() {
        let file = |brands: &str| {
            let mut head = (brands.len() as u32 + 8).to_be_bytes().to_vec();
            head.extend(b"ftyp");
            head.extend(brands.as_bytes());
            head.extend(b"\0\0\0\x08moovavif");
            name(&head, "a")
        };
        assert_eq!(file("mif1\0\0\0\0mif1heic"), Some("HEIC"));
        assert_eq!(file("mif1\0\0\0\0mif1avif"), Some("AVIF"));
        assert_eq!(file("qt  \0\0\0\0qt  "), Some("QuickTime"));
        assert_eq!(file("M4A \0\0\0\0M4A mp42"), Some("M4A"));
        assert_eq!(file("isom\0\0\0\0isommp41"), Some("MP4"));
        // Cut off, and with sizes that lie.
        for head in [
            &b"\0\0\0\x20ftyp"[..],
            b"\xff\xff\xff\xffftypheic",
            b"\0\0\0\0ftyph",
        ] {
            assert!(by_content(head).is_some());
        }
    }

    #[test]
    fn no_name_belongs_to_two_types() {
        let mut endings = HashSet::new();
        let mut mimes = HashSet::new();
        for file_type in TYPES {
            assert!(!file_type.extensions.is_empty() && !file_type.mimes.is_empty());
            for ending in file_type.extensions {
                assert!(endings.insert(ending), "{ending}");
                assert_eq!(*ending, ending.to_lowercase());
                let found = by_name(Path::new(&format!("a.{}", ending.to_uppercase())));
                assert_eq!(found, Some(*file_type));
            }
            for mime in file_type.mimes {
                assert!(mimes.insert(mime), "{mime}");
            }
        }
    }

    #[test]
    fn sounds_are_among_themselves() {
        assert!(Kind::Picture.goes_with(Kind::Video));
        assert!(Kind::Animation.goes_with(Kind::Picture));
        assert!(Kind::Sound.goes_with(Kind::Sound));
        assert!(!Kind::Sound.goes_with(Kind::Video));
        assert!(!Kind::Picture.goes_with(Kind::Sound));
    }
}
