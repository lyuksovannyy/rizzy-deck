//! QR codes and barcodes in a picture.
//!
//! The picture is read several times until something is found: made smaller, as it is and made
//! larger, each also with black and white swapped. In every pass the reader (rxing) looks for all
//! kinds of codes.
//!
//! The reader cannot be interrupted, and pictures exist that keep it busy for very long. So it runs
//! on a thread of its own that is left behind when the time is up or the call is cancelled. It ends
//! after the step it is in, and no more than two such threads exist.
//!
//! Barcodes have weak checksums or none, and stripes or text can look like one. One is only believed
//! if the lines of pixels a little above or below it say the same.

use crate::Cancel;
use crate::payload::Payload;
use crate::picture::Picture;
use image::imageops::{self, FilterType};
use image::{GrayImage, Luma};
use rxing::aztec::AztecReader;
use rxing::common::HybridBinarizer;
use rxing::datamatrix::DataMatrixReader;
use rxing::multi::{GenericMultipleBarcodeReader, MultipleBarcodeReader};
use rxing::oned::MultiFormatOneDReader;
use rxing::pdf417::PDF417Reader;
use rxing::qrcode::cpp_port::QrReader;
use rxing::{
    BarcodeFormat, BinaryBitmap, DecodeHints, Luma8Source, Point, RXingResult, Reader as _,
};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The name of the threads that read codes. The reader may panic on a strange picture, which is
/// caught, but the message can quote what it read. A panic hook that writes a log has to leave out
/// the message of a thread with this name.
pub const THREAD: &str = "code reader";

/// How long a picture may take.
const BUDGET: Duration = Duration::from_secs(5);
/// How long one of a camera may take: the next one is there already.
const GLANCE: Duration = Duration::from_secs(2);
/// The longest side of the picture of a camera that is looked at. Whoever holds a code in front of it makes
/// it large.
const GLANCE_SIDE: u32 = 1280;
/// How many pictures are read at a time, with those that were given up.
const MOST_THREADS: usize = 2;
/// How often a cancellation is looked for.
const TICK: Duration = Duration::from_millis(15);
/// The longest side of the picture that is tried first.
const FIRST_SIDE: u32 = 2000;
/// Up to this longest side, a picture is also tried at twice its size.
const SMALL_SIDE: u32 = 1000;
/// The light border around every picture: codes need one, and people cut it off.
const BORDER: u32 = 24;
/// How far from a barcode the lines are that have to agree, in pixels of the picture, and how many
/// there are.
const NEARBY: (u32, u32) = (6, 8);

/// Why a picture could not be read. That there is no code in it is not an error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodeError {
    /// Earlier pictures still keep the reader busy.
    #[error("the last picture is still being read")]
    Busy,
    /// Nothing was found in the time that a picture may take.
    #[error("the picture took too long to read: select a smaller part of it")]
    TimedOut,
    /// [`Cancel::cancel`] was called.
    #[error("the scan was cancelled")]
    Cancelled,
    /// The reader could not be started.
    #[error("the code reader failed: {0}")]
    Failed(String),
}

/// The kinds of codes that are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(missing_docs, reason = "these are the names of the kinds")]
pub enum Format {
    QrCode,
    MicroQrCode,
    RectangularMicroQrCode,
    DataMatrix,
    Aztec,
    Pdf417,
    Ean8,
    Ean13,
    UpcA,
    UpcE,
    Code39,
    Code93,
    Code128,
}

impl Format {
    const TWO_DIMENSIONAL: [(BarcodeFormat, Self); 6] = [
        (BarcodeFormat::QR_CODE, Self::QrCode),
        (BarcodeFormat::MICRO_QR_CODE, Self::MicroQrCode),
        (
            BarcodeFormat::RECTANGULAR_MICRO_QR_CODE,
            Self::RectangularMicroQrCode,
        ),
        (BarcodeFormat::DATA_MATRIX, Self::DataMatrix),
        (BarcodeFormat::AZTEC, Self::Aztec),
        (BarcodeFormat::PDF_417, Self::Pdf417),
    ];
    const BARCODES: [(BarcodeFormat, Self); 7] = [
        (BarcodeFormat::EAN_8, Self::Ean8),
        (BarcodeFormat::EAN_13, Self::Ean13),
        (BarcodeFormat::UPC_A, Self::UpcA),
        (BarcodeFormat::UPC_E, Self::UpcE),
        (BarcodeFormat::CODE_39, Self::Code39),
        (BarcodeFormat::CODE_93, Self::Code93),
        (BarcodeFormat::CODE_128, Self::Code128),
    ];

