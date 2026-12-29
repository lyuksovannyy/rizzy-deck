//! Making the file of a changed picture, and what is lost on the way.

use crate::any_path::AnyPath;
use crate::doc::ContentId;
use crate::exif::Exif;
use crate::kind::{self, HEAD, Reader};
use crate::picture::{self, Opened, PictureError, Source};
use crate::{Kind, Levels, Turn};
use image::codecs::bmp::BmpEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::tiff::TiffEncoder;
use image::codecs::webp::WebPEncoder;
use image::error::UnsupportedError;
use image::{
    DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat, ImageReader,
    ImageResult, RgbaImage,
};
use serde::{Deserialize, Serialize};
use std::io::{self, Cursor};
use std::path::Path;

/// The formats of files that are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Without loss, for everything.
    Png,
    /// Small, for photos.
    Jpeg,
    /// Without loss, and smaller than PNG.
    WebP,
    /// Old, and large.
    Bmp,
    /// For printing and archives.
    Tiff,
}

/// The usual quality of a JPEG.
pub const QUALITY: u8 = 92;
/// Those to choose from.
pub const QUALITIES: [u8; 4] = [75, 85, QUALITY, 98];

/// The most that one part of a JPEG can have, without the marks around a block of a camera.
const MOST_IN_JPEG: usize = 65_000;

impl Format {
    /// All of them.
    pub const ALL: [Self; 5] = [Self::Png, Self::Jpeg, Self::WebP, Self::Bmp, Self::Tiff];

    /// What it is called.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
            Self::Bmp => "BMP",
            Self::Tiff => "TIFF",
        }
    }

    /// The end of the names of its files.
    pub const fn ending(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
        }
    }

    /// Whether something can be seen through its pictures.
    pub const fn has_transparency(self) -> bool {
        !matches!(self, Self::Jpeg)
    }

    /// Whether it can say what a camera wrote.
    const fn has_exif(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg | Self::WebP)
    }

    const fn has_profile(self) -> bool {
        !matches!(self, Self::Bmp)
    }

    fn of(format: ImageFormat) -> Option<Self> {
        Some(match format {
            ImageFormat::Png => Self::Png,
            ImageFormat::Jpeg => Self::Jpeg,
            ImageFormat::WebP => Self::WebP,
            ImageFormat::Bmp => Self::Bmp,
            ImageFormat::Tiff => Self::Tiff,
            _ => return None,
        })
    }

    /// What the name of a file says.
    pub fn by_name(file: &Path) -> Option<Self> {
        match kind::by_name(file)?.reader {
            Reader::Here(format) => Self::of(format),
            _ => None,
        }
    }
}

/// What a file has besides its pixels.
#[derive(Debug, Clone, Default)]
pub struct Notes {
    /// Its format, if that can be written.
    pub format: Option<Format>,
    /// What its format is called.
    pub format_name: &'static str,
    /// What a camera wrote.
    pub exif: Option<Exif>,
    /// It wrote something, but that is damaged.
    pub is_exif_damaged: bool,
    /// Its colors.
    pub profile: Option<Vec<u8>>,
    /// Ratings, captions and the like.
    pub has_xmp: bool,
    /// More than 8 bits for each color.
    pub is_deep: bool,
    /// How many pictures are in the file.
    pub pages: u32,
    /// Another program has read it, and nobody knows what else there is.
    pub is_foreign: bool,
}

impl Notes {
    /// Whether it says where it was taken.
    pub fn has_location(&self) -> bool {
        self.exif.as_ref().is_some_and(Exif::has_location)
    }
}

/// A picture to be edited.
pub struct Original {
    /// All pixels, upright.
    pub pixels: RgbaImage,
    /// Whether something can be seen through it.
    pub is_transparent: bool,
    /// What the file was like when it was read.
    pub content: ContentId,
    /// What else there was.
    pub notes: Notes,
}

/// Why a picture cannot be edited.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    /// It cannot be read at all.
    #[error(transparent)]
    Picture(#[from] PictureError),
    /// It has more pixels than [`MOST_EDITED`](crate::edit::MOST_EDITED).
    #[error("{width} x {height} pixels are too many to be edited")]
    TooLarge {
        /// In pixels.
        width: u32,
        /// In pixels.
        height: u32,
    },
    /// It moves.
    #[error("an animation is not edited as a picture")]
    Moves,
}

