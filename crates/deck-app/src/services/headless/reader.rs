//! A reader of texts that says what a test gives it.

use crate::services::state::lock;
use deck_vision::language::Tag;
use deck_vision::ocr::{
    DownloadError, Engine, EngineStatus, LanguageState, Languages, Line, OcrError, TextReader,
    TextResult, Word, advice,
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
    /// The languages that the system can read itself.
    of_system: Vec<Tag>,
    finds_languages: bool,
    lines: Vec<Line>,
    error: Option<OcrError>,
    is_held: bool,
    /// The size of each picture that was read, and the languages.
    read: Vec<((u32, u32), Vec<Tag>)>,
    /// The languages that can be downloaded.
    offered: Vec<Tag>,
    download_error: Option<DownloadError>,
    holds_downloads: bool,
}

/// How large the data of every language is.
const SIZE: u64 = 3_800_000;

impl FakeReader {
    /// Installs the program with the data for these languages, in place of what there was.
    pub fn install(&self, languages: &[&str]) {
        lock(&self.0).ready = Some(languages.iter().map(|tag| Tag::new(tag)).collect());
    }

    /// Makes it a system that reads these languages itself, as Windows does, whether or not the program is
    /// installed. With `finds_languages` nobody has to say which one a text is in.
    pub fn add_system(&self, languages: &[&str], finds_languages: bool) {
        let mut state = lock(&self.0);
        state.of_system = languages.iter().map(|tag| Tag::new(tag)).collect();
        state.finds_languages = finds_languages;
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

    /// Lets the data for these languages be downloaded, from nowhere.
    pub fn offer(&self, languages: &[&str]) {
        lock(&self.0).offered = languages.iter().map(|tag| Tag::new(tag)).collect();
    }

    /// Lets every download fail with this, or work again.
    pub fn fail_downloads(&self, error: Option<DownloadError>) {
        lock(&self.0).download_error = error;
    }

    /// Lets every download stop in its middle until it is let go of, or cancelled.
    pub fn hold_downloads(&self, holds: bool) {
        lock(&self.0).holds_downloads = holds;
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
    fn status(&self) -> Result<EngineStatus, OcrError> {
        let state = lock(&self.0);
        let mut engines = Vec::new();
        if !state.of_system.is_empty() {
            engines.push((Engine::Windows, None));
        }
        if state.ready.is_some() {
            engines.push((Engine::Tesseract, Some("5.5".into())));
        }
        if engines.is_empty() {
            return Err(missing(&[]));
        }
        let mut ready = state.of_system.clone();
        ready.extend(state.ready.iter().flatten().cloned());
        Ok(EngineStatus {
            engines,
            ready,
            finds_languages: state.finds_languages,
        })
    }

    fn read(
        &self,
        picture: &Picture,
        languages: &Languages,
        cancel: &Cancel,
    ) -> Result<TextResult, OcrError> {
        let wanted = match languages {
            Languages::Chosen(wanted) => wanted.clone(),
            Languages::Automatic => Vec::new(),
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
        if wanted.is_empty() && !status.finds_languages {
            return Err(OcrError::NoLanguageChosen);
        }
        if used.is_empty() && !wanted.is_empty() {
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
            engines: status.engines.iter().map(|(engine, _)| *engine).collect(),
            lines: state.lines.clone(),
            used,
            left_out: left_out.collect(),
        })
    }

    fn download_size(&self, language: &Tag) -> Option<u64> {
        lock(&self.0).offered.contains(language).then_some(SIZE)
    }

    fn download(
        &self,
        language: &Tag,
        progress: &mut dyn FnMut(u64),
        cancel: &Cancel,
    ) -> Result<(), DownloadError> {
        self.download_size(language)
            .ok_or(DownloadError::NotOffered)?;
        progress(SIZE / 2);
        while lock(&self.0).holds_downloads && !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(2));
        }
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let mut state = lock(&self.0);
        if let Some(error) = &state.download_error {
            return Err(error.clone());
        }
        state.ready.get_or_insert_default().push(language.clone());
        Ok(())
    }
}
