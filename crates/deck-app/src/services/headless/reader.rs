//! A reader of texts that says what a test gives it.

use crate::services::state::lock;
use deck_vision::language::Tag;
use deck_vision::ocr::{
    Engine, EngineStatus, LanguageState, Languages, Line, OcrError, TextReader, TextResult, Word,
    advice,
};
use deck_vision::picture::Picture;
use deck_vision::{Area, Cancel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Reads the same text in every picture. At first it is not installed. Clones share everything.
#[derive(Clone, Default)]
pub struct FakeReader(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    /// `None` while the program is not installed.
    ready: Option<Vec<Tag>>,
    lines: Vec<Line>,
    error: Option<OcrError>,
    is_held: bool,
    /// The size of each picture that was read, and the languages.
    read: Vec<((u32, u32), Vec<Tag>)>,
}

impl FakeReader {
    /// Installs the program with the data for these languages, in place of what there was.
    pub fn install(&self, languages: &[&str]) {
        lock(&self.0).ready = Some(languages.iter().map(|tag| Tag::new(tag)).collect());
    }

    /// Removes the program with everything.
    pub fn uninstall(&self) {
        lock(&self.0).ready = None;
    }

    /// Lets every picture have this text. An empty line begins a paragraph, and the engine doubts a word
    /// with a "?" at its end, which is not in the text.
    pub fn put_text(&self, text: &str) {
        let mut starts_paragraph = true;
        let mut lines = Vec::new();
        for (row, line) in text.lines().enumerate() {
            if line.is_empty() {
                starts_paragraph = true;
                continue;
            }
            let words = line.split(' ').enumerate().map(|(column, word)| Word {
                text: word.trim_end_matches('?').to_owned(),
                area: Area {
                    x: column as u32 * 40,
                    y: row as u32 * 20,
                    width: 36,
                    height: 16,
                },
                confidence: Some(if word.ends_with('?') { 30.0 } else { 95.0 }),
            });
            lines.push(Line {
                words: words.collect(),
                starts_paragraph: std::mem::take(&mut starts_paragraph),
            });
        }
        lock(&self.0).lines = lines;
    }

    /// Lets every reading fail with this, or work again.
    pub fn fail(&self, error: Option<OcrError>) {
        lock(&self.0).error = error;
    }

    /// Lets every reading take until it is let go of, or given up.
    pub fn hold(&self, is_held: bool) {
        lock(&self.0).is_held = is_held;
    }

    /// The size of each picture that was read so far, and the languages that were asked for.
    pub fn read(&self) -> Vec<((u32, u32), Vec<Tag>)> {
        lock(&self.0).read.clone()
    }
}

fn missing(languages: &[Tag]) -> OcrError {
    OcrError::EngineMissing {
        program: "Tesseract".into(),
        how_to_get: advice(languages, false),
    }
}

impl TextReader for FakeReader {
    fn engine(&self) -> Engine {
        Engine::Tesseract
    }

    fn status(&self) -> Result<EngineStatus, OcrError> {
        let ready = lock(&self.0).ready.clone();
        Ok(EngineStatus {
            engine: Engine::Tesseract,
            version: Some("5.5".into()),
            ready: ready.ok_or_else(|| missing(&[]))?,
        })
    }

    fn read(
        &self,
        picture: &Picture,
        languages: &Languages,
        cancel: &Cancel,
    ) -> Result<TextResult, OcrError> {
        let Languages::Chosen(wanted) = languages else {
            return Err(OcrError::NoLanguageChosen);
        };
        let size = (picture.width(), picture.height());
        lock(&self.0).read.push((size, wanted.clone()));
        while lock(&self.0).is_held && !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(2));
        }
        if cancel.is_cancelled() {
            return Err(OcrError::Cancelled);
        }
        let status = self.status()?;
        let state = lock(&self.0);
        if let Some(error) = &state.error {
            return Err(error.clone());
        }
        let (used, left_out): (Vec<Tag>, Vec<Tag>) =
            (wanted.iter().cloned()).partition(|tag| status.state(tag) == LanguageState::Ready);
        if used.is_empty() {
            return Err(OcrError::LanguageMissing {
                how_to_get: advice(&left_out, true),
                languages: left_out,
            });
        }
        let left_out = left_out.into_iter().map(|tag| {
            let state = status.state(&tag);
            (tag, state)
        });
        Ok(TextResult {
            engine: Engine::Tesseract,
            lines: state.lines.clone(),
            used,
            left_out: left_out.collect(),
        })
    }
}