fn check_size((width, height): (u32, u32)) -> Result<(), EditError> {
    match u64::from(width) * u64::from(height) > crate::edit::MOST_EDITED {
        true => Err(EditError::TooLarge { width, height }),
        false => Ok(()),
    }
}

impl Original {
    /// Reads a file to edit it. A format that another program reads is [`PictureError::NotHere`]; see
    /// [`of_pixels`](Self::of_pixels).
    pub fn open(file: &Path) -> Result<Self, EditError> {
        Self::read(Source::File(file.to_owned()))
    }

    /// The same for something that need not be in a file.
    pub fn read(source: Source) -> Result<Self, EditError> {
        if let Some(size) = picture::measure(&source) {
            check_size(size)?;
        }
        // Before the pixels, so that a change in between is noticed.
        let content = match &source {
            Source::File(file) => ContentId::whole(file).map_err(PictureError::from)?,
            // Nothing is kept about it.
            Source::Memory { data, .. } => ContentId {
                bytes: data.len() as u64,
                modified: None,
                sha256: None,
            },
        };
        let opened = picture::open(&source, Turn::NONE)?;
        let Opened::Still(levels) = opened else {
            return Err(EditError::Moves);
        };
        let notes = match &source {
            Source::File(file) => {
                let data = std::fs::read(file).map_err(PictureError::from)?;
                read_notes(&data, file)?
            }
            Source::Memory { name, data } => read_notes(data, Path::new(name))?,
        };
        Self::of_levels(&levels, content, notes)
    }

    /// The same for a file whose pixels another program has read.
    pub fn of_pixels(file: &Path, pixels: RgbaImage) -> Result<Self, EditError> {
        check_size(pixels.dimensions())?;
        let content = ContentId::whole(file).map_err(PictureError::from)?;
        let name = kind::by_name(file).map_or("This format", |found| found.name);
        let notes = Notes {
            format_name: name,
            is_foreign: true,
            pages: 1,
            ..Notes::default()
        };
        Ok(Self {
            is_transparent: is_transparent(&pixels),
            pixels,
            content,
            notes,
        })
    }

    fn of_levels(levels: &Levels, content: ContentId, notes: Notes) -> Result<Self, EditError> {
        check_size(levels.size)?;
        Ok(Self {
            pixels: levels.whole(|pixels| pixels),
            is_transparent: levels.is_transparent,
            content,
            notes,
        })
    }

    /// The format of its versions: its own, or one that can be written.
    pub fn format(&self) -> Format {
        match (self.notes.format, self.is_transparent) {
            (Some(format), _) => format,
            (None, true) => Format::Png,
            (None, false) => Format::Jpeg,
        }
    }
}

fn is_transparent(pixels: &RgbaImage) -> bool {
    pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] < 255)
}

/// `name` counts only if the contents do not say what they are.
fn read_notes(data: &[u8], name: &Path) -> Result<Notes, PictureError> {
    let found = kind::of(&data[..data.len().min(HEAD)], name).ok_or(PictureError::Unknown)?;
    let mut notes = Notes {
        format_name: found.name,
        pages: 1,
        ..Notes::default()
    };
    let Reader::Here(format) = found.reader else {
        return Ok(notes);
    };
    notes.format = Format::of(format).filter(|_| found.kind == Kind::Picture);
    if format == ImageFormat::Tiff {
        notes.pages = pages(data);
        // The decoder does not give it.
        notes.exif = Exif::read(data);
    }
    let mut decoder = ImageReader::with_format(Cursor::new(data), format).into_decoder()?;
    let color = decoder.color_type();
    notes.is_deep = color.bytes_per_pixel() > color.channel_count();
    // What cannot be read here is lost, but no reason not to edit the picture.
    if let Some(exif) = decoder.exif_metadata().ok().flatten() {
        notes.exif = Exif::read(&exif);
        notes.is_exif_damaged = notes.exif.is_none();
    }
    notes.has_xmp = matches!(decoder.xmp_metadata(), Ok(Some(_)));
    notes.profile = decoder.icc_profile().ok().flatten();
    Ok(notes)
}