    /// The name shown to people.
    pub const fn name(self) -> &'static str {
        match self {
            Self::QrCode => "QR code",
            Self::MicroQrCode => "Micro QR code",
            Self::RectangularMicroQrCode => "rMQR code",
            Self::DataMatrix => "Data Matrix",
            Self::Aztec => "Aztec",
            Self::Pdf417 => "PDF417",
            Self::Ean8 => "EAN-8",
            Self::Ean13 => "EAN-13",
            Self::UpcA => "UPC-A",
            Self::UpcE => "UPC-E",
            Self::Code39 => "Code 39",
            Self::Code93 => "Code 93",
            Self::Code128 => "Code 128",
        }
    }

    /// Whether it consists of lines, and its [`Code::corners`] are only two points.
    pub fn is_barcode(self) -> bool {
        Self::BARCODES.iter().any(|&(_, own)| own == self)
    }

    /// Whether it is on products, and holds the number of one.
    pub const fn is_product(self) -> bool {
        matches!(self, Self::Ean8 | Self::Ean13 | Self::UpcA | Self::UpcE)
    }

    fn of(format: BarcodeFormat) -> Option<Self> {
        let mut all = Self::TWO_DIMENSIONAL.iter().chain(&Self::BARCODES);
        all.find(|(theirs, _)| *theirs == format)
            .map(|&(_, own)| own)
    }
}

/// A code that was found.
#[derive(Clone, PartialEq)]
pub struct Code {
    /// Its kind.
    pub format: Format,
    /// What it says, as text. See [`Payload::is_secret`] before showing it, and
    /// [`visible`](crate::payload::visible) for how.
    pub text: String,
    /// What it holds, byte for byte. Known only for the QR family; for the others the bytes of
    /// [`Self::text`].
    pub bytes: Vec<u8>,
    /// Where it is, in pixels of the picture: its corners, or for a barcode a point at each end.
    pub corners: Vec<(f32, f32)>,
    /// What it is about.
    pub payload: Payload,
}

// The contents stay out of logs.
impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Code({}, {:?})", self.format.name(), self.payload)
    }
}

/// Finds every code in a picture, from top to bottom. Empty if there is none.
///
/// Takes milliseconds for a small picture with a code, and up to five seconds without one.
pub fn decode(picture: &Picture, cancel: &Cancel) -> Result<Vec<Code>, CodeError> {
    decode_within(picture, cancel, BUDGET, Effort::Whole)
}

/// The same for one of many pictures that a camera takes: a short look at one size that ends with the first
/// kind of code that is found.
pub fn glance(picture: &Picture, cancel: &Cancel) -> Result<Vec<Code>, CodeError> {
    decode_within(picture, cancel, GLANCE, Effort::Glance)
}

/// How much is done to find a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effort {
    /// Every size, and all kinds of codes.
    Whole,
    /// One size, until something is found.
    Glance,
}

fn decode_within(
    picture: &Picture,
    cancel: &Cancel,
    budget: Duration,
    effort: Effort,
) -> Result<Vec<Code>, CodeError> {
    static THREADS: AtomicUsize = AtomicUsize::new(0);
    if cancel.is_cancelled() {
        return Err(CodeError::Cancelled);
    }
    let permit = Permit::take(&THREADS, MOST_THREADS).ok_or(CodeError::Busy)?;
    let (found, steps) = flume::unbounded();
    let (picture, stop) = (picture.clone(), Cancel::new());
    let is_over = stop.clone();
    std::thread::Builder::new()
        .name(THREAD.into())
        .spawn(move || {
            let _permit = permit;
            read(&picture.grey(), effort, &is_over, |codes| {
                let _ = found.send(codes);
            });
        })
        .map_err(|error| CodeError::Failed(error.to_string()))?;
    let result = collect(&steps, cancel, Instant::now() + budget);
    stop.cancel();
    result
}

/// Puts together what the steps find, until the thread is through or the time is up.
fn collect(
    steps: &flume::Receiver<Vec<Code>>,
    cancel: &Cancel,
    deadline: Instant,
) -> Result<Vec<Code>, CodeError> {
    let mut codes: Vec<Code> = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(CodeError::Cancelled);
        }
        match steps.recv_timeout(TICK) {
            Ok(found) => codes.extend(found),
            Err(flume::RecvTimeoutError::Disconnected) => return Ok(tidy(codes)),
            Err(flume::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Err(flume::RecvTimeoutError::Timeout) if codes.is_empty() => {
                return Err(CodeError::TimedOut);
            }
            Err(flume::RecvTimeoutError::Timeout) => return Ok(tidy(codes)),
        }
    }
}

