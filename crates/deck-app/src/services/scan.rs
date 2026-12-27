//! Reading text and codes in pictures: the settings, the thread that reads, and the way of what was read
//! to the clipboard.
//!
//! What is read belongs to the user alone. It is in no log, no notice, no error and no `Debug`, and nothing
//! is written to disk. A text that the user copies enters the clipboard history as if another application
//! had copied it. A password or a key never does, and other clipboard managers are told to leave it alone.
//!
//! The windows are in [`crate::scan`].

use super::deliver::{Delivery, Done, deliver_made};
use super::diagnostics::Diagnostics;
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{Factory, Lifecycle, STOP_LIMIT, Services};
use crate::shell::Wanted;
use deck_clipboard::content::{Content, KDE_SECRET};
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_vision::Cancel;
use deck_vision::codes::{self, Code, CodeError};
use deck_vision::language::Tag;
use deck_vision::ocr::{EngineStatus, Languages, OcrError, TextReader, TextResult};
use deck_vision::picture::Picture;
use gpui_kit::App;
use serde::{Deserialize, Serialize};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};

/// The name of the thread that reads. The message of a panic there may quote what was read, so it is not
/// logged.
pub const SCAN_THREAD: &str = "picture reader";

/// The section "scan" of the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanSettings {
    /// The languages to look for, by their tags. The page Scan has the list.
    pub languages: Vec<String>,
    /// What happens to a text that the user accepts.
    pub delivery: Delivery,
    /// Show what was read before it is delivered.
    pub show_first: bool,
    /// Keep the line breaks of the picture.
    pub keep_lines: bool,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            languages: Vec::new(),
            delivery: Delivery::Copy,
            show_first: true,
            keep_lines: true,
        }
    }
}

impl Section for ScanSettings {
    const NAME: &'static str = "scan";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind, about| {
            SettingDescriptor::new(Self::NAME, key, title, kind)
                .with_description(about)
                .with_keywords(["ocr", "text recognition", "scan", "screen"])
        };
        vec![
            new(
                "languages",
                "Languages to read",
                SettingKind::List,
                "Each needs its data, which the page Scan says how to get.",
            )
            .with_keywords(["ocr", "text recognition", "scan", "tesseract"]),
            new(
                "delivery",
                "When I accept the text",
                Delivery::setting(),
                "What Enter does with a text that was read. Shift+Enter does the other.",
            ),
            new(
                "show_first",
                "Show the text first",
                SettingKind::Toggle,
                "You can correct it before it is copied. Without it, the text is copied or pasted \
                 at once.",
            ),
            new(
                "keep_lines",
                "Keep line breaks",
                SettingKind::Toggle,
                "Lines end where they do in the picture. Without it, each paragraph is one line.",
            ),
        ]
    }
}

/// Something on the screen to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanJob {
    /// A text or a code.
    pub wanted: Wanted,
    /// The languages of the text, in place of those in the settings.
    pub languages: Option<Vec<Tag>>,
    /// What to do with the text at once, without showing it.
    pub delivery: Option<Delivery>,
}

impl ScanJob {
    /// As the settings say.
    pub fn new(wanted: Wanted) -> Self {
        Self {
            wanted,
            languages: None,
            delivery: None,
        }
    }
}

/// Why nothing was read. Nothing of the picture is in it.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ScanError {
    /// The service does not run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The text was not read.
    #[error(transparent)]
    Text(#[from] OcrError),
    /// The codes were not read.
    #[error(transparent)]
    Code(#[from] CodeError),
    /// The reader failed in a way it should not, or the application quits.
    #[error("the picture could not be read")]
    Lost,
}

impl ScanError {
    /// Whether somebody wanted it to end.
    pub fn is_cancelled(&self) -> bool {
        matches!(
            self,
            Self::Text(OcrError::Cancelled) | Self::Code(CodeError::Cancelled)
        )
    }

    /// Whether the page Scan can help.
    pub fn needs_setup(&self) -> bool {
        matches!(
            self,
            Self::Text(
                OcrError::EngineMissing { .. }
                    | OcrError::NoLanguageChosen
                    | OcrError::LanguageMissing { .. }
                    | OcrError::LanguageUnsupported(_)
            )
        )
    }
}

/// A picture that is being read. Dropping it ends that.
pub struct Reading<T> {
    cancel: Cancel,
    result: Receiver<Result<T, ScanError>>,
}

impl<T> Reading<T> {
    /// What was read.
    pub async fn wait(self) -> Result<T, ScanError> {
        let result = self.result.recv_async().await;
        result.unwrap_or(Err(ScanError::Lost))
    }
}

impl<T> Drop for Reading<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// What runs.
struct Reader {
    text: Arc<dyn TextReader>,
    /// `None` once the service has stopped.
    jobs: Mutex<Option<Sender<Job>>>,
    /// Ends the last job.
    last: Mutex<Cancel>,
}

/// The service that reads. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Scan {
    slot: Slot<Arc<Reader>>,
    settings: SettingsStore,
}