/// How many pictures there are in a TIFF.
fn pages(data: &[u8]) -> u32 {
    let is_big_end = data.starts_with(b"MM");
    let number = |at: usize, length: usize| -> Option<usize> {
        let bytes = data.get(at..at.checked_add(length)?)?;
        let add = |all: usize, byte: &u8| (all << 8) | usize::from(*byte);
        Some(match is_big_end {
            true => bytes.iter().fold(0, add),
            false => bytes.iter().rev().fold(0, add),
        })
    };
    // Files over 4 GB have longer numbers.
    let is_long = number(2, 2) == Some(43);
    let (count, entry, place) = if is_long { (8, 20, 8) } else { (2, 12, 4) };
    let mut next = number(if is_long { 8 } else { 4 }, place);
    let mut pages = 0;
    while let Some(at) = next.filter(|at| *at > 0) {
        pages += 1;
        let end = number(at, count)
            .and_then(|entries| entries.checked_mul(entry))
            .and_then(|length| at.checked_add(count + length));
        // One that leads back to itself goes on forever.
        next = end
            .and_then(|end| number(end, place))
            .filter(|_| pages < 10_000);
    }
    pages.max(1)
}

/// What becomes of what a file says about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// Everything that the format can say.
    All,
    /// The same without the place where it was taken.
    WithoutLocation,
    /// Nothing but the colors.
    Nothing,
}

/// The file to be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    /// Its format.
    pub format: Format,
    /// How good a JPEG is, from 1 to 100.
    pub quality: u8,
    /// What it says about itself.
    pub keep: Keep,
}

/// Something that the new file does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    /// Ratings, captions and the like.
    Xmp,
    /// More than 8 bits for each color.
    Depth,
    /// What the camera wrote, as it is damaged.
    DamagedExif,
    /// What the camera wrote, as the format has no place for it, or not enough.
    Exif,
    /// The part of it that only its maker can read.
    MakerNote,
    /// The colors that the file was made for.
    Profile,
    /// What can be seen through it becomes white.
    Transparency,
    /// Nobody knows what another program did not say.
    Unknown,
}

/// What becomes of the place where a picture was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    /// The file does not say it.
    None,
    /// The new file says it as well.
    Kept,
    /// It does not.
    Removed,
}

/// The block of the camera for the new file, if there is one.
fn exif_for(notes: &Notes, output: Output, size: (u32, u32)) -> Option<Vec<u8>> {
    if !output.format.has_exif() || output.keep == Keep::Nothing {
        return None;
    }
    let mut exif = notes.exif.clone()?;
    exif.set_size(size);
    if output.keep == Keep::WithoutLocation {
        exif.remove_location();
    }
    let block = exif.write()?;
    (output.format != Format::Jpeg || block.len() <= MOST_IN_JPEG).then_some(block)
}

/// Whether a profile is for red, green and blue, which is what the pixels are.
fn profile_for(notes: &Notes, output: Output) -> Option<&Vec<u8>> {
    let profile = notes.profile.as_ref()?;
    let is_ours = output.format.has_profile() && profile.get(16..20) == Some(b"RGB ");
    is_ours.then_some(profile)
}

/// What the new file will not have, and what becomes of the location.
pub fn losses(original: &Original, output: Output) -> (Vec<Loss>, Location) {
    let notes = &original.notes;
    let exif = exif_for(notes, output, (1, 1));
    let location = match (notes.has_location(), &exif, output.keep) {
        (false, ..) => Location::None,
        (true, Some(_), Keep::All) => Location::Kept,
        _ => Location::Removed,
    };
    // What becomes of the place is said for itself.
    let mut others = notes.exif.clone();
    if let (Some(others), Keep::WithoutLocation) = (&mut others, output.keep) {
        others.remove_location();
    }
    let is_exif_gone = exif.is_none() && others.as_ref().is_some_and(Exif::says_something);
    let has_maker_note = notes.exif.as_ref().is_some_and(Exif::had_maker_note);
    let all = [
        (Loss::Unknown, notes.is_foreign),
        (
            Loss::Transparency,
            original.is_transparent && !output.format.has_transparency(),
        ),
        (Loss::Depth, notes.is_deep),
        (Loss::Xmp, notes.has_xmp),
        (Loss::DamagedExif, notes.is_exif_damaged),
        (Loss::Exif, is_exif_gone),
        (Loss::MakerNote, has_maker_note && !is_exif_gone),
        (
            Loss::Profile,
            notes.profile.is_some() && profile_for(notes, output).is_none(),
        ),
    ];
    let lost = all.into_iter().filter(|(_, is_lost)| *is_lost);
    (lost.map(|(loss, _)| loss).collect(), location)
}

