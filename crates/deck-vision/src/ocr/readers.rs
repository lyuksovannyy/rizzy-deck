//! All engines of this system as one.
//!
//! The languages that the user has chosen may be spread over them: Windows reads English, and only Tesseract
//! Ukrainian. The one with the most of them reads those, the system's own if there are as many, and another
//! one reads the rest. What they find is [put together](super::merge).

use super::tesseract::sort_out;
use super::{
    DownloadError, Engine, EngineStatus, Languages, OcrError, Tesseract, TextReader, TextResult,
};
use crate::Cancel;
use crate::language::{Language, Tag};
use crate::picture::Picture;
use std::path::Path;

/// Several readers that are used as one.
pub struct Readers(Vec<Box<dyn TextReader>>);

impl Readers {
    /// These. The first is preferred where it makes no difference.
    pub fn new(readers: Vec<Box<dyn TextReader>>) -> Self {
        Self(readers)
    }

    /// What this system has itself, and [Tesseract with these folders](Tesseract::with_folders).
    pub fn of_this_system(data: &Path, cache: &Path) -> Self {
        Self::new(vec![
            #[cfg(windows)]
            Box::new(super::windows::WindowsOcr),
            #[cfg(target_os = "macos")]
            Box::new(super::macos::Vision),
            Box::new(Tesseract::new().with_folders(data, cache)),
        ])
    }

    /// The status of each. An error if none works, which is that of the last: the one that can be installed.
    fn ask(&self) -> Result<Vec<Option<EngineStatus>>, OcrError> {
        let mut last = OcrError::NoLanguageChosen;
        let all: Vec<_> = (self.0.iter())
            .map(|reader| reader.status().map_err(|error| last = error).ok())
            .collect();
        match all.iter().any(Option::is_some) {
            true => Ok(all),
            false => Err(last),
        }
    }
}

/// What all of them can do together.
fn together(all: &[Option<EngineStatus>]) -> EngineStatus {
    let there = || all.iter().flatten();
    let is_ready = |tag: &Tag| there().any(|status| status.ready.contains(tag));
    let languages = Language::all()
        .iter()
        .map(|language| Tag::new(language.tag));
    EngineStatus {
        engines: there().flat_map(|status| status.engines.clone()).collect(),
        ready: languages.filter(is_ready).collect(),
        finds_languages: there().any(|status| status.finds_languages),
    }
}

/// Which engine, by its number, reads which languages. Those that none can read are left out.
fn share_out(wanted: &[Tag], all: &[Option<EngineStatus>]) -> Vec<(usize, Vec<Tag>)> {
    let mut rest = wanted.to_vec();
    let mut shares: Vec<(usize, Vec<Tag>)> = Vec::new();
    loop {
        let mut best: (usize, Vec<Tag>) = (0, Vec::new());
        for (at, status) in all.iter().enumerate() {
            let Some(status) = status else { continue };
            let can = rest.iter().filter(|tag| status.ready.contains(tag));
            let can: Vec<Tag> = can.cloned().collect();
            if can.len() > best.1.len() {
                best = (at, can);
            }
        }
        if best.1.is_empty() {
            return shares;
        }
        rest.retain(|tag| !best.1.contains(tag));
        shares.push(best);
    }
}

impl TextReader for Readers {
    fn status(&self) -> Result<EngineStatus, OcrError> {
        Ok(together(&self.ask()?))
    }

    fn read(
        &self,
        picture: &Picture,
        languages: &Languages,
        cancel: &Cancel,
    ) -> Result<TextResult, OcrError> {
        if let [only] = &self.0[..] {
            return only.read(picture, languages, cancel);
        }
        let all = self.ask()?;
        if cancel.is_cancelled() {
            return Err(OcrError::Cancelled);
        }
        let wanted = match languages {
            Languages::Chosen(wanted) if !wanted.is_empty() => wanted,
            _ => {
                let finds = |status: &Option<EngineStatus>| {
                    status.as_ref().is_some_and(|status| status.finds_languages)
                };
                let reader = (self.0.iter().zip(&all)).find(|(_, status)| finds(status));
                let (reader, _) = reader.ok_or(OcrError::NoLanguageChosen)?;
                return reader.read(picture, &Languages::Automatic, cancel);
            }
        };
        let status = together(&all);
        let has_tesseract = status.has(Engine::Tesseract);
        let (used, left_out) = sort_out(wanted, &status.ready, has_tesseract)?;
        let (mut engines, mut readings) = (Vec::new(), Vec::new());
        for (at, share) in share_out(&used, &all) {
            let read = self.0[at].read(picture, &Languages::Chosen(share), cancel)?;
            engines.extend(read.engines);
            readings.push(read.lines);
        }
        Ok(TextResult {
            engines,
            lines: super::merge::merge(readings),
            used,
            left_out,
        })
    }

    fn download_size(&self, language: &Tag) -> Option<u64> {
        self.0
            .iter()
            .find_map(|reader| reader.download_size(language))
    }

