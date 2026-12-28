//! The text recognition of macOS (`VNRecognizeTextRequest` of the Vision framework). It has all of its
//! languages from the start, and can find out by itself which one a text is in. Not run on this OS yet: only
//! its types were checked.

#![expect(unsafe_code, reason = "Vision is an Objective-C framework")]

use super::layout::{Line, Word};
use super::merge::find_paragraphs;
use super::prepare::{Fitted, encode, fit};
use super::tesseract::sort_out;
use super::{Engine, EngineStatus, Languages, OcrError, READ_LIMIT, TextReader, TextResult};
use crate::language::Tag;
use crate::picture::Picture;
use crate::{Area, Cancel};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{AnyThread as _, msg_send};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSRange, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRecognizeTextRequestRevision3,
    VNRecognizedText, VNRectangleObservation, VNRequest, VNRequestTextRecognitionLevel,
};
use std::time::{Duration, Instant};

/// How often is looked whether a reading was cancelled.
const TICK: Duration = Duration::from_millis(15);
/// The longest side of a picture for it. It has no limit that is known; this is about its memory.
const LONGEST: u32 = 8192;

/// Reads text with what macOS has.
#[derive(Debug, Clone, Copy, Default)]
pub struct Vision;

fn failed(error: Retained<NSError>) -> OcrError {
    OcrError::Failed {
        detail: error.localizedDescription().to_string(),
    }
}

fn request() -> Retained<VNRecognizeTextRequest> {
    let request = VNRecognizeTextRequest::new();
    // SAFETY: macOS has had this revision since version 13, and this application needs a later one.
    unsafe { request.setRevision(VNRecognizeTextRequestRevision3) };
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    request.setUsesLanguageCorrection(true);
    request
}

/// The languages that it knows, with its own names for them: "pt-BR" is `pt` here.
fn supported(request: &VNRecognizeTextRequest) -> Result<Vec<(Tag, Retained<NSString>)>, OcrError> {
    // SAFETY: a plain question to an object that is in use nowhere else.
    let names = unsafe { request.supportedRecognitionLanguagesAndReturnError() };
    let names = names.map_err(failed)?.into_iter();
    Ok(names
        .map(|name| (Tag::new(&name.to_string()), name))
        .collect())
}

/// Something to end a request with that goes on in another thread.
struct Ending<'a>(&'a VNRecognizeTextRequest);

// SAFETY: the other thread only calls `cancel`, which is there to be called while the request is performed
// somewhere else, and is done before the request goes.
unsafe impl Send for Ending<'_> {}

impl Ending<'_> {
    fn end(&self) {
        // SAFETY: as above.
        unsafe { self.0.cancel() };
    }
}

/// Reads the picture, and stops when it is told to or takes too long.
fn perform(request: &VNRecognizeTextRequest, png: &[u8], cancel: &Cancel) -> Result<(), OcrError> {
    let deadline = Instant::now() + READ_LIMIT;
    let handler = VNImageRequestHandler::initWithData_options(
        VNImageRequestHandler::alloc(),
        &NSData::with_bytes(png),
        &NSDictionary::new(),
    );
    let base: &VNRequest = request;
    let requests = NSArray::from_slice(&[base]);
    let is_over = || cancel.is_cancelled() || Instant::now() >= deadline;
    let done = std::thread::scope(|scope| {
        let (_done, is_done) = flume::bounded::<()>(0);
        let ending = Ending(request);
        let watch = move || {
            while is_done.recv_timeout(TICK) == Err(flume::RecvTimeoutError::Timeout) {
                if is_over() {
                    // Again and again, as it may not have begun yet.
                    ending.end();
                }
            }
        };
        let thread = std::thread::Builder::new().name("text reader watch".into());
        (thread.spawn_scoped(scope, watch)).map_err(|error| OcrError::Failed {
            detail: error.to_string(),
        })?;
        // `_done` goes at the end of this, and with it the other thread.
        handler.performRequests_error(&requests).map_err(failed)
    });
    match done {
        _ if cancel.is_cancelled() => Err(OcrError::Cancelled),
        Err(_) if Instant::now() >= deadline => Err(OcrError::TimedOut),
        done => done,
    }
}