/// Makes the contents of a file of these pixels.
pub fn encode(pixels: RgbaImage, notes: &Notes, output: Output) -> ImageResult<Vec<u8>> {
    let size = pixels.dimensions();
    let exif = exif_for(notes, output, size);
    let profile = profile_for(notes, output).cloned();
    let picture = match (is_transparent(&pixels), output.format.has_transparency()) {
        (true, true) => DynamicImage::from(pixels),
        (true, false) => DynamicImage::from(on_white(pixels)).into_rgb8().into(),
        (false, _) => DynamicImage::from(pixels).into_rgb8().into(),
    };
    let mut file = Cursor::new(Vec::new());
    match output.format {
        Format::Png => write(PngEncoder::new(&mut file), &picture, exif, profile),
        Format::Jpeg => {
            let encoder = JpegEncoder::new_with_quality(&mut file, output.quality.clamp(1, 100));
            write(encoder, &picture, exif, profile)
        }
        Format::WebP => write(
            WebPEncoder::new_lossless(&mut file),
            &picture,
            exif,
            profile,
        ),
        Format::Bmp => write(BmpEncoder::new(&mut file), &picture, exif, profile),
        Format::Tiff => write(TiffEncoder::new(&mut file), &picture, exif, profile),
    }?;
    Ok(file.into_inner())
}

fn write(
    mut encoder: impl ImageEncoder,
    picture: &DynamicImage,
    exif: Option<Vec<u8>>,
    profile: Option<Vec<u8>>,
) -> ImageResult<()> {
    let set = |done: Result<(), UnsupportedError>| done.map_err(image::ImageError::Unsupported);
    if let Some(exif) = exif {
        set(encoder.set_exif_metadata(exif))?;
    }
    if let Some(profile) = profile {
        set(encoder.set_icc_profile(profile))?;
    }
    let color = ExtendedColorType::from(picture.color());
    encoder.write_image(picture.as_bytes(), picture.width(), picture.height(), color)
}

fn on_white(mut pixels: RgbaImage) -> RgbaImage {
    for [r, g, b, a] in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(*a);
        let mixed =
            |value: u8| ((u16::from(value) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        [*r, *g, *b, *a] = [mixed(*r), mixed(*g), mixed(*b), 255];
    }
    pixels
}

/// Whether a file that was written is a picture of this size.
pub fn check(file: &Path, size: (u32, u32)) -> io::Result<()> {
    match picture::measure(&Source::File(file.to_owned())) {
        Some(found) if found == size => Ok(()),
        _ => Err(io::Error::other("the new file cannot be read")),
    }
}

/// How the user saved a picture last, somewhere else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveChoice {
    /// Its format, if it was not that of the original.
    pub format: Option<Format>,
    /// How good a JPEG is.
    pub quality: u8,
    /// Where it went.
    pub folder: Option<AnyPath>,
}

