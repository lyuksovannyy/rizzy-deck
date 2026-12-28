//! Text in pictures.
//!
//! Windows and macOS can read text themselves, each in some languages. [`Tesseract`] is a program that the
//! user installs, on every system, together with data for each language. [`Readers`] uses what there is.
//!
//! What is missing is an [`OcrError`] that says how to get it: [`advice`] has the command for this
//! system. Ask [`TextReader::status`] before the user selects something, so that they do not learn
//! only then that no language is there.

mod install;
mod layout;
#[cfg(target_os = "macos")]
mod macos;
mod merge;
mod prepare;
mod process;
mod readers;
mod tessdata;
mod tesseract;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(windows)]
mod windows;

pub use install::{Advice, advice};
pub use layout::{Line, Word};
pub use readers::Readers;
pub use tessdata::{DownloadError, SOURCE};
pub use tesseract::Tesseract;

use crate::Cancel;
use crate::language::Tag;
use crate::picture::Picture;
use deck_core::platform::PlatformError;
use std::fmt;
use std::ops::Range;
use std::time::Duration;

/// How long reading may take.
const READ_LIMIT: Duration = Duration::from_secs(30);

/// Something that reads text. Calls block; make them from a worker thread.
pub trait TextReader: Send + Sync {
    /// Whether the engine is there, and which languages. Looks anew each time, because the user may
    /// just have installed something. Takes some 20 ms.
    fn status(&self) -> Result<EngineStatus, OcrError>;

    /// Reads the text in a picture. It needs only one of the languages: [`TextResult::left_out`] has
    /// those that are not there. That there is no text is not an error.
    fn read(
        &self,
        picture: &Picture,
        languages: &Languages,
        cancel: &Cancel,
    ) -> Result<TextResult, OcrError>;

    /// How many bytes [`Self::download`] gets for this language. `None` if it cannot get any.
    fn download_size(&self, _: &Tag) -> Option<u64> {
        None
    }

    /// Gets the data for a language from the internet, checks it, and puts it where the next reading finds
    /// it, which nothing else does. Only for a user who has just asked for it. `progress` hears how many
    /// bytes there are so far. After an error or a cancellation nothing is left of it.
    fn download(
        &self,
        _: &Tag,
        _progress: &mut dyn FnMut(u64),
        _: &Cancel,
    ) -> Result<(), DownloadError> {
        Err(DownloadError::NotOffered)
    }
}

/// A program or a part of the system that reads text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    /// The program `tesseract`.
    Tesseract,
    /// The text recognition of Windows.
    Windows,
    /// The text recognition of macOS.
    Vision,
}

impl Engine {
    /// The name shown to people.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tesseract => "Tesseract",
            Self::Windows => "Windows",
            Self::Vision => "macOS",
        }
    }
}

/// The languages to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Languages {
    /// Those that the engine finds by itself, or that the system is set to. Where
    /// [`EngineStatus::finds_languages`] is false, this fails with [`OcrError::NoLanguageChosen`].
    Automatic,
    /// These. None at all is the same as [`Self::Automatic`].
    Chosen(Vec<Tag>),
}

/// Whether an engine can read a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageState {
    /// It can.
    Ready,
    /// Its data is not installed.
    Missing,
    /// There is no data for it.
    Unsupported,
}

/// What there is to read text with here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineStatus {
    /// The engines, each with its version, if it says one.
    pub engines: Vec<(Engine, Option<String>)>,
    /// The languages that can be read.
    pub ready: Vec<Tag>,
    /// Whether a text can be read when nobody says in which language it is.
    pub finds_languages: bool,
}

impl EngineStatus {
    /// Whether this engine is there.
    pub fn has(&self, engine: Engine) -> bool {
        self.engines.iter().any(|(other, _)| *other == engine)
    }

