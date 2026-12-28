//! Reading pictures.

use crate::animation::Animation;
use crate::drawing;
use crate::kind::{self, FileType, HEAD, Reader};
use crate::levels::{Levels, Turn};
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits, RgbaImage};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, Cursor, Read as _, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The most that the pixels of a picture may take, in bytes, with four for each: about 134 megapixels.
pub const MOST_DECODED: u64 = 512 << 20;

/// The longest file that is read, in bytes. A picture without compression is about as long as its pixels.
const MOST_BYTES: u64 = 2 * MOST_DECODED;

/// The longest drawing that is read, in bytes.
const MOST_OF_DRAWING: u64 = 32 << 20;

/// Where something to look at is.
#[derive(Clone)]
pub enum Source {
    /// In a file.
    File(PathBuf),
    /// In memory, such as a picture that was copied.
    Memory {
        /// What it is called for the user.
        name: String,
        /// The contents of a file.
        data: Arc<[u8]>,
    },
}

impl Source {
    /// What it is called.
    pub fn name(&self) -> String {
        match self {
            Self::File(file) => {
                let name = file.file_name().unwrap_or(file.as_os_str());
                name.to_string_lossy().into_owned()
            }
            Self::Memory { name, .. } => name.clone(),
        }
    }

    /// The file, if it is in one.
    pub fn file(&self) -> Option<&Path> {
        match self {
            Self::File(file) => Some(file),
            Self::Memory { .. } => None,
        }
    }

    /// What it is, and all of its contents.
    fn read(&self) -> Result<(&'static FileType, Arc<[u8]>), PictureError> {
        match self {
            Self::File(file) => read(file),
            Self::Memory { name, data } => {
                let head = &data[..data.len().min(HEAD)];
                let found = kind::of(head, Path::new(name)).ok_or(PictureError::Unknown)?;
                Ok((found, data.clone()))
            }
        }
    }
}

// What somebody looks at is nobody else's business, also of those who read a log.
impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::File(_) => "File(..)",
            Self::Memory { .. } => "Memory(..)",
        })
    }
}

/// Whether both are the same file, or the same copy in memory.
impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File(a), Self::File(b)) => a == b,
            (Self::Memory { data: a, .. }, Self::Memory { data: b, .. }) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for Source {}

/// Why something cannot be shown.
#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    /// There is no such file.
    #[error("the file is not there any more")]
    Gone,
    /// The user may not read it.
    #[error("no permission to read the file")]
    NotAllowed,
    /// It is something else.
    #[error("not a picture, video or sound that is known")]
    Unknown,
    /// It is known, but cannot be read here.
    #[error("{} files cannot be shown", .0.name)]
    NotHere(&'static FileType),
    /// It has more pixels than [`MOST_DECODED`] allows.
    #[error("{width} x {height} pixels are too many")]
    TooLarge {
        /// In pixels.
        width: u32,
        /// In pixels.
        height: u32,
    },
    /// The file is longer than any that is read.
    #[error("the file is too long")]
    TooLong,
    /// It looks like a picture, but is not a whole one. What is said about it may quote the file, so it is for the user
    /// and in no message of this error.
    #[error("the picture is damaged")]
    Damaged(String),
    /// Something else is wrong with the file.
    #[error("the file cannot be read: {0}")]
    Io(io::Error),
}

impl From<io::Error> for PictureError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Self::Gone,
            io::ErrorKind::PermissionDenied => Self::NotAllowed,
            _ => Self::Io(error),
        }
    }
}

impl From<ImageError> for PictureError {
    fn from(error: ImageError) -> Self {
        Self::Damaged(error.to_string())
    }
}

/// What was read.
#[derive(Debug)]
pub enum Opened {
    /// A picture that stands still.
    Still(Levels),
    /// One that moves, which is not read yet.
    Animation(Animation),
}