/// From a part of the picture, with its origin at the bottom, to pixels of the original.
fn place(area: CGRect, fitted: &Fitted) -> Area {
    let (width, height) = fitted.grey.dimensions();
    let (width, height) = (f64::from(width), f64::from(height));
    fitted.original(
        area.origin.x * width,
        (1.0 - area.origin.y - area.size.height) * height,
        area.size.width * width,
        area.size.height * height,
    )
}

/// Where a part of a line is. It is in UTF-16 units, as everywhere in Objective-C.
fn place_of(text: &VNRecognizedText, range: NSRange) -> Option<CGRect> {
    // SAFETY: the types are those of `-boundingBoxForRange:error:`, for which there is no binding, and the
    // range is within the text.
    let found: Result<Retained<VNRectangleObservation>, Retained<NSError>> =
        unsafe { msg_send![text, boundingBoxForRange: range, error: _] };
    // SAFETY: a plain property.
    found.ok().map(|found| unsafe { found.boundingBox() })
}

fn lines(request: &VNRecognizeTextRequest, fitted: &Fitted) -> Vec<Line> {
    let mut lines = Vec::new();
    for observation in request.results().into_iter().flatten() {
        let Some(best) = observation.topCandidates(1).firstObject() else {
            continue;
        };
        // SAFETY: a plain property.
        let whole = unsafe { observation.boundingBox() };
        let confidence = best.confidence() * 100.0;
        let text = best.string().to_string();
        let words = super::layout::words_in(&text).map(|(start, word)| {
            let range = NSRange::new(start, word.encode_utf16().count());
            Word {
                text: word.to_owned(),
                area: place(place_of(&best, range).unwrap_or(whole), fitted),
                confidence: Some(confidence),
            }
        });
        let words: Vec<Word> = words.collect();
        if !words.is_empty() {
            lines.push(Line {
                words,
                starts_paragraph: false,
            });
        }
    }
    find_paragraphs(&mut lines);
    lines
}

impl TextReader for Vision {
    fn status(&self) -> Result<EngineStatus, OcrError> {
        autoreleasepool(|_| {
            Ok(EngineStatus {
                engines: vec![(Engine::Vision, None)],
                ready: (supported(&request())?.into_iter())
                    .map(|(tag, _)| tag)
                    .collect(),
                finds_languages: true,
            })
        })
    }

    fn read(
        &self,
        picture: &Picture,
        languages: &Languages,
        cancel: &Cancel,
    ) -> Result<TextResult, OcrError> {
        autoreleasepool(|_| {
            let request = request();
            let (used, left_out) = match languages {
                Languages::Chosen(wanted) if !wanted.is_empty() => {
                    let supported = supported(&request)?;
                    let ready: Vec<Tag> = supported.iter().map(|(tag, _)| tag.clone()).collect();
                    let (used, left_out) = sort_out(wanted, &ready, false)?;
                    let of = |tag: &Tag| supported.iter().find(|(other, _)| other == tag);
                    let names: Vec<_> = (used.iter().filter_map(of))
                        .map(|(_, name)| name.clone())
                        .collect();
                    request.setRecognitionLanguages(&NSArray::from_retained_slice(&names));
                    (used, left_out)
                }
                _ => {
                    request.setAutomaticallyDetectsLanguage(true);
                    (Vec::new(), Vec::new())
                }
            };
            let fitted = fit(picture.grey(), LONGEST);
            perform(&request, &encode(&fitted.grey)?, cancel)?;
            Ok(TextResult {
                engines: vec![Engine::Vision],
                lines: lines(&request, &fitted),
                used,
                left_out,
            })
        })
    }
}