/// One of the few threads that may exist at a time.
struct Permit(&'static AtomicUsize);

impl Permit {
    fn take(count: &'static AtomicUsize, most: usize) -> Option<Self> {
        let next = |count| (count < most).then_some(count + 1);
        let taken = count.try_update(Ordering::AcqRel, Ordering::Acquire, next);
        taken.is_ok().then_some(Self(count))
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Every code once, from top to bottom, without barcodes that were seen in the pattern of a real code.
fn tidy(codes: Vec<Code>) -> Vec<Code> {
    let areas: Vec<_> = (codes.iter().filter(|code| !code.format.is_barcode()))
        .filter_map(|code| bounds(&code.corners))
        .collect();
    let mut kept: Vec<Code> = Vec::new();
    for code in codes {
        let is_inside = code.format.is_barcode()
            && areas.iter().any(|&((left, top), (right, bottom))| {
                let mut points = code.corners.iter();
                points.any(|&(x, y)| x >= left && x <= right && y >= top && y <= bottom)
            });
        let is_known =
            (kept.iter()).any(|other| other.format == code.format && other.text == code.text);
        if !is_inside && !is_known {
            kept.push(code);
        }
    }
    let top_left = |code: &Code| bounds(&code.corners).map_or((0.0, 0.0), |(min, _)| min);
    kept.sort_by(|a, b| {
        let (a, b) = (top_left(a), top_left(b));
        a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0))
    });
    kept
}

type Corner = (f32, f32);

fn bounds(corners: &[Corner]) -> Option<(Corner, Corner)> {
    let mut points = corners.iter().copied();
    let first = points.next()?;
    Some(points.fold((first, first), |(min, max), (x, y)| {
        ((min.0.min(x), min.1.min(y)), (max.0.max(x), max.1.max(y)))
    }))
}

/// Reads the picture at several sizes, and gives what each step finds to `found`.
fn read(grey: &GrayImage, effort: Effort, stop: &Cancel, mut found: impl FnMut(Vec<Code>)) {
    let side = grey.width().max(grey.height());
    let scales = match effort {
        Effort::Whole => scales(side),
        Effort::Glance => vec![(f64::from(GLANCE_SIDE) / f64::from(side)).min(1.0)],
    };
    for scale in scales {
        let (width, height) = grey.dimensions();
        let size = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
        let sized = match scale == 1.0 {
            true => grey.clone(),
            false => imageops::resize(grey, size(width), size(height), FilterType::CatmullRom),
        };
        let mut is_found = false;
        for is_inverted in [false, true] {
            let mut sized = sized.clone();
            if is_inverted {
                imageops::invert(&mut sized);
            }
            let sized = with_border(&sized, BORDER, 255);
            for step in STEPS {
                if stop.is_cancelled() {
                    return;
                }
                // Such as an index out of bounds, for a picture nobody has tried.
                let results =
                    catch_unwind(AssertUnwindSafe(|| step(&sized, scale))).unwrap_or_default();
                let codes = results.into_iter().filter_map(|result| {
                    let place = |point: &Point| {
                        let place = |at: f32, side: u32| {
                            let at = f64::from(at - BORDER as f32) / scale;
                            at.clamp(0.0, f64::from(side)) as f32
                        };
                        (place(point.x, width), place(point.y, height))
                    };
                    code(&result, place)
                });
                let codes: Vec<Code> = codes.collect();
                is_found |= !codes.is_empty();
                found(codes);
                if is_found && effort == Effort::Glance {
                    return;
                }
            }
            if is_found {
                return;
            }
        }
    }
}

/// The sizes at which a picture is read, for its longest side.
fn scales(side: u32) -> Vec<f64> {
    if side > FIRST_SIDE {
        vec![f64::from(FIRST_SIDE) / f64::from(side), 1.0]
    } else if side <= SMALL_SIDE {
        vec![1.0, 2.0]
    } else {
        vec![1.0]
    }
}

/// The picture with `border` pixels of this brightness on each side.
pub(crate) fn with_border(image: &GrayImage, border: u32, value: u8) -> GrayImage {
    let (width, height) = (image.width() + 2 * border, image.height() + 2 * border);
    let mut bordered = GrayImage::from_pixel(width, height, Luma([value]));
    imageops::replace(&mut bordered, image, i64::from(border), i64::from(border));
    bordered
}

fn code(result: &RXingResult, place: impl Fn(&Point) -> (f32, f32)) -> Option<Code> {
    let format = Format::of(*result.getBarcodeFormat())?;
    let is_qr = matches!(
        format,
        Format::QrCode | Format::MicroQrCode | Format::RectangularMicroQrCode
    );
    let bytes = match is_qr {
        true => result.getRawBytes(),
        false => result.getText().as_bytes(),
    };
    // Without a note on the encoding, which most codes lack, the reader guesses. Nearly all are UTF-8.
    let text = match std::str::from_utf8(bytes) {
        Ok(text) if is_qr => text,
        _ => result.getText(),
    };
    if text.is_empty() {
        return None;
    }
    Some(Code {
        format,
        text: text.to_owned(),
        bytes: bytes.to_vec(),
        corners: result.getPoints().iter().map(place).collect(),
        payload: Payload::of(format, text, bytes),
    })
}

/// Gets the picture and how much larger than the original it is.
type Step = fn(&GrayImage, f64) -> Vec<RXingResult>;
type Bitmap<'a> = BinaryBitmap<HybridBinarizer<Luma8Source<'a>>>;

/// The surest and most usual kind is first, in case the time runs out.
const STEPS: [Step; 5] = [
    |image, _| all(image, QrReader),
    |image, _| all(image, GenericMultipleBarcodeReader::new(DataMatrixReader)),
    |image, _| all(image, GenericMultipleBarcodeReader::new(AztecReader)),
    |image, _| all(image, PDF417Reader),
    barcodes,
];

/// The picture for the reader. `None` if it has no pixels.
fn bitmap(image: &GrayImage) -> Option<Bitmap<'_>> {
    let source = Luma8Source::new_with_slice(image.as_raw(), image.width(), image.height());
    Some(BinaryBitmap::new(HybridBinarizer::new(source.ok()?)))
}