impl Scan {
    pub(super) fn new(settings: &SettingsStore, states: &Bus<ServiceId>) -> Self {
        Self {
            slot: Slot::new(ServiceId::Scan, states.clone()),
            settings: settings.clone(),
        }
    }

    pub(super) fn start(
        &self,
        open: &Factory<Arc<dyn TextReader>>,
        diagnostics: &Diagnostics,
        lifecycle: &Lifecycle,
    ) {
        self.slot.starting();
        let fail = |error: ServiceError| {
            diagnostics.report_failure(&error);
            self.slot.failed(error);
        };
        let text = match open() {
            Ok(text) => text,
            Err(error) => return fail(error),
        };
        let (jobs, waiting) = flume::unbounded::<Job>();
        let worker = std::thread::Builder::new()
            .name(SCAN_THREAD.to_owned())
            .spawn(move || {
                for job in &waiting {
                    // Whoever waits hears of it, as the job had the only sender.
                    let _ = std::panic::catch_unwind(AssertUnwindSafe(job));
                }
            });
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => return fail(ServiceError::unavailable(ServiceId::Scan, error)),
        };
        let reader = Arc::new(Reader {
            text,
            jobs: Mutex::new(Some(jobs)),
            last: Mutex::default(),
        });
        let this = self.clone();
        let running = reader.clone();
        lifecycle.on_stop(ServiceId::Scan, STOP_LIMIT, move || {
            this.slot.stop();
            lock(&running.jobs).take();
            lock(&running.last).cancel();
            // It ends its program then, which would go on by itself otherwise.
            let _ = worker.join();
        });
        // If it was stopped meanwhile, the step above is carried out as well.
        let _ = self.slot.ready(reader);
    }

    /// Whether it runs.
    pub fn check(&self) -> Result<(), ServiceError> {
        self.slot.get().map(drop)
    }

    /// The languages that the user has chosen, the most important first.
    pub fn languages(&self) -> Vec<Tag> {
        let chosen = self.settings.get::<ScanSettings>().languages;
        let mut tags: Vec<Tag> = Vec::new();
        for tag in chosen.iter().map(|tag| Tag::new(tag)) {
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        tags
    }

    /// Chooses the languages.
    pub fn set_languages(&self, languages: &[Tag]) {
        let tags: Vec<String> = (languages.iter())
            .map(|tag| tag.as_str().to_owned())
            .collect();
        let changed = (self.settings).update::<ScanSettings>(|settings| settings.languages = tags);
        if let Err(error) = changed {
            log::error!("the languages to read were not changed: {error}");
        }
    }

    /// What the engine can read. It starts a program, so not on the main thread.
    pub fn status(&self) -> Result<Result<EngineStatus, OcrError>, ServiceError> {
        Ok(self.slot.get()?.text.status())
    }

    /// Reads the text in a picture. What was being read before is given up.
    pub fn read_text(
        &self,
        picture: Picture,
        languages: Vec<Tag>,
    ) -> Result<Reading<TextResult>, ServiceError> {
        let text = self.slot.get()?.text.clone();
        let languages = Languages::Chosen(languages);
        self.submit(move |cancel| Ok(text.read(&picture, &languages, cancel)?))
    }

    /// Looks for codes in a picture, and does something with them there. What was being read before is
    /// given up.
    pub fn read_codes<T: Send + 'static>(
        &self,
        picture: Picture,
        then: impl FnOnce(&Picture, Vec<Code>) -> T + Send + 'static,
    ) -> Result<Reading<T>, ServiceError> {
        self.submit(move |cancel| {
            let found = codes::decode(&picture, cancel)?;
            Ok(then(&picture, found))
        })
    }

    fn submit<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Cancel) -> Result<T, ScanError> + Send + 'static,
    ) -> Result<Reading<T>, ServiceError> {
        let reader = self.slot.get()?;
        let cancel = Cancel::new();
        let (sender, result) = flume::bounded(1);
        let ours = cancel.clone();
        let job: Job = Box::new(move || {
            // Nobody waits for one that was given up.
            if !ours.is_cancelled() {
                let _ = sender.send(read(&ours));
            }
        });
        {
            let mut last = lock(&reader.last);
            last.cancel();
            *last = cancel.clone();
        }
        let is_sent = lock(&reader.jobs)
            .as_ref()
            .is_some_and(|jobs| jobs.send(job).is_ok());
        match is_sent {
            true => Ok(Reading { cancel, result }),
            false => Err(ServiceError::Stopped(ServiceId::Scan)),
        }
    }
}

