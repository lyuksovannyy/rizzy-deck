//! The text recognition of Windows (`Windows.Media.Ocr`), which has a language if its language pack with
//! "Optical character recognition" is installed. Not run on this OS yet: only its types were checked.
//!
//! An engine knows one language, and with it Latin letters without marks. So there is one for each language,
//! and [the best of what they read](super::merge) counts. It does not say how sure it is of a word.

use super::layout::{Line, Word};
use super::merge::{find_paragraphs, merge};
use super::prepare::{Fitted, fit};
use super::tesseract::sort_out;
use super::{Engine, EngineStatus, Languages, OcrError, READ_LIMIT, TextReader, TextResult};
use crate::Cancel;
use crate::language::Tag;
use crate::picture::Picture;
use std::time::{Duration, Instant};
use windows::Globalization::Language as SystemLanguage;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::{OcrEngine, OcrResult};
use windows::Security::Cryptography::CryptographicBuffer;
use windows::core::Error;
use windows_future::AsyncStatus;

/// How often is looked whether it is done, or was cancelled.
const TICK: Duration = Duration::from_millis(10);

/// Reads text with what Windows has. The runtime starts by itself on a thread that did not use it before.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsOcr;

fn failed(error: Error) -> OcrError {
    OcrError::Failed {
        detail: error.to_string(),
    }
}

/// The languages that are installed. Of several of one language, such as those of two countries, the first.
fn installed() -> Result<Vec<(Tag, SystemLanguage)>, Error> {
    let mut found: Vec<(Tag, SystemLanguage)> = Vec::new();
    for language in OcrEngine::AvailableRecognizerLanguages()? {
        let tag = Tag::new(&language.LanguageTag()?.to_string());
        if !found.iter().any(|(other, _)| *other == tag) {
            found.push((tag, language));
        }
    }
    Ok(found)
}

fn bitmap(fitted: &Fitted) -> Result<SoftwareBitmap, Error> {
    let grey = &fitted.grey;
    let pixels: Vec<u8> = grey.as_raw().iter().flat_map(|&v| [v, v, v, 255]).collect();
    let buffer = CryptographicBuffer::CreateFromByteArray(&pixels)?;
    // Both are at most `MaxImageDimension`.
    let (width, height) = (grey.width() as i32, grey.height() as i32);
    SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, width, height)
}

fn recognize(
    engine: &OcrEngine,
    bitmap: &SoftwareBitmap,
    fitted: &Fitted,
    deadline: Instant,
    cancel: &Cancel,
) -> Result<Vec<Line>, OcrError> {
    let reading = engine.RecognizeAsync(bitmap).map_err(failed)?;
    while reading.Status().map_err(failed)? == AsyncStatus::Started {
        let is_late = Instant::now() >= deadline;
        if is_late || cancel.is_cancelled() {
            // If it does not listen, nobody waits for it anyway.
            let _ = reading.Cancel();
            return Err(match is_late {
                true => OcrError::TimedOut,
                false => OcrError::Cancelled,
            });
        }
        std::thread::sleep(TICK);
    }
    // Fails with the reason if it did.
    let result = reading.GetResults().map_err(failed)?;
    lines(&result, fitted).map_err(failed)
}

fn lines(result: &OcrResult, fitted: &Fitted) -> Result<Vec<Line>, Error> {
    let mut lines = Vec::new();
    for line in result.Lines()? {
        let mut words = Vec::new();
        for word in line.Words()? {
            let text = word.Text()?.to_string();
            if text.trim().is_empty() {
                continue;
            }
            let place = word.BoundingRect()?;
            let [x, y, width, height] =
                [place.X, place.Y, place.Width, place.Height].map(f64::from);
            words.push(Word {
                text,
                area: fitted.original(x, y, width, height),
                confidence: None,
            });
        }
        if !words.is_empty() {
            lines.push(Line {
                words,
                starts_paragraph: false,
            });
        }
    }
    find_paragraphs(&mut lines);
    Ok(lines)
}

impl TextReader for WindowsOcr {
    fn status(&self) -> Result<EngineStatus, OcrError> {
        let installed = installed().map_err(failed)?;
        Ok(EngineStatus {
            engines: vec![(Engine::Windows, None)],
            ready: installed.into_iter().map(|(tag, _)| tag).collect(),
            // Fails if there is a pack for none of the languages of the user.
            finds_languages: OcrEngine::TryCreateFromUserProfileLanguages().is_ok(),
        })
    }

    fn read(
        &self,
        picture: &Picture,
        languages: &Languages,
        cancel: &Cancel,
    ) -> Result<TextResult, OcrError> {
        let deadline = Instant::now() + READ_LIMIT;
        let (engines, used, left_out) = match languages {
            Languages::Chosen(wanted) if !wanted.is_empty() => {
                let installed = installed().map_err(failed)?;
                let ready: Vec<Tag> = installed.iter().map(|(tag, _)| tag.clone()).collect();
                let (used, left_out) = sort_out(wanted, &ready, false)?;
                let of = |tag: &Tag| installed.iter().find(|(other, _)| other == tag);
                let engines: Result<Vec<_>, _> = (used.iter().filter_map(of))
                    .map(|(_, language)| OcrEngine::TryCreateFromLanguage(language))
                    .collect();
                (engines.map_err(failed)?, used, left_out)
            }
            _ => {
                let engine = OcrEngine::TryCreateFromUserProfileLanguages();
                let engine = engine.map_err(|_| OcrError::NoLanguageChosen)?;
                let language = engine.RecognizerLanguage().and_then(|it| it.LanguageTag());
                let tag = Tag::new(&language.map_err(failed)?.to_string());
                (vec![engine], vec![tag], Vec::new())
            }
        };
        let fitted = fit(
            picture.grey(),
            OcrEngine::MaxImageDimension().map_err(failed)?,
        );
        let bitmap = bitmap(&fitted).map_err(failed)?;
        let readings: Result<Vec<_>, _> = (engines.iter())
            .map(|engine| recognize(engine, &bitmap, &fitted, deadline, cancel))
            .collect();
        Ok(TextResult {
            engines: vec![Engine::Windows],
            lines: merge(readings?),
            used,
            left_out,
        })
    }
}