fn hints(formats: &[(BarcodeFormat, Format)]) -> DecodeHints {
    DecodeHints {
        PossibleFormats: Some(formats.iter().map(|&(format, _)| format).collect()),
        TryHarder: Some(true),
        ..DecodeHints::default()
    }
}

// The reader's errors only say that there is nothing.
fn all(image: &GrayImage, mut reader: impl MultipleBarcodeReader) -> Vec<RXingResult> {
    let results = bitmap(image).and_then(|mut bitmap| {
        let hints = hints(&Format::TWO_DIMENSIONAL);
        reader.decode_multiple_with_hints(&mut bitmap, &hints).ok()
    });
    results.unwrap_or_default()
}

fn barcodes(image: &GrayImage, scale: f64) -> Vec<RXingResult> {
    let hints = hints(&Format::BARCODES);
    let reader = MultiFormatOneDReader::new(&hints);
    let results = bitmap(image).and_then(|mut bitmap| {
        let mut reader = GenericMultipleBarcodeReader::new(reader);
        reader.decode_multiple_with_hints(&mut bitmap, &hints).ok()
    });
    let mut results = results.unwrap_or_default();
    results.retain(|result| is_repeated(image, scale, result, &hints));
    results
}

/// Whether the lines next to a barcode say the same.
fn is_repeated(image: &GrayImage, scale: f64, result: &RXingResult, hints: &DecodeHints) -> bool {
    let [start, .., end] = result.getPoints() else {
        return false;
    };
    let (distance, count) = NEARBY;
    let distance = (f64::from(distance) * scale).ceil() as u32;
    let is_upright = (start.y - end.y).abs() > (start.x - end.x).abs();
    let (at, side) = match is_upright {
        true => ((start.x + end.x) / 2.0, image.width()),
        false => ((start.y + end.y) / 2.0, image.height()),
    };
    let at = at as u32;
    let strips = [at.checked_sub(distance + count), Some(at + distance)];
    strips.into_iter().flatten().any(|from| {
        if from + count > side {
            return false;
        }
        let strip = match is_upright {
            true => imageops::crop_imm(image, from, 0, count, image.height()),
            false => imageops::crop_imm(image, 0, from, image.width(), count),
        };
        let strip = strip.to_image();
        let again = bitmap(&strip).and_then(|mut bitmap| {
            let mut reader = MultiFormatOneDReader::new(hints);
            reader.decode_with_hints(&mut bitmap, hints).ok()
        });
        again.is_some_and(|again| {
            again.getText() == result.getText()
                && again.getBarcodeFormat() == result.getBarcodeFormat()
        })
    })
}

#[cfg(test)]
mod tests;