/// "English, German and Ukrainian".
pub(crate) fn names_of(languages: &[Tag]) -> String {
    let names: Vec<&str> = languages.iter().map(Tag::name).collect();
    match &names[..] {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// "1 line", "3 lines".
pub(crate) fn line_count(text: &str) -> String {
    match text.lines().filter(|line| !line.trim().is_empty()).count() {
        1 => "1 line".to_owned(),
        count => format!("{count} lines"),
    }
}

/// Delivers a text that was read, see [`deliver`](super::deliver()). If it stays on the clipboard, it is in
/// the history as well, which does not see by itself what this application copies.
///
/// `done` hears of it when it is on the clipboard or pasted. If that fails, only the user does.
pub(crate) fn deliver_read(text: String, delivery: Delivery, done: Option<Done>, cx: &mut App) {
    if text.is_empty() {
        return;
    }
    let services = Services::global(cx).clone();
    let make = move || {
        let content = Content::text(text);
        if delivery != Delivery::Paste {
            remember(&services, &content);
        }
        Ok(content)
    };
    deliver_made(make, delivery, done, cx);
}

/// Adds a text to the clipboard history, if that would keep a copy of it now.
fn remember(services: &Services, content: &Content) {
    let Ok(engine) = services.clipboard.engine() else {
        return;
    };
    let keep = engine.config().keep;
    let size: usize = (content.formats().iter())
        .map(|format| format.data.len())
        .sum();
    let is_kept = keep.text && size <= keep.max_text && engine.status().paused.is_none();
    if is_kept && engine.add(content.clone(), None).is_err() {
        log::debug!("a text that was read is not in the clipboard history");
    }
}

/// Copies a password or a key. It is marked as one, for clipboard managers to leave it alone, and is not in
/// our own history.
pub(crate) fn deliver_secret(text: String, cx: &mut App) {
    let content = Content::text(text).with(KDE_SECRET, *b"secret");
    deliver_made(move || Ok(content), Delivery::Copy, None, cx);
}

/// Whether other clipboard managers can be told that something is a secret. Where only the focused window
/// may copy, they cannot.
pub(crate) fn can_mark_secrets(services: &Services) -> bool {
    services.clipboard.backend().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_and_lines_are_told_in_words() {
        let tags = |tags: &[&str]| tags.iter().map(|tag| Tag::new(tag)).collect::<Vec<_>>();
        assert_eq!(names_of(&tags(&["en"])), "English");
        assert_eq!(
            names_of(&tags(&["en", "de", "uk"])),
            "English, German and Ukrainian"
        );
        assert_eq!(line_count("a"), "1 line");
        assert_eq!(line_count("a\n\nb\n"), "2 lines");
    }

    #[test]
    fn a_language_counts_once() {
        let store = SettingsStore::in_memory();
        store.register::<ScanSettings>();
        let scan = Scan::new(&store, &Bus::new());
        (store.update::<ScanSettings>(|scan| scan.languages = vec!["uk-UA".into(), "uk".into()]))
            .unwrap();
        assert_eq!(scan.languages(), [Tag::new("uk")]);
        scan.set_languages(&[Tag::new("de"), Tag::new("uk")]);
        assert_eq!(store.get::<ScanSettings>().languages, ["de", "uk"]);
    }

    #[test]
    fn the_settings_have_their_defaults() {
        for setting in ScanSettings::descriptors() {
            let has_help = !setting.description.is_empty();
            assert!(has_help, "{}", setting.id);
        }
        let settings = ScanSettings::default();
        assert!(settings.show_first && settings.keep_lines && settings.languages.is_empty());
        assert_eq!(settings.delivery, Delivery::Copy);
    }
}