    fn download(
        &self,
        language: &Tag,
        progress: &mut dyn FnMut(u64),
        cancel: &Cancel,
    ) -> Result<(), DownloadError> {
        let mut readers = self.0.iter();
        let reader = readers.find(|reader| reader.download_size(language).is_some());
        let reader = reader.ok_or(DownloadError::NotOffered)?;
        reader.download(language, progress, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Advice, LanguageState, Line, Word};
    use super::*;
    use crate::Area;
    use deck_core::media::{PixelFormat, VideoFrame};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Reads its text in every picture, one line lower for each language.
    struct Fake {
        engine: Engine,
        ready: Option<Vec<Tag>>,
        finds_languages: bool,
        text: &'static str,
        row: u32,
        asked: Arc<Mutex<Vec<(Engine, Languages)>>>,
    }

    impl TextReader for Fake {
        fn status(&self) -> Result<EngineStatus, OcrError> {
            let ready = self.ready.clone().ok_or_else(|| OcrError::EngineMissing {
                program: self.engine.name().into(),
                how_to_get: Advice {
                    command: None,
                    note: "get it".into(),
                },
            })?;
            Ok(EngineStatus {
                engines: vec![(self.engine, None)],
                ready,
                finds_languages: self.finds_languages,
            })
        }

        fn read(
            &self,
            _: &Picture,
            languages: &Languages,
            _: &Cancel,
        ) -> Result<TextResult, OcrError> {
            (self.asked.lock().unwrap()).push((self.engine, languages.clone()));
            let area = Area {
                x: 0,
                y: self.row,
                width: 90,
                height: 20,
            };
            let word = Word {
                text: self.text.into(),
                area,
                confidence: None,
            };
            Ok(TextResult {
                engines: vec![self.engine],
                lines: vec![Line {
                    words: vec![word],
                    starts_paragraph: true,
                }],
                used: Vec::new(),
                left_out: Vec::new(),
            })
        }
    }

    type Asked = Arc<Mutex<Vec<(Engine, Languages)>>>;

    fn tags(tags: &[&str]) -> Vec<Tag> {
        tags.iter().map(|tag| Tag::new(tag)).collect()
    }

    fn readers(windows: &[&str], tesseract: Option<&[&str]>) -> (Readers, Asked) {
        let asked = Asked::default();
        let fake = |engine, ready: Option<&[&str]>, text, row| {
            Box::new(Fake {
                engine,
                ready: ready.map(tags),
                finds_languages: engine == Engine::Windows && !windows.is_empty(),
                text,
                row,
                asked: asked.clone(),
            }) as Box<dyn TextReader>
        };
        let all = vec![
            fake(Engine::Windows, Some(windows), "system", 0),
            fake(Engine::Tesseract, tesseract, "program", 40),
        ];
        (Readers::new(all), asked)
    }

    fn picture() -> Picture {
        let format = PixelFormat::Bgra8;
        let frame = VideoFrame::packed(2, 2, format, vec![0; 16], Duration::ZERO);
        Picture::from_frame(&frame.unwrap()).unwrap()
    }

    fn read(readers: &Readers, wanted: &[&str]) -> Result<TextResult, OcrError> {
        let languages = Languages::Chosen(tags(wanted));
        readers.read(&picture(), &languages, &Cancel::new())
    }

    #[test]
    fn the_engine_with_the_most_languages_reads_and_the_system_on_a_tie() {
        let both = Some(&["en", "uk"][..]);
        for (windows, tesseract, wanted, expected) in [
            (
                &["en", "de"][..],
                both,
                &["en"][..],
                vec![(Engine::Windows, &["en"][..])],
            ),
            (
                &["en"],
                both,
                &["en", "uk"],
                vec![(Engine::Tesseract, &["en", "uk"])],
            ),
            (
                &["en", "de"],
                both,
                &["uk", "de", "en"],
                vec![
                    (Engine::Windows, &["de", "en"]),
                    (Engine::Tesseract, &["uk"]),
                ],
            ),
            (
                &["en"],
                None,
                &["en", "uk"],
                vec![(Engine::Windows, &["en"])],
            ),
        ] {
            let (readers, asked) = readers(windows, tesseract);
            let result = read(&readers, wanted).unwrap();
            let expected: Vec<_> = (expected.into_iter())
                .map(|(engine, share)| (engine, Languages::Chosen(tags(share))))
                .collect();
            assert_eq!(*asked.lock().unwrap(), expected);
            let engines: Vec<Engine> = expected.iter().map(|(engine, _)| *engine).collect();
            assert_eq!(result.engines, engines);
            assert_eq!(result.lines.len(), engines.len());
            let left = tags(wanted)
                .into_iter()
                .filter(|tag| !result.used.contains(tag));
            let left: Vec<_> = left.map(|tag| (tag, LanguageState::Missing)).collect();
            assert_eq!(result.left_out, left);
        }
    }

    #[test]
    fn what_they_can_do_is_told_together() {
        let (all, _) = readers(&["en", "de"], Some(&["uk", "en"]));
        let status = all.status().unwrap();
        assert_eq!(status.ready, tags(&["en", "de", "uk"]));
        assert!(status.has(Engine::Tesseract) && status.has(Engine::Windows));
        assert!(
            status.is_ready_for(&[]),
            "Windows knows what its user speaks"
        );
        assert_eq!(status.state(&Tag::new("fr")), LanguageState::Missing);
        let (one, _) = readers(&["en"], None);
        assert!(!one.status().unwrap().has(Engine::Tesseract));
        let error = read(&one, &["uk"]).unwrap_err();
        assert!(matches!(error, OcrError::LanguageMissing { .. }), "{error}");
        let nothing = Readers::new(vec![Box::new(Tesseract::at("/nowhere/tesseract".into()))]);
        assert!(nothing.status().is_err());
    }

    #[test]
    fn without_a_choice_only_an_engine_that_finds_the_language_reads() {
        let (all, asked) = readers(&["en"], Some(&["en"]));
        assert_eq!(read(&all, &[]).unwrap().engines, [Engine::Windows]);
        assert_eq!(
            *asked.lock().unwrap(),
            [(Engine::Windows, Languages::Automatic)]
        );
        let (none, _) = readers(&[], Some(&["en"]));
        assert_eq!(read(&none, &[]), Err(OcrError::NoLanguageChosen));
        assert!(!none.status().unwrap().is_ready_for(&[]));
    }
}