/// Reads a picture, upright and turned from there. An animation is not turned yet.
pub fn open(source: &Source, turn: Turn) -> Result<Opened, PictureError> {
    let (found, data) = source.read()?;
    let format = match found.reader {
        Reader::Here(format) => format,
        Reader::Drawing => return Ok(Opened::Still(drawing::draw(&data)?.turned(turn, |it| it))),
        Reader::Ffmpeg => return Err(PictureError::NotHere(found)),
    };
    let still = match format {
        ImageFormat::Gif => return Ok(Opened::Animation(Animation::new(data, format)?)),
        ImageFormat::Png => {
            let decoder = PngDecoder::with_limits(Cursor::new(&data), limits())?;
            if decoder.is_apng()? {
                return Ok(Opened::Animation(Animation::new(data, format)?));
            }
            still(decoder, turn)?
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(Cursor::new(&data))?;
            if decoder.has_animation() {
                return Ok(Opened::Animation(Animation::new(data, format)?));
            }
            still(decoder, turn)?
        }
        _ => {
            let mut reader = ImageReader::with_format(Cursor::new(&data), format);
            reader.limits(limits());
            still(reader.into_decoder()?, turn)?
        }
    };
    Ok(Opened::Still(Levels::cut(still)))
}

/// The size at which a picture is shown, from the start of its file alone. `None` for a drawing, and for what
/// [`open`] refuses, too.
pub fn measure(source: &Source) -> Option<(u32, u32)> {
    match source {
        Source::File(path) => {
            let mut file = open_file(path).ok()?;
            let head = head(&mut file).ok()?;
            file.rewind().ok()?;
            size_of(io::BufReader::new(file), kind::of(&head, path)?)
        }
        Source::Memory { .. } => {
            let (found, data) = source.read().ok()?;
            size_of(Cursor::new(data), found)
        }
    }
}

pub(crate) fn size_of(contents: impl BufRead + Seek, found: &FileType) -> Option<(u32, u32)> {
    let Reader::Here(format) = found.reader else {
        return None;
    };
    let mut decoder = ImageReader::with_format(contents, format)
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    let is_turned = matches!(
        decoder.orientation(),
        Ok(Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH)
    );
    Some(if is_turned {
        (height, width)
    } else {
        (width, height)
    })
}

/// What decoders may allocate. They need more than the pixels alone.
pub(crate) fn limits() -> Limits {
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(3 * MOST_DECODED);
    limits
}

/// Fails if a picture is too large to be shown. A header can claim anything, so this comes before the pixels.
pub(crate) fn check_size(width: u32, height: u32, most: u64) -> Result<(), PictureError> {
    match u64::from(width) * u64::from(height) * 4 > most {
        true => Err(PictureError::TooLarge { width, height }),
        false => Ok(()),
    }
}

fn still(mut decoder: impl ImageDecoder, turn: Turn) -> Result<RgbaImage, PictureError> {
    let (width, height) = decoder.dimensions();
    check_size(width, height, MOST_DECODED)?;
    if decoder.total_bytes() > 2 * MOST_DECODED {
        return Err(PictureError::TooLarge { width, height });
    }
    // A damaged note about it is no reason not to show the picture.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    Ok(turned(picture, turn).into_rgba8())
}

pub(crate) fn turned(mut picture: DynamicImage, turn: Turn) -> DynamicImage {
    let quarters = [
        Orientation::NoTransforms,
        Orientation::Rotate90,
        Orientation::Rotate180,
        Orientation::Rotate270,
    ];
    let to = (0..4).position(|quarter| Turn::quarters(quarter) == turn);
    picture.apply_orientation(quarters[to.unwrap_or(0)]);
    picture
}

/// Opens a file, but not a pipe or a device, which may never end.
fn open_file(path: &Path) -> Result<File, PictureError> {
    match path.metadata()?.is_file() {
        true => Ok(File::open(path)?),
        false => Err(PictureError::Unknown),
    }
}

fn head(file: &mut File) -> io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(HEAD);
    file.take(HEAD as u64).read_to_end(&mut head)?;
    Ok(head)
}