    /// The engines as they are shown: "Windows and Tesseract 5.5.6".
    pub fn engine_names(&self) -> String {
        let names = self.engines.iter().map(|(engine, version)| match version {
            Some(version) => format!("{} {version}", engine.name()),
            None => engine.name().to_owned(),
        });
        let names: Vec<String> = names.collect();
        list(&names.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// Whether it can read this language.
    pub fn state(&self, language: &Tag) -> LanguageState {
        if self.ready.contains(language) {
            LanguageState::Ready
        } else if language.language().is_some() {
            LanguageState::Missing
        } else {
            LanguageState::Unsupported
        }
    }

    /// Whether at least one of the languages can be read, so that a scan makes sense. None at all is
    /// [`Languages::Automatic`].
    pub fn is_ready_for(&self, languages: &[Tag]) -> bool {
        let mut each = languages.iter();
        languages.is_empty() && self.finds_languages
            || each.any(|language| self.ready.contains(language))
    }
}

/// Text that was read.
#[derive(Clone, PartialEq)]
pub struct TextResult {
    /// Who read it, the one with the most languages first.
    pub engines: Vec<Engine>,
    /// The lines from top to bottom, without empty ones.
    pub lines: Vec<Line>,
    /// The languages that were looked for. Empty if the engine found the language and does not say it.
    pub used: Vec<Tag>,
    /// The languages that were asked for and could not be looked for, with the reason, which is never
    /// [`LanguageState::Ready`].
    pub left_out: Vec<(Tag, LanguageState)>,
}

// The text stays out of logs.
impl fmt::Debug for TextResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TextResult({} lines, {:?}", self.lines.len(), self.used)?;
        write!(f, ", without {:?})", self.left_out)
    }
}

impl TextResult {
    /// Who read it, as it is shown: "Windows and Tesseract".
    pub fn engine_names(&self) -> String {
        let names: Vec<&str> = self.engines.iter().map(|engine| engine.name()).collect();
        list(&names)
    }

    /// The whole text. With `keep_lines` it has the line breaks of the picture and an empty line
    /// between paragraphs. Without, each paragraph is one line.
    pub fn text(&self, keep_lines: bool) -> String {
        layout::write(&self.lines, keep_lines, |_, _| {})
    }

    /// Where the [doubtful](Word::is_doubtful) words are in [`Self::text`], in bytes.
    pub fn doubtful(&self, keep_lines: bool) -> Vec<Range<usize>> {
        let mut doubtful = Vec::new();
        layout::write(&self.lines, keep_lines, |place, word| {
            if word.is_doubtful() {
                doubtful.push(place);
            }
        });
        doubtful
    }

    /// Whether nothing was found.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// Why no text was read. The text itself is never in it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OcrError {
    /// The program is not there.
    #[error("{program} is needed to read text and is not installed: {how_to_get}")]
    EngineMissing {
        /// Its name.
        program: String,
        /// How to install it.
        how_to_get: Advice,
    },
    /// The user has to say which languages to look for.
    #[error("choose the languages to read first")]
    NoLanguageChosen,
    /// Of the languages that were asked for, none is installed.
    #[error("the data for {} is not installed: {how_to_get}", names(languages))]
    LanguageMissing {
        /// Those that could be.
        languages: Vec<Tag>,
        /// How to install them.
        how_to_get: Advice,
    },
    /// Nobody has data for any of these languages.
    #[error("{} cannot be read", names(.0))]
    LanguageUnsupported(Vec<Tag>),
    /// The time was up.
    #[error("reading the text took too long: select a smaller part of the picture")]
    TimedOut,
    /// [`Cancel::cancel`] was called.
    #[error("reading was cancelled")]
    Cancelled,
    /// The engine failed.
    #[error("the text could not be read: {detail}")]
    Failed {
        /// What it says about it.
        detail: String,
    },
    /// This system cannot run the engine.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
}

fn names(languages: &[Tag]) -> String {
    let names: Vec<&str> = languages.iter().map(Tag::name).collect();
    list(&names)
}

/// "a, b and c"
fn list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [start @ .., last] => format!("{} and {last}", start.join(", ")),
    }
}
