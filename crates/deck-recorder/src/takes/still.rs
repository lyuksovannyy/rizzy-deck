//! Pictures that stand still, in the formats that need ffmpeg: HEIC, AVIF and JPEG XL.

use super::decode::{Running, StopSwitch, input, missing_decoder};
use super::media::Halt;
use crate::error::RecorderError;
use crate::ffmpeg::Ffmpeg;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek as _, SeekFrom};
use std::path::Path;
use std::process::Stdio;

/// The first bytes of a JPEG XL file, with and without a container.
const JPEG_XL: [&[u8]; 2] = [
    &[0xff, 0x0a],
    &[0, 0, 0, 12, b'J', b'X', b'L', b' ', 0x0d, 0x0a, 0x87, 0x0a],
];
/// The longest list of boxes with the sizes that is looked through. A phone writes a few kilobytes.
const MOST_OF_META: u64 = 16 << 20;
/// The longest header of what ffmpeg writes.
const MOST_OF_HEADER: usize = 512;

/// A picture: red, green, blue and alpha, upright, row after row from the top.
#[derive(Clone, PartialEq, Eq)]
pub struct Still {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
    /// Four bytes for each.
    pub pixels: Vec<u8>,
}

impl fmt::Debug for Still {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Still({} x {})", self.width, self.height)
    }
}