/// Reads a file, but one that cannot be shown only as far as is needed to know that.
fn read(path: &Path) -> Result<(&'static FileType, Arc<[u8]>), PictureError> {
    let mut file = open_file(path)?;
    let contents = head(&mut file)?;
    let found = kind::of(&contents, path).ok_or(PictureError::Unknown)?;
    let most = match found.reader {
        Reader::Here(_) => MOST_BYTES,
        Reader::Drawing => MOST_OF_DRAWING,
        Reader::Ffmpeg => return Err(PictureError::NotHere(found)),
    };
    let length = file.metadata()?.len();
    if length > most {
        return Err(PictureError::TooLong);
    }
    // At its place from the start: the file may be large, and would be here twice while it is moved there.
    let mut whole: Arc<[u8]> = std::iter::repeat_n(0, length as usize).collect();
    let mut len = contents.len().min(whole.len());
    // Nobody else has it yet.
    if let Some(whole) = Arc::get_mut(&mut whole) {
        whole[..len].copy_from_slice(&contents[..len]);
        while len < whole.len() {
            match file.read(&mut whole[len..]) {
                Ok(0) => break,
                Ok(more) => len += more,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    if len < whole.len() {
        // It has become shorter at this moment. What is added to it is seen the next time.
        whole = whole[..len].into();
    }
    Ok((found, whole))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::Rgba;

    pub fn memory(data: impl Into<Arc<[u8]>>) -> Source {
        Source::Memory {
            name: "The copied picture".into(),
            data: data.into(),
        }
    }

    pub fn encoded(picture: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let mut contents = Cursor::new(Vec::new());
        picture.into().write_to(&mut contents, format).unwrap();
        contents.into_inner()
    }

    fn opened(source: &Source) -> Result<RgbaImage, PictureError> {
        match open(source, Turn::NONE)? {
            Opened::Still(levels) => Ok(levels.whole(|pixels| pixels)),
            other => panic!("{other:?}"),
        }
    }

    /// Wider than high, with its upper left corner in red.
    fn corner() -> RgbaImage {
        RgbaImage::from_fn(48, 32, |x, y| match x < 16 && y < 16 {
            true => Rgba([255, 0, 0, 255]),
            false => Rgba([0, 0, 255, 255]),
        })
    }

    /// A JPEG that says how it is to be turned.
    fn photo(orientation: u8) -> Vec<u8> {
        let plain = encoded(DynamicImage::from(corner()).into_rgb8(), ImageFormat::Jpeg);
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
        exif.extend([orientation, 0, 0, 0, 0, 0, 0]);
        let mut photo = plain[..2].to_vec();
        photo.extend([0xff, 0xe1]);
        photo.extend((exif.len() as u16 + 2).to_be_bytes());
        photo.extend(exif);
        photo.extend(&plain[2..]);
        photo
    }

    #[test]
    fn photos_are_upright() {
        // The corner that is red once the picture is upright, by the numbers of the format.
        let corners = [
            (false, false),
            (true, false),
            (true, true),
            (false, true),
            (false, false),
            (true, false),
            (true, true),
            (false, true),
        ];
        for (index, (is_right, is_low)) in corners.into_iter().enumerate() {
            let orientation = index as u8 + 1;
            let source = memory(photo(orientation));
            let picture = opened(&source).unwrap();
            let expected = if orientation < 5 { (48, 32) } else { (32, 48) };
            assert_eq!(picture.dimensions(), expected, "{orientation}");
            assert_eq!(measure(&source), Some(expected));
            let x = if is_right { expected.0 - 8 } else { 7 };
            let y = if is_low { expected.1 - 8 } else { 7 };
            let Rgba([red, _, blue, _]) = *picture.get_pixel(x, y);
            assert!(red > 200 && blue < 50, "{orientation}: {red} {blue}");
        }
        // A number that means nothing.
        assert_eq!(opened(&memory(photo(9))).unwrap().dimensions(), (48, 32));
    }

    #[test]
    fn a_turn_comes_on_top_of_it() {
        let Ok(Opened::Still(turned)) = open(&memory(photo(6)), Turn::quarters(-1)) else {
            panic!("a picture");
        };
        assert_eq!(turned.size, (48, 32));
        let whole = turned.whole(|pixels| pixels);
        assert!(whole.get_pixel(7, 7)[0] > 200);
    }

    #[test]
    fn every_usual_format_is_read() {
        use ImageFormat::{Bmp, Jpeg, Png, Tiff, WebP};
        for format in [Bmp, Jpeg, Png, Tiff, WebP] {
            let picture = DynamicImage::from(corner());
            let picture = match format {
                Jpeg => picture.into_rgb8().into(),
                _ => picture,
            };
            let source = memory(encoded(picture, format));
            let read = opened(&source).unwrap();
            assert_eq!(read.dimensions(), (48, 32), "{format:?}");
            assert!(read.get_pixel(3, 3)[0] > 240, "{format:?}");
            assert_eq!(measure(&source), Some((48, 32)));
        }
    }

    #[test]
    fn rare_kinds_of_colors_are_read() {
        let deep = image::ImageBuffer::from_pixel(3, 2, Rgba([0xffff_u16, 0x8080, 0, 0x4040]));
        let deep = encoded(DynamicImage::ImageRgba16(deep), ImageFormat::Png);
        let picture = opened(&memory(deep)).unwrap();
        assert_eq!(picture.get_pixel(1, 1).0, [255, 128, 0, 64]);
        // For printing, with four inks: rgb(200, 40, 30).
        let print = *include_bytes!("../tests/fixtures/cmyk.jpg");
        let Rgba([red, green, blue, alpha]) = *opened(&memory(print)).unwrap().get_pixel(4, 4);
        assert!(red > 170 && green < 80 && blue < 80, "{red} {green} {blue}");
        assert_eq!(alpha, 255);
    }

    #[test]
    fn what_is_cut_off_is_damaged() {
        let mut png = encoded(corner(), ImageFormat::Png);
        png.truncate(png.len() / 2);
        let error = opened(&memory(png)).unwrap_err();
        assert!(matches!(error, PictureError::Damaged(_)), "{error}");
        let error = opened(&memory(*b"\x89PNG\r\n\x1a\n")).unwrap_err();
        assert!(matches!(error, PictureError::Damaged(_)), "{error}");
    }

    #[test]
    fn a_header_can_claim_anything() {
        let mut bmp = encoded(corner(), ImageFormat::Bmp);
        bmp[18..22].copy_from_slice(&60_000_u32.to_le_bytes());
        bmp[22..26].copy_from_slice(&60_000_u32.to_le_bytes());
        let error = opened(&memory(bmp)).unwrap_err();
        let expected = PictureError::TooLarge {
            width: 60_000,
            height: 60_000,
        };
        assert_eq!(error.to_string(), expected.to_string());
    }

    #[test]
    fn files_say_what_is_wrong_with_them() {
        let folder = tempfile::tempdir().unwrap();
        let file = |name: &str, contents: &[u8]| {
            let file = folder.path().join(name);
            std::fs::write(&file, contents).unwrap();
            Source::File(file)
        };
        let why = |source: &Source| open(source, Turn::NONE).unwrap_err();
        assert!(matches!(why(&file("a.png", b"")), PictureError::Unknown));
        assert!(matches!(
            why(&file("b.png", b"text")),
            PictureError::Unknown
        ));
        let gone = Source::File(folder.path().join("c.png"));
        assert!(matches!(why(&gone), PictureError::Gone));
        let folder_itself = Source::File(folder.path().to_owned());
        assert!(matches!(why(&folder_itself), PictureError::Unknown));
        let video = file("d.mp4", b"\0\0\0\x18ftypisom\0\0\0\0isommp41");
        assert!(matches!(why(&video), PictureError::NotHere(it) if it.name == "MP4"));
        assert_eq!(measure(&video), None);
        let photo = file("e.png", &photo(6));
        assert_eq!(opened(&photo).unwrap().dimensions(), (32, 48));
        assert_eq!(measure(&photo), Some((32, 48)));
        let long = vec![7; 3 * HEAD];
        let long = [&b"GIF89a"[..], &long].concat();
        let (_, read) = file("f.gif", &long).read().unwrap();
        assert!(*read == *long);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_not_waited_for() {
        let folder = tempfile::tempdir().unwrap();
        let link = folder.path().join("a.png");
        std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
        let error = open(&Source::File(link), Turn::NONE).unwrap_err();
        assert!(matches!(error, PictureError::Unknown));
    }

    #[test]
    fn the_same_file_is_the_same() {
        let (a, b) = (memory(*b"a"), memory(*b"a"));
        assert_eq!(a, a.clone());
        assert_ne!(a, b);
        let file = |name: &str| Source::File(name.into());
        assert_eq!(file("a"), file("a"));
        assert_ne!(file("a"), a);
        assert_eq!(file("/home/you/a b.png").name(), "a b.png");
    }
}