impl Default for SaveChoice {
    fn default() -> Self {
        Self {
            format: None,
            quality: QUALITY,
            folder: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::tests::{CAMERA, PREVIEW, WHERE, block};
    use crate::picture::tests::encoded;
    use image::Rgba;

    fn has(file: &[u8], part: &[u8]) -> bool {
        file.windows(part.len()).any(|it| it == part)
    }

    fn profile(space: &[u8; 4]) -> Vec<u8> {
        let mut profile = vec![0; 128];
        profile[16..20].copy_from_slice(space);
        profile.extend(b"the colors");
        profile
    }

    /// A picture of 48 x 32 pixels with everything that a file can have.
    fn rich(format: Format, space: &[u8; 4]) -> Vec<u8> {
        let pixels = RgbaImage::from_fn(48, 32, |x, _| Rgba([x as u8 * 5, 120, 200, 255]));
        let picture = DynamicImage::from(pixels).into_rgb8().into();
        let mut file = Cursor::new(Vec::new());
        let (exif, profile) = (Some(block(true, 6)), Some(profile(space)));
        match format {
            Format::Png => write(PngEncoder::new(&mut file), &picture, exif, profile),
            Format::WebP => write(
                WebPEncoder::new_lossless(&mut file),
                &picture,
                exif,
                profile,
            ),
            _ => write(JpegEncoder::new(&mut file), &picture, exif, profile),
        }
        .unwrap();
        file.into_inner()
    }

    fn open(name: &str, contents: &[u8]) -> Result<Original, EditError> {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(name);
        std::fs::write(&file, contents).unwrap();
        Original::open(&file)
    }

    fn output(format: Format, keep: Keep) -> Output {
        Output {
            format,
            quality: QUALITY,
            keep,
        }
    }

    #[test]
    fn what_the_camera_wrote_goes_along_without_the_preview() {
        for format in [Format::Jpeg, Format::Png, Format::WebP] {
            let file = rich(format, b"RGB ");
            assert!(has(&file, PREVIEW) && has(&file, WHERE), "{format:?}");
            let original = open("a", &file).unwrap();
            // Upright.
            assert_eq!(original.pixels.dimensions(), (32, 48));
            assert_eq!(original.notes.format, Some(format));
            for keep in [Keep::All, Keep::WithoutLocation, Keep::Nothing] {
                let output = output(format, keep);
                let new = encode(original.pixels.clone(), &original.notes, output).unwrap();
                let case = format!("{format:?} {keep:?}");
                assert!(!has(&new, PREVIEW), "{case}");
                assert_eq!(has(&new, WHERE), keep == Keep::All, "{case}");
                assert_eq!(has(&new, CAMERA), keep != Keep::Nothing, "{case}");
                let again = open("b", &new).unwrap();
                // It is not turned a second time.
                assert_eq!(again.pixels.dimensions(), (32, 48), "{case}");
                assert_eq!(again.notes.profile, original.notes.profile, "{case}");
                assert_eq!(again.notes.has_location(), keep == Keep::All);
                let (lost, location) = losses(&original, output);
                let expected = match keep {
                    Keep::All => Location::Kept,
                    _ => Location::Removed,
                };
                assert_eq!(location, expected);
                assert_eq!(lost.contains(&Loss::MakerNote), keep != Keep::Nothing);
                if format != Format::Jpeg {
                    assert!(again.pixels == original.pixels, "{case}");
                }
            }
        }
    }

    #[test]
    fn what_is_lost_is_said() {
        let print = open("a.jpg", &rich(Format::Jpeg, b"CMYK")).unwrap();
        let (lost, _) = losses(&print, output(Format::Jpeg, Keep::All));
        assert_eq!(lost, [Loss::MakerNote, Loss::Profile]);
        let (lost, location) = losses(&print, output(Format::Bmp, Keep::All));
        assert_eq!(lost, [Loss::Exif, Loss::Profile]);
        assert_eq!(location, Location::Removed);

        let deep = image::ImageBuffer::from_pixel(3, 2, Rgba([0xffff_u16, 0x8080, 0, 0x4040]));
        let deep = encoded(DynamicImage::ImageRgba16(deep), ImageFormat::Png);
        let deep = open("a.png", &deep).unwrap();
        let (lost, location) = losses(&deep, output(Format::Jpeg, Keep::All));
        assert_eq!(
            (lost, location),
            (vec![Loss::Transparency, Loss::Depth], Location::None)
        );
        let (lost, _) = losses(&deep, output(Format::Png, Keep::All));
        assert_eq!(lost, [Loss::Depth]);
        let new = encode(deep.pixels, &deep.notes, output(Format::Jpeg, Keep::All)).unwrap();
        let new = open("b.jpg", &new).unwrap();
        // A quarter of orange on white.
        let Rgba([r, g, b, _]) = *new.pixels.get_pixel(1, 1);
        assert!(
            r > 250 && (218..230).contains(&g) && (185..198).contains(&b),
            "{r} {g} {b}"
        );
    }

    #[test]
    fn a_damaged_block_of_the_camera_is_left_out() {
        let mut file = Cursor::new(Vec::new());
        let picture = DynamicImage::new_rgb8(4, 4);
        let bad = Some(b"MM\0\x2a\xff\0\0\0by the lake".to_vec());
        write(JpegEncoder::new(&mut file), &picture, bad, None).unwrap();
        let original = open("a.jpg", &file.into_inner()).unwrap();
        let output = output(Format::Jpeg, Keep::All);
        assert_eq!(
            losses(&original, output),
            (vec![Loss::DamagedExif], Location::None)
        );
        let new = encode(original.pixels, &original.notes, output).unwrap();
        assert!(!has(&new, WHERE));
    }

    #[test]
    fn every_format_is_written_and_read_again() {
        let pixels = RgbaImage::from_fn(31, 17, |x, y| Rgba([x as u8 * 8, y as u8 * 9, 3, 255]));
        let mut clear = pixels.clone();
        clear.put_pixel(0, 0, Rgba([1, 2, 3, 100]));
        for format in Format::ALL {
            for pixels in [&pixels, &clear] {
                let output = output(format, Keep::All);
                let new = encode(pixels.clone(), &Notes::default(), output).unwrap();
                let folder = tempfile::tempdir().unwrap();
                let file = folder.path().join(format!("a.{}", format.ending()));
                std::fs::write(&file, &new).unwrap();
                check(&file, (31, 17)).unwrap();
                assert!(check(&file, (17, 31)).is_err());
                assert_eq!(Format::by_name(&file), Some(format));
                let again = Original::open(&file).unwrap();
                assert_eq!((again.format(), again.notes.pages), (format, 1));
                if format.has_transparency() {
                    assert!(again.pixels == *pixels, "{format:?}");
                }
                std::fs::write(&file, &new[..new.len() / 2]).unwrap();
                assert!(Original::open(&file).is_err(), "{format:?}");
            }
        }
    }

    #[test]
    fn what_cannot_be_edited_says_so() {
        let mut gif = Vec::new();
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        for _ in 0..2 {
            let frame = image::Frame::new(RgbaImage::new(4, 4));
            encoder.encode_frame(frame).unwrap();
        }
        drop(encoder);
        assert!(matches!(open("a.gif", &gif), Err(EditError::Moves)));
        let mut huge = encoded(RgbaImage::new(4, 4), ImageFormat::Bmp);
        huge[18..22].copy_from_slice(&20_000_u32.to_le_bytes());
        huge[22..26].copy_from_slice(&6_000_u32.to_le_bytes());
        let error = open("a.bmp", &huge).err().unwrap();
        assert!(matches!(
            error,
            EditError::TooLarge {
                width: 20_000,
                height: 6_000
            }
        ));
        let drawing = b"<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'/>";
        let drawing = open("a.svg", drawing).unwrap();
        assert_eq!(
            (drawing.notes.format, drawing.format()),
            (None, Format::Png)
        );
    }

    #[test]
    fn the_pages_of_a_tiff_are_counted() {
        let one = encoded(DynamicImage::new_rgb8(4, 4), ImageFormat::Tiff);
        assert_eq!(pages(&one), 1);
        // Lists without entries, each of which leads to the next.
        let two = b"II\x2a\0\x08\0\0\0\0\0\x0e\0\0\0\0\0\0\0\0\0";
        assert_eq!(pages(two), 2);
        let mut long = b"MM\0\x2b\0\x08\0\0".to_vec();
        long.extend(16_u64.to_be_bytes());
        long.extend(0_u64.to_be_bytes());
        long.extend(32_u64.to_be_bytes());
        long.extend([0; 16]);
        assert_eq!(pages(&long), 2);
        let round = b"II\x2a\0\x08\0\0\0\0\0\x08\0\0\0";
        assert_eq!(pages(round), 10_000);
        assert_eq!(pages(b"II"), 1);
    }
}