/// Why there is no picture.
#[derive(Debug, thiserror::Error)]
pub enum StillError {
    /// It needs more memory than it may.
    #[error("{width} x {height} pixels are too many")]
    TooLarge {
        /// In pixels.
        width: u32,
        /// In pixels.
        height: u32,
    },
    /// ffmpeg gave only a part of it. Phones store a photo in many small pieces, which older versions do not put
    /// together.
    #[error("this ffmpeg reads only a part of such a picture; a newer one is needed")]
    OnlyAPart,
    /// ffmpeg is missing or cannot read it.
    #[error(transparent)]
    Recorder(#[from] RecorderError),
}

/// Reads a picture, the first one if there are more. `most` is how many bytes its pixels may take. Blocks; `halt` ends
/// it with [`RecorderError::Closed`].
///
/// ffmpeg turns it upright by itself, and puts together the pieces of a photo, but only as long as nobody says which
/// of the streams is wanted.
pub fn still(ffmpeg: &Ffmpeg, file: &Path, most: u64, halt: &Halt) -> Result<Still, StillError> {
    let what = format!("reading {}", file.display());
    let failed = |error| RecorderError::io(what.clone())(error);
    let mut source = File::open(file).map_err(failed)?;
    let mut head = Vec::new();
    source
        .by_ref()
        .take(12)
        .read_to_end(&mut head)
        .map_err(failed)?;
    let is_jpeg_xl = JPEG_XL.iter().any(|mark| head.starts_with(mark));

    let mut command = ffmpeg.command();
    command.args(["-protocol_whitelist", "file,pipe", "-i"]);
    if is_jpeg_xl {
        // By its name ffmpeg would take "a%03d.jxl" for all of "a001.jxl", "a002.jxl" and so on.
        source.seek(SeekFrom::Start(0)).map_err(failed)?;
        command.arg("pipe:0").stdin(Stdio::from(source));
    } else {
        command.arg(input(file)).stdin(Stdio::null());
    }
    let to = "-an -sn -frames:v 1 -pix_fmt rgba -c:v pam -f image2pipe pipe:1";
    command.args(to.split(' '));
    let mut running = Running::start_as_it_is(&mut command, what.clone())?;
    let stop = StopSwitch::default();
    stop.watch(&running.tree);
    halt.watch(stop.stopper());

    let read = running.out.as_mut().map(|out| read_pam(out, most));
    let read = match read {
        Some(Err(error)) if error.kind() == io::ErrorKind::UnexpectedEof => None,
        Some(Err(error)) => return Err(RecorderError::io(what)(error).into()),
        Some(Ok(Err(error))) => return Err(error),
        Some(Ok(Ok(picture))) => Some(picture),
        None => None,
    };
    if halt.is_set() {
        return Err(RecorderError::Closed.into());
    }
    let Some(picture) = read else {
        let error = running.failure().unwrap_or_else(|| RecorderError::Ffmpeg {
            what,
            message: "there is no picture in it".to_owned(),
        });
        return Err(match &error {
            RecorderError::Ffmpeg { message, .. } => missing_decoder(message)
                .map_or(error, RecorderError::NoDecoder)
                .into(),
            _ => error.into(),
        });
    };
    let area = |(width, height): (u32, u32)| u64::from(width) * u64::from(height);
    let whole = still_size(file).map_or(0, area);
    if area((picture.width, picture.height)) < whole / 2 {
        return Err(StillError::OnlyAPart);
    }
    Ok(picture)
}

/// Reads a picture in the format PAM with four channels. Fails with `UnexpectedEof` if there is none, or not all of it.
fn read_pam(from: &mut impl Read, most: u64) -> io::Result<Result<Still, StillError>> {
    const END: &[u8] = b"ENDHDR\n";
    let mut header = Vec::new();
    while !header.ends_with(END) {
        let mut byte = [0];
        from.read_exact(&mut byte)?;
        header.push(byte[0]);
        if header.len() > MOST_OF_HEADER {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let header = String::from_utf8_lossy(&header);
    let number = |name: &str| {
        let line = header.lines().find_map(|line| line.strip_prefix(name))?;
        line.trim().parse::<u32>().ok()
    };
    let (Some(width), Some(height), Some(4), Some(255)) = (
        number("WIDTH "),
        number("HEIGHT "),
        number("DEPTH "),
        number("MAXVAL "),
    ) else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let bytes = u64::from(width) * u64::from(height) * 4;
    if bytes > most {
        return Ok(Err(StillError::TooLarge { width, height }));
    }
    let mut pixels = vec![0; usize::try_from(bytes).map_err(io::Error::other)?];
    from.read_exact(&mut pixels)?;
    Ok(Ok(Still {
        width,
        height,
        pixels,
    }))
}

/// The size of a HEIC or AVIF picture as its file says it, before it is turned upright. It reads only the start.
///
/// Such a file has a list of properties (`ispe`) with the sizes of everything in it: the whole picture, the pieces it is
/// made of, a preview, a map of depths. The largest is the whole.
pub fn still_size(file: &Path) -> Option<(u32, u32)> {
    let mut file = File::open(file).ok()?;
    let length = file.metadata().ok()?.len();
    let mut at = 0;
    // The first box is the type of the file, and all others that matter are in "meta".
    while at < length {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0; 16];
        file.read_exact(&mut head).ok()?;
        let short = u32::from_be_bytes(*head.first_chunk()?);
        let (inside, size) = match short {
            0 => (8, length - at),
            1 => (16, u64::from_be_bytes(*head.last_chunk()?)),
            size => (8, u64::from(size)),
        };
        if at == 0 && head[4..8] != *b"ftyp" || size < inside {
            return None;
        }
        if head[4..8] == *b"meta" {
            file.seek(SeekFrom::Start(at + inside)).ok()?;
            let mut meta = Vec::new();
            let most = (size - inside).min(MOST_OF_META);
            file.take(most).read_to_end(&mut meta).ok()?;
            return largest_size(&meta);
        }
        at = at.checked_add(size)?;
    }
    None
}

/// The largest size among the properties in a box "meta".
fn largest_size(meta: &[u8]) -> Option<(u32, u32)> {
    let sizes = meta.windows(16).filter(|part| part.starts_with(b"ispe"));
    let number = |bytes: &[u8]| Some(u32::from_be_bytes(*bytes.first_chunk()?));
    let sizes = sizes.filter_map(|part| Some((number(&part[8..])?, number(&part[12..])?)));
    sizes.max_by_key(|(width, height)| u64::from(*width) * u64::from(*height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn boxed(name: &[u8; 4], inside: &[u8]) -> Vec<u8> {
        let size = (inside.len() as u32 + 8).to_be_bytes();
        [&size, &name[..], inside].concat()
    }

    fn size_property(width: u32, height: u32) -> Vec<u8> {
        let sides = [[0; 4], width.to_be_bytes(), height.to_be_bytes()];
        boxed(b"ispe", &sides.concat())
    }

    #[test]
    fn the_size_of_a_photo_is_that_of_the_whole() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.heic");
        let size = |contents: &[u8]| {
            std::fs::write(&file, contents).unwrap();
            still_size(&file)
        };
        let start = boxed(b"ftyp", b"heic\0\0\0\0mif1heic");
        let sizes = [
            size_property(512, 512),
            size_property(4032, 3024),
            size_property(320, 240),
        ];
        let properties = boxed(b"iprp", &boxed(b"ipco", &sizes.concat()));
        let meta = boxed(b"meta", &[&[0; 4], &properties[..]].concat());
        let free = boxed(b"free", &[1; 100]);
        let whole = [&start[..], &free, &meta, &boxed(b"mdat", &[0; 50])].concat();
        assert_eq!(size(&whole), Some((4032, 3024)));
        for end in 0..whole.len() {
            size(&whole[..end]);
        }
        assert_eq!(size(&start), None);
        assert_eq!(size(b"\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0"), None);
        assert_eq!(
            size(&[&start[..], &[0, 0, 0, 1, b'm'], &[255; 30]].concat()),
            None
        );
        assert_eq!(still_size(&folder.path().join("nowhere")), None);
    }

    #[test]
    fn what_ffmpeg_writes_is_read_with_a_limit() {
        let head = |width: u32, depth| {
            format!("P7\nWIDTH {width}\nHEIGHT 2\nDEPTH {depth}\nMAXVAL 255\nTUPLTYPE X\nENDHDR\n")
        };
        let picture = [head(3, 4).as_bytes(), &[7; 24]].concat();
        let read = |bytes: &[u8]| read_pam(&mut &bytes[..], 100);
        let found = read(&picture).unwrap().unwrap();
        assert_eq!(
            (found.width, found.height, found.pixels),
            (3, 2, vec![7; 24])
        );
        let cut = read(&picture[..picture.len() - 1]).unwrap_err();
        assert_eq!(cut.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(read(b"").unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        let large = read(head(4_000_000_000, 4).as_bytes()).unwrap();
        assert!(matches!(large, Err(StillError::TooLarge { height: 2, .. })));
        assert!(read(head(3, 3).as_bytes()).is_err());
        assert!(read(&[b'x'; 5000]).is_err());
    }

    /// The test needs what makes such files. Where that is missing it says so.
    fn make(program: &str, args: &[&str], to: &Path) -> bool {
        let made = Command::new(program).args(args).arg(to).output();
        let is_there = made.is_ok_and(|made| made.status.success());
        if !is_there {
            eprintln!("not tested, as {program} is missing: {}", to.display());
        }
        is_there
    }

    #[test]
    #[ignore = "needs ffmpeg, and heif-enc, avifenc and cjxl; private: only files it makes itself"]
    fn photos_are_whole_and_upright() {
        let ffmpeg = Ffmpeg::locate(None).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        // Wider than high, red with a green corner at the upper left, and a note that it is to be turned to the right.
        let corner = image::RgbImage::from_fn(1200, 800, |x, y| match x < 200 && y < 200 {
            true => image::Rgb([0, 255, 0]),
            false => image::Rgb([255, 0, 0]),
        });
        let mut plain = io::Cursor::new(Vec::new());
        corner
            .write_to(&mut plain, image::ImageFormat::Jpeg)
            .unwrap();
        let plain = plain.into_inner();
        let exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let length = (exif.len() as u16 + 2).to_be_bytes();
        let photo = [&plain[..2], &[0xff, 0xe1], &length, exif, &plain[2..]].concat();
        std::fs::write(path("photo.jpg"), photo).unwrap();
        let photo = path("photo.jpg");
        let photo = photo.to_str().unwrap();
        let mut made = 0;
        for (name, program, args) in [
            ("a.heic", "heif-enc", &[photo, "-o"][..]),
            (
                "tiles.heic",
                "heif-enc",
                &["--cut-tiles", "512", photo, "-o"],
            ),
            ("a.avif", "avifenc", &["-q", "60", photo]),
            ("a%03d.jxl", "cjxl", &["--lossless_jpeg=0", photo]),
            ("whole.jxl", "cjxl", &["--lossless_jpeg=1", photo]),
        ] {
            let file = path(name);
            if !make(program, args, &file) {
                continue;
            }
            made += 1;
            if name.contains('%') {
                // What ffmpeg would find by that name.
                std::fs::copy(path("photo.jpg"), path("a001.jxl")).unwrap();
            }
            let picture = still(&ffmpeg, &file, 100 << 20, &Halt::default()).unwrap();
            assert_eq!((picture.width, picture.height), (800, 1200), "{name}");
            let at = |x: usize, y: usize| &picture.pixels[4 * (y * 800 + x)..][..4];
            let is = |pixel: &[u8], channel: usize| {
                pixel[channel] > 200 && pixel[1 - channel] < 60 && pixel[3] == 255
            };
            assert!(is(at(700, 100), 1), "{name}: {:?}", at(700, 100));
            for (x, y) in [(100, 100), (100, 1100), (700, 1100)] {
                assert!(is(at(x, y), 0), "{name} at {x}, {y}: {:?}", at(x, y));
            }
            if !name.ends_with("jxl") {
                assert_eq!(still_size(&file), Some((1200, 800)), "{name}");
            }
            let large = still(&ffmpeg, &file, 1000, &Halt::default());
            assert!(matches!(
                large,
                Err(StillError::TooLarge { width: 800, .. })
            ));
            let halt = Halt::default();
            halt.set();
            let ended = still(&ffmpeg, &file, 100 << 20, &halt);
            assert!(matches!(
                ended,
                Err(StillError::Recorder(RecorderError::Closed))
            ));
        }
        assert!(made > 0, "nothing was tested");
        std::fs::write(path("broken.heic"), b"\0\0\0\x18ftypheic\0\0\0\0mif1heic").unwrap();
        let broken = still(&ffmpeg, &path("broken.heic"), 1000, &Halt::default());
        assert!(matches!(
            broken,
            Err(StillError::Recorder(RecorderError::Ffmpeg { .. }))
        ));
    }
}
