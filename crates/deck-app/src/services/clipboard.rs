//! The clipboard history: its settings, its back end and its commands.

use super::deliver::{Delivery, deliver_made};
use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceError, ServiceId, Slot};
use super::{Factory, Input, Level, Notice, Notifier, Request, STOP_LIMIT, Services};
use deck_clipboard::backend::Backend;
use deck_clipboard::content::{Content, KDE_SECRET, Keep};
use deck_clipboard::ignore::password_managers;
use deck_clipboard::{
    ClipboardError, Config, Engine, Entry, Event, Focus, Limits, Notation, Options, Passwords,
    Pause, SourceApp, Transform,
};
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandRegistry};
use deck_core::flume::{self, Selector, Sender};
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::{Platform, PlatformError};
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_core::shortcut::Shortcut;
use deck_input::FocusedWindow;
use gpui_kit::App;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The command that opens the history above the other windows.
pub const OPEN_HISTORY: &str = "clipboard.history";

/// How many commands there are that paste an entry by its place.
const PLACES: usize = 9;

const MEGABYTE: u64 = 1024 * 1024;
const DAY: u64 = 24 * 60 * 60;

/// How long the start waits to learn which window has the focus. Without it, what is copied in an
/// ignored application right then would be kept.
const FIRST_WINDOW: Duration = Duration::from_secs(1);
/// How long an application still counts as the one that copied after it lost the focus.
const JUST_LEFT: Duration = Duration::from_secs(1);
/// How long to wait before a lost clipboard is looked for again, at first and at most.
const RETRY: Duration = Duration::from_millis(500);
const MAX_RETRY: Duration = Duration::from_secs(60);

/// After how long entries go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgetAfter {
    /// They stay until there are too many.
    #[default]
    Never,
    /// After a day.
    Day,
    /// After seven days.
    Week,
    /// After thirty days.
    Month,
    /// After ninety days.
    Quarter,
    /// After 365 days.
    Year,
}

impl ForgetAfter {
    fn setting() -> SettingKind {
        SettingKind::choice([
            ("never", "Never"),
            ("day", "A day"),
            ("week", "A week"),
            ("month", "30 days"),
            ("quarter", "90 days"),
            ("year", "A year"),
        ])
    }

    fn seconds(self) -> Option<u64> {
        let days = match self {
            Self::Never => return None,
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 90,
            Self::Year => 365,
        };
        Some(days * DAY)
    }
}

/// The section "clipboard" of the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardSettings {
    /// What happens to an entry that the user picks.
    pub delivery: Delivery,
    /// The most entries without the pinned ones.
    pub max_entries: usize,
    /// How long they stay.
    pub forget_after: ForgetAfter,
    /// The largest text, in MB.
    pub max_text: u64,
    /// The largest image, in MB.
    pub max_image: u64,
    /// The most that everything takes, in MB.
    pub max_total: u64,
    /// Keep text, links and colors.
    pub keep_text: bool,
    /// Keep the formatted version of a text.
    pub keep_formatted: bool,
    /// Keep images.
    pub keep_images: bool,
    /// Keep lists of files.
    pub keep_files: bool,
    /// Watch the primary selection.
    pub primary: bool,
    /// Applications whose copies are not kept.
    pub ignored_apps: Vec<String>,
    /// What becomes of what password managers mark.
    pub passwords: Passwords,
    /// Hide addresses and credentials in the texts that are shown.
    pub hide_sensitive: bool,
    /// Write nothing to disk.
    pub in_memory: bool,
}

impl Default for ClipboardSettings {
    fn default() -> Self {
        let limits = Limits::default();
        let keep = Keep::default();
        Self {
            delivery: Delivery::CopyAndPaste,
            max_entries: limits.entries,
            forget_after: ForgetAfter::Never,
            max_text: keep.max_text as u64 / MEGABYTE,
            max_image: keep.max_image as u64 / MEGABYTE,
            max_total: limits.bytes / MEGABYTE,
            keep_text: true,
            keep_formatted: true,
            keep_images: true,
            keep_files: true,
            primary: false,
            ignored_apps: password_managers(),
            passwords: Passwords::default(),
            hide_sensitive: true,
            in_memory: false,
        }
    }
}

impl Section for ClipboardSettings {
    const NAME: &'static str = "clipboard";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind, description| {
            SettingDescriptor::new(Self::NAME, key, title, kind)
                .with_description(description)
                .with_keywords(["clipboard", "history"])
        };
        let toggle = |key, title, description| new(key, title, SettingKind::Toggle, description);
        // Each has so many steps that it gets a field and no slider, whose left end the defaults
        // would be at.
        let megabytes = |min, max| SettingKind::number_in(min, max, 1.0, "MB");
        let mut all = vec![
            new(
                "delivery",
                "When I pick an entry",
                Delivery::setting(),
                "Paste brings back what was on the clipboard before. Copy and paste leaves the \
                 entry there. In the history, Shift+Enter does the other.",
            ),
            new(
                "max_entries",
                "Entries to keep",
                SettingKind::number(10.0, 50_000.0, 10.0),
                "The oldest go first. Pinned entries do not count.",
            ),
            new(
                "forget_after",
                "Forget entries after",
                ForgetAfter::setting(),
                "Pinned entries stay.",
            ),
            new(
                "max_text",
                "Largest text",
                megabytes(1.0, 1024.0),
                "A longer text is not kept.",
            ),
            new(
                "max_image",
                "Largest image",
                megabytes(1.0, 1024.0),
                "A larger image is not kept.",
            ),
            new(
                "max_total",
                "Space on the disk",
                megabytes(16.0, 8192.0),
                "When the history takes more, the oldest entries go.",
            ),
            toggle("keep_text", "Keep text", "Links and colors, too."),
            toggle(
                "keep_formatted",
                "Keep formatting",
                "The bold words and the links in a text from a web page or a document. Without it, \
                 entries are pasted as plain text.",
            ),
            toggle("keep_images", "Keep images", "Screenshots, for example."),
            toggle(
                "keep_files",
                "Keep lists of files",
                "What was copied in a file manager. Only the names are kept, not the files.",
            ),
        ];
        if cfg!(target_os = "linux") {
            all.push(toggle(
                "primary",
                "Keep selected text",
                "Every text that you select, which the middle mouse button pastes.",
            ));
        }
        all.push(
            new(
                "passwords",
                "Passwords",
                SettingKind::choice([
                    ("never", "Do not keep"),
                    ("until_quit", "Keep hidden until the app quits"),
                    ("always", "Keep hidden"),
                ]),
                "What a password manager marks as secret. \u{201c}Keep hidden\u{201d} saves it on this \
                 computer, not encrypted. \u{201c}Do not keep\u{201d} also removes the ones that are in \
                 the history.",
            )
            .with_keywords(["clipboard", "history", "secret", "privacy", "password manager"]),
        );
        all.push(
            toggle(
                "hide_sensitive",
                "Hide sensitive text",
                "E-mail addresses, tokens, private keys and card numbers are shown as dots until you \
                 choose Show. Pasting gives the real text.",
            )
            .with_keywords([
                "clipboard", "history", "privacy", "blur", "spoiler", "censor", "mask", "email",
            ]),
        );
        all.push(new(
            "ignored_apps",
            "Ignored apps",
            SettingKind::List,
            "Nothing that you copy in these is kept. What a password manager marks as secret follows \
             the setting Passwords.",
        ));
        all.push(toggle(
            "in_memory",
            "Keep the history in memory only",
            "Nothing is written to disk, and everything is gone when Rizzy Deck quits, pinned \
             entries as well.",
        ));
        all
    }
}

impl ClipboardSettings {
    /// What the engine keeps.
    fn config(&self) -> Config {
        let bytes = |megabytes: u64| usize::try_from(megabytes * MEGABYTE).unwrap_or(usize::MAX);
        Config {
            keep: Keep {
                text: self.keep_text,
                formatted: self.keep_formatted,
                images: self.keep_images,
                files: self.keep_files,
                max_text: bytes(self.max_text.clamp(1, 1024)),
                max_image: bytes(self.max_image.clamp(1, 1024)),
            },
            limits: Limits {
                entries: self.max_entries.max(1),
                age: self.forget_after.seconds(),
                bytes: self.max_total.clamp(1, 1024 * 1024) * MEGABYTE,
            },
            primary: self.primary,
            ignored: self.ignored_apps.clone(),
            passwords: self.passwords,
            in_memory: self.in_memory,
        }
    }
}

/// The keys that open the history from anywhere: Meta+V, and Shift+Cmd+V on macOS, where Cmd+V
/// pastes.
pub fn history_shortcut() -> Shortcut {
    let modifiers = match Platform::current() {
        Platform::Linux | Platform::Windows => Modifiers::META,
        Platform::MacOs => Modifiers::META | Modifiers::SHIFT,
    };
    Shortcut::new(modifiers, Key::V)
}

/// The clipboard history. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Clipboard {
    slot: Slot<Arc<Engine>>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
}

/// The keys of the diagnostics.
const WATCH: &str = "watch";
const SAVE: &str = "save";
const APPS: &str = "apps";

impl Clipboard {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self {
            slot: Slot::new(ServiceId::Clipboard, states.clone()),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
        }
    }

    /// Loads the history and starts recording. A history without a clipboard to watch can still be
    /// read.
    pub(super) fn start(&self, open: &Factory<Arc<dyn Backend>>, services: &Services) {
        self.slot.starting();
        let fail = |error: ServiceError| {
            self.diagnostics.report_failure(&error);
            self.slot.failed(error);
        };
        let unavailable =
            |error: &dyn std::fmt::Display| ServiceError::unavailable(ServiceId::Clipboard, error);
        let dir = match services.paths.data_subdir("clipboard") {
            Ok(dir) => dir,
            Err(error) => return fail(unavailable(&error)),
        };
        let input = services.input.clone();
        let options = Options {
            focused: Box::new(move || focus(&input)),
            ..Options::new(dir, self.settings.get::<ClipboardSettings>().config())
        };
        let (engine, aside) = match Engine::open(options) {
            Ok(opened) => opened,
            Err(error) => return fail(unavailable(&error)),
        };
        if let Some(aside) = aside {
            let lost = "The clipboard history starts empty, because its file is damaged";
            let diagnostic = Diagnostic::set_aside(ServiceId::Clipboard, &aside, lost);
            self.diagnostics.report(diagnostic);
        }
        let engine = Arc::new(engine);
        let events = engine.subscribe();
        services.input.wait_for_window(FIRST_WINDOW);
        self.watch(open, &engine);
        self.check_apps(&engine, &services.input);

        let changes = self.settings.subscribe();
        let (quit, ended) = flume::bounded::<()>(0);
        let (this, follower, open) = (self.clone(), engine.clone(), open.clone());
        let input = services.input.clone();
        let worker = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                enum Next {
                    Event(Event),
                    Settings,
                    Nothing,
                    Retry,
                    End,
                }
                // When to look for a lost clipboard, and how long to wait the time after.
                let mut retry: Option<(Instant, Duration)> = None;
                loop {
                    let selector = Selector::new()
                        .recv(&ended, |_| Next::End)
                        .recv(&events, |event| event.map_or(Next::End, Next::Event))
                        .recv(&changes, |change| match change {
                            Ok(change) if change.section == ClipboardSettings::NAME => {
                                Next::Settings
                            }
                            Ok(_) => Next::Nothing,
                            Err(_) => Next::End,
                        });
                    let next = match retry {
                        Some((at, _)) => selector.wait_deadline(at).unwrap_or(Next::Retry),
                        None => selector.wait(),
                    };
                    match next {
                        Next::Event(event) => {
                            if matches!(event, Event::Lost(_)) {
                                retry = Some((Instant::now() + RETRY, RETRY * 2));
                            }
                            this.note(event);
                        }
                        Next::Retry => {
                            let wait = retry.map_or(RETRY, |(_, wait)| wait);
                            retry = (!this.watch(&open, &follower))
                                .then(|| (Instant::now() + wait, MAX_RETRY.min(wait * 2)));
                        }
                        Next::Settings => {
                            let settings: ClipboardSettings = this.settings.get();
                            if let Err(error) = follower.configure(settings.config()) {
                                this.note(Event::NotSaved(error.to_string()));
                            }
                            this.forget_damage(&follower);
                            this.check_apps(&follower, &input);
                        }
                        Next::Nothing => {}
                        Next::End => break,
                    }
                }
            });
        if !self.slot.ready(engine.clone()) {
            engine.stop();
            return;
        }
        self.register(&services.commands, &services.notify, &services.requests);
        let this = self.clone();
        let lifecycle = &services.lifecycle;
        lifecycle.on_stop(ServiceId::Clipboard, STOP_LIMIT, move || {
            this.slot.stop();
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the clipboard's thread panicked");
            }
            engine.stop();
        });
    }

    /// Whether it worked. What is missing is in the diagnostics.
    fn watch(&self, open: &Factory<Arc<dyn Backend>>, engine: &Engine) -> bool {
        let attached = open().and_then(|backend| {
            log::info!("the clipboard is watched with {}", backend.name());
            let attached = engine.attach(backend);
            attached.map_err(|error| clipboard_error(&error))
        });
        let is_attached = attached.is_ok();
        match attached {
            Ok(()) => self.diagnostics.clear(ServiceId::Clipboard, WATCH),
            Err(error) => {
                let (problem, fix) = match error {
                    ServiceError::Unavailable { problem, fix, .. } => (problem, fix),
                    other => (other.to_string(), None),
                };
                let mut diagnostic = Diagnostic::warning(ServiceId::Clipboard, WATCH, problem);
                if let Some(fix) = fix {
                    diagnostic = diagnostic.with_fix(fix);
                }
                self.diagnostics.report(diagnostic);
            }
        }
        is_attached
    }

    /// Says so when the ignored applications cannot be told from the others.
    fn check_apps(&self, engine: &Engine, input: &Input) {
        let names_owner = engine.backend().is_none_or(|backend| backend.names_owner());
        let is_empty = engine.config().ignored.is_empty();
        match input.watcher_status() {
            Err(ServiceError::Unavailable { problem, fix, .. }) if !names_owner && !is_empty => {
                let problem = format!("{IGNORES_NOTHING} {problem}");
                let mut diagnostic = Diagnostic::warning(ServiceId::Clipboard, APPS, problem);
                if let Some(fix) = fix {
                    diagnostic = diagnostic.with_fix(fix);
                }
                self.diagnostics.report(diagnostic);
            }
            _ => self.diagnostics.clear(ServiceId::Clipboard, APPS),
        }
    }

    /// Whether the list of ignored applications does nothing, because nobody tells which window has
    /// the focus.
    pub fn ignores_nothing(&self) -> bool {
        self.diagnostic(APPS).is_some()
    }

    /// Takes back that a damaged file is kept once it is deleted.
    fn forget_damage(&self, engine: &Engine) {
        if engine.has_damaged_index() {
            return;
        }
        for diagnostic in self.diagnostics.of(ServiceId::Clipboard) {
            if diagnostic.kept_file().is_some() {
                self.diagnostics
                    .clear(ServiceId::Clipboard, &diagnostic.key);
            }
        }
    }

    /// [`Engine::clear`]. Writes and deletes files, so not on the main thread.
    pub fn clear(&self, pinned: bool) -> Result<(), ServiceError> {
        let engine = self.engine()?;
        let cleared = engine.clear(pinned);
        self.forget_damage(&engine);
        cleared.map_err(|error| ServiceError::unavailable(ServiceId::Clipboard, error))
    }

    /// [`Engine::delete_damaged_index`]. Deletes files, so not on the main thread.
    pub fn delete_damaged(&self) -> Result<(), ServiceError> {
        let engine = self.engine()?;
        let deleted = engine.delete_damaged_index();
        self.forget_damage(&engine);
        deleted.map_err(|error| ServiceError::unavailable(ServiceId::Clipboard, error))
    }

    fn note(&self, event: Event) {
        let warn = |key, problem: String| {
            self.diagnostics
                .report(Diagnostic::warning(ServiceId::Clipboard, key, problem));
        };
        match event {
            Event::Changed | Event::Status => {}
            Event::NotSaved(error) => warn(SAVE, format!("the history is not saved: {error}")),
            Event::Saved => self.diagnostics.clear(ServiceId::Clipboard, SAVE),
            Event::Lost(error) => {
                let problem = format!("the clipboard is no longer watched: {error}");
                let diagnostic = Diagnostic::warning(ServiceId::Clipboard, WATCH, problem);
                self.diagnostics
                    .report(diagnostic.with_fix("Rizzy Deck keeps trying to reach it."));
            }
        }
    }

    /// The history.
    pub fn engine(&self) -> Result<Arc<Engine>, ServiceError> {
        self.slot.get()
    }

    /// The clipboard itself, if this system lets the application use it from the background.
    pub fn backend(&self) -> Result<Arc<dyn Backend>, ServiceError> {
        self.engine()?.backend().ok_or_else(|| {
            let problem = self.problem();
            let problem = problem.unwrap_or_else(|| "the clipboard cannot be used".to_owned());
            ServiceError::unavailable(ServiceId::Clipboard, problem)
        })
    }

    /// Why the clipboard is not watched, if it is not.
    pub fn problem(&self) -> Option<String> {
        let watch = self.diagnostic(WATCH)?;
        Some(match watch.fix {
            Some(fix) => format!("{} {fix}", watch.problem),
            None => watch.problem,
        })
    }

    fn diagnostic(&self, key: &str) -> Option<Diagnostic> {
        let diagnostics = self.diagnostics.of(ServiceId::Clipboard);
        diagnostics.into_iter().find(|it| it.key == key)
    }

    /// The commands for the palette, shortcuts, macros and radial menus.
    fn register(&self, commands: &CommandRegistry, notify: &Notifier, requests: &Sender<Request>) {
        let command = |id: &str, title: &str, icon: &str| {
            Command::new(id, title)
                .with_category(CATEGORY)
                .with_icon(icon)
                .with_keywords(["clipboard", "copy", "paste", "history"])
        };
        for place in 1..=PLACES {
            let requests = requests.clone();
            commands.register(
                command(
                    &format!("clipboard.paste.{place}"),
                    &format!("Paste Clipboard Entry {place}"),
                    "clipboard-paste",
                )
                .with_subtitle(match place {
                    1 => "The one that was copied last",
                    _ => "Counted from the newest",
                }),
                Arc::new(move |_| paste_place(&requests, place)),
            );
        }
        let previous = requests.clone();
        commands.register(
            command(
                "clipboard.paste_previous",
                "Paste Previous Clipboard Entry",
                "clipboard-paste",
            )
            .with_subtitle("What was copied before the last copy"),
            Arc::new(move |_| paste_place(&previous, 2)),
        );

        type Act = fn(&Clipboard, &Engine) -> Result<(&'static str, String), String>;
        let act = |command: Command, act: Act| {
            let (this, notify) = (self.clone(), notify.clone());
            commands.register(
                command,
                Arc::new(move |_| {
                    let (this, notify) = (this.clone(), notify.clone());
                    super::spawn("clipboard command", move || {
                        let done = this.engine().map_err(|error| error.to_string());
                        let done = done.and_then(|engine| act(&this, &engine));
                        match done {
                            Ok((title, body)) => {
                                let notice = Notice::new(Level::Info, title, body);
                                notify.show(notice.with_tag("clipboard"));
                            }
                            Err(error) => notify.error("The clipboard history", error),
                        }
                    })
                }),
            );
        };
        act(
            command("clipboard.pin_current", "Pin the Clipboard", "pin"),
            |_, engine| {
                let id = engine.capture().map_err(|error| error.to_string())?;
                engine.set_pinned(&[id], true);
                Ok(("The clipboard is pinned", String::new()))
            },
        );
        act(
            command(
                "clipboard.toggle_pause",
                "Pause or Resume the Clipboard History",
                "pause",
            )
            .with_keywords(["clipboard", "private", "incognito", "stop", "record"]),
            |_, engine| {
                if engine.status().paused.is_some() {
                    engine.resume().map_err(|error| error.to_string())?;
                    return Ok(("The clipboard history goes on", String::new()));
                }
                engine.pause(None).map_err(|error| error.to_string())?;
                let body = "Nothing you copy is kept until you resume it.";
                Ok(("The clipboard history is paused", body.to_owned()))
            },
        );
        act(
            command("clipboard.clear", "Clear the Clipboard History", "eraser")
                .with_subtitle("Pinned entries stay"),
            |this, _| {
                let cleared = this.clear(false);
                cleared.map_err(|error| error.to_string())?;
                let body = "Pinned entries are still there.";
                Ok(("The clipboard history is cleared", body.to_owned()))
            },
        );
    }
}

/// The category of the commands.
pub const CATEGORY: &str = "Clipboard";

fn paste_place(
    requests: &Sender<Request>,
    place: usize,
) -> Result<(), deck_core::command::CommandError> {
    requests
        .send(Request::PasteEntry(place))
        .map_err(deck_core::command::CommandError::failed)
}

/// Delivers the entry at this place of the history, counted from 1, as the settings say.
pub fn deliver_place(place: usize, cx: &mut App) {
    let services = Services::global(cx);
    let entry = services
        .clipboard
        .engine()
        .map(|engine| engine.snapshot().entries.get(place - 1).cloned());
    match entry {
        Ok(Some(entry)) => {
            let delivery = services.settings.get::<ClipboardSettings>().delivery;
            deliver_entries(&[entry], Form::Everything, delivery, cx);
        }
        Ok(None) => {
            let body = match place {
                1 => "Nothing has been copied yet.".to_owned(),
                _ => format!("The clipboard history has fewer than {place} entries."),
            };
            services.notify.warning("Nothing to paste", body);
        }
        Err(error) => services.notify.error("Nothing to paste", error),
    }
}

/// How much of an entry is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Every format it was copied with.
    Everything,
    /// Its text alone.
    PlainText,
    /// Its text, changed.
    Changed(Transform),
    /// Its color, written in this way.
    Color(Notation),
}

/// In front of why it is so.
const IGNORES_NOTHING: &str = "the ignored apps cannot be told from the others here, so what you copy in them is kept. What \
     they mark as secret is still hidden, or not kept, as you set it.";

/// Delivers entries: one with everything it has, and several as one text, or as one list of files.
/// An entry moves to the top if it stays on the clipboard.
pub fn deliver_entries(entries: &[Arc<Entry>], form: Form, delivery: Delivery, cx: &mut App) {
    let clipboard = Services::global(cx).clipboard.clone();
    let entries = entries.to_vec();
    let make = move || {
        let engine = clipboard.engine().map_err(|error| error.to_string())?;
        let content = content_of(&engine, &entries, form).map_err(|error| error.to_string())?;
        if let ([entry], true) = (&entries[..], delivery != Delivery::Paste) {
            engine.used(entry.id);
        }
        Ok(content)
    };
    deliver_made(make, delivery, None, cx);
}

fn content_of(
    engine: &Engine,
    entries: &[Arc<Entry>],
    form: Form,
) -> Result<Content, ClipboardError> {
    if let Form::Color(notation) = form {
        let colors = entries.iter().filter_map(|entry| entry.color);
        let colors: Vec<_> = colors.map(|color| color.write(notation)).collect();
        return Ok(Content::text(colors.join("\n")));
    }
    // However it is changed, clipboard managers are to leave a secret alone.
    let marked = |content: Content| match entries.iter().any(|entry| entry.is_secret()) {
        true => content.with(KDE_SECRET, *b"secret"),
        false => content,
    };
    let content = match entries {
        [entry] if form == Form::Everything => return engine.content_of(entry),
        [entry] => Content::text(engine.text_of(entry)?),
        several => {
            let ids: Vec<_> = several.iter().map(|entry| entry.id).collect();
            engine.merged(&ids, "\n")?
        }
    };
    // Merged files are a list of URIs alone.
    let text = |content: &Content| {
        let files = content.files().unwrap_or_default();
        let paths = || files.iter().map(|file| file.display().to_string());
        let text = content.plain_text();
        text.unwrap_or_else(|| paths().collect::<Vec<_>>().join("\n"))
    };
    Ok(marked(match form {
        Form::Everything | Form::Color(_) => content,
        Form::PlainText => Content::text(text(&content)),
        Form::Changed(transform) => Content::text(transform.apply(&text(&content))?),
    }))
}

/// How long a pause can be, for the menus: what it is called, and its length.
pub const PAUSES: [(&str, Option<Duration>); 4] = [
    ("Until I resume it", None),
    ("For 5 minutes", Some(Duration::from_secs(5 * 60))),
    ("For an hour", Some(Duration::from_secs(60 * 60))),
    ("For 8 hours", Some(Duration::from_secs(8 * 60 * 60))),
];

/// Says how long a pause goes on.
pub fn describe_pause(pause: Pause, now: u64) -> String {
    match pause.until {
        None => "Paused".to_owned(),
        Some(until) => match until.saturating_sub(now).div_ceil(60) {
            0 | 1 => "Paused for another minute".to_owned(),
            minutes if minutes < 120 => format!("Paused for another {minutes} minutes"),
            minutes => format!("Paused for another {} hours", minutes.div_ceil(60)),
        },
    }
}

/// An error of `deck-clipboard` as the reason that the clipboard is not watched.
pub(super) fn clipboard_error(error: &ClipboardError) -> ServiceError {
    match error {
        ClipboardError::Unsupported(PlatformError::Unsupported { hint, .. }) => {
            ServiceError::unavailable(ServiceId::Clipboard, hint)
        }
        other => ServiceError::unavailable(ServiceId::Clipboard, other),
    }
}

/// Where the user is, as the history knows it.
fn focus(input: &Input) -> Focus {
    let window = input.focused_window().ok().flatten();
    let before = input.recent_windows(JUST_LEFT).into_iter();
    Focus {
        app: window.and_then(source_app),
        before: before.filter_map(source_app).collect(),
    }
}

/// The application of a window.
fn source_app(window: FocusedWindow) -> Option<SourceApp> {
    let id = [Some(&window.app_id), window.process.as_ref()]
        .into_iter()
        .flatten()
        .find(|id| !id.is_empty())?;
    let last = id.rsplit(['.', '/']).find(|part| {
        // "com.bitwarden.desktop" and "notepad.exe" are not called by their ends.
        !matches!(
            part.to_ascii_lowercase().as_str(),
            "" | "desktop" | "exe" | "app"
        )
    });
    let words = last.unwrap_or(id).replace(['-', '_'], " ");
    let mut chars = words.chars();
    let name = chars.next()?.to_uppercase().chain(chars).collect();
    let executable = window.executable.map(|file| file.display().to_string());
    let ids = [Some(window.app_id), window.process, executable];
    Some(SourceApp {
        name,
        ids: ids.into_iter().flatten().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::Headless;

    #[test]
    fn the_defaults_are_the_ones_of_the_engine() {
        assert_eq!(ClipboardSettings::default().config(), Config::default());
    }

    #[test]
    fn settings_apply_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let engine = app.services.clipboard.engine().unwrap();
        for text in ["a", "b", "c"] {
            app.clipboard.copy(Content::text(text));
        }
        assert_eq!(engine.snapshot().entries.len(), 3);
        let events = engine.subscribe();
        (app.services.settings)
            .update::<ClipboardSettings>(|settings| settings.max_entries = 1)
            .unwrap();
        events.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(engine.snapshot().entries.len(), 1);
    }

    #[test]
    fn a_clipboard_that_cannot_be_watched_is_a_problem_with_a_reason() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let mut backends = app.backends();
        backends.clipboard_history = Some(Arc::new(|| {
            let missing = PlatformError::unsupported("x", "the compositor has no data control");
            Err(clipboard_error(&missing.into()))
        }));
        app.run(backends).unwrap();
        let clipboard = &app.services.clipboard;
        assert!(clipboard.engine().is_ok(), "the old entries can be read");
        assert!(clipboard.backend().is_err());
        let problem = clipboard.problem().unwrap();
        assert!(problem.contains("no data control"), "{problem}");
    }

    fn eventually(what: &str, is_so: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !is_so() {
            assert!(Instant::now() < until, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_lost_clipboard_is_found_again() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let mut backends = app.backends();
        let fake = app.clipboard.clone();
        // The compositor is not back at once.
        let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = opened.clone();
        backends.clipboard_history = Some(Arc::new(move || {
            match count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
                1 => Err(ServiceError::unavailable(ServiceId::Clipboard, "not there")),
                _ => Ok(Arc::new(fake.clone())),
            }
        }));
        app.run(backends).unwrap();
        let clipboard = &app.services.clipboard;
        app.clipboard.lose();
        eventually("saying that it is lost", || clipboard.problem().is_some());
        eventually("watching again", || clipboard.problem().is_none());
        assert_eq!(opened.load(std::sync::atomic::Ordering::Relaxed), 3);
        app.clipboard.copy(Content::text("again"));
        let engine = clipboard.engine().unwrap();
        assert_eq!(engine.snapshot().entries[0].text, "again");
    }

    /// A desktop that tells which window has the focus, a moment late.
    struct Desktop(flume::Receiver<Option<FocusedWindow>>);

    impl deck_input::WindowWatcher for Desktop {
        fn backend(&self) -> &'static str {
            "a test"
        }

        fn current(&self) -> deck_input::Result<Option<FocusedWindow>> {
            Ok(None)
        }

        fn watch(&self) -> deck_input::Result<deck_input::WindowEvents> {
            Ok(deck_input::WindowEvents::from_receiver(self.0.clone()))
        }
    }

    fn window(app_id: &str) -> Option<FocusedWindow> {
        Some(FocusedWindow {
            app_id: app_id.to_owned(),
            ..FocusedWindow::default()
        })
    }

    #[test]
    fn the_window_that_was_just_left_counts_and_the_first_one_is_waited_for() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let mut backends = app.backends();
        let (focus, windows) = flume::unbounded();
        backends.windows = Some(Arc::new(
            move || Ok(Box::new(Desktop(windows.clone())) as _),
        ));
        let late = focus.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            late.send(window("org.keepassxc.KeePassXC")).unwrap();
        });
        app.run(backends).unwrap();
        let engine = app.services.clipboard.engine().unwrap();
        app.clipboard.copy(Content::text("hunter2"));
        assert!(engine.snapshot().entries.is_empty());

        // It minimizes itself after a copy.
        focus.send(window("org.mozilla.firefox")).unwrap();
        let input = &app.services.input;
        eventually("the other window", || {
            input.focused_window().unwrap() == window("org.mozilla.firefox")
        });
        app.clipboard.copy(Content::text("hunter2"));
        assert!(engine.snapshot().entries.is_empty());
        eventually("leaving it behind", || {
            input.recent_windows(JUST_LEFT).is_empty()
        });
        app.clipboard.copy(Content::text("a page"));
        let entry = engine.snapshot().entries[0].clone();
        assert_eq!(entry.app.as_deref(), Some("Firefox"));
        assert!(!app.services.clipboard.ignores_nothing());
    }

    #[test]
    fn a_list_that_ignores_nothing_is_a_problem() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let mut backends = app.backends();
        backends.windows = Some(Arc::new(|| {
            Err(ServiceError::unavailable(
                ServiceId::Windows,
                "the desktop does not tell",
            ))
        }));
        app.run(backends).unwrap();
        let clipboard = &app.services.clipboard;
        assert!(clipboard.ignores_nothing());
        assert!(clipboard.problem().is_none(), "it records all the same");
        (app.services.settings)
            .update::<ClipboardSettings>(|settings| settings.ignored_apps.clear())
            .unwrap();
        eventually("no longer a problem", || !clipboard.ignores_nothing());
    }

    #[test]
    fn a_pause_is_told_in_minutes_and_hours() {
        let until = |until| Pause { until: Some(until) };
        assert_eq!(describe_pause(Pause { until: None }, 0), "Paused");
        assert_eq!(describe_pause(until(50), 0), "Paused for another minute");
        assert_eq!(
            describe_pause(until(290), 0),
            "Paused for another 5 minutes"
        );
        assert_eq!(
            describe_pause(until(7 * 3600 + 60), 0),
            "Paused for another 8 hours"
        );
    }

    #[test]
    fn commands_pin_pause_and_clear() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let engine = app.services.clipboard.engine().unwrap();
        for text in ["a", "b"] {
            app.clipboard.copy(Content::text(text));
        }
        let run = |id: &str, done: &dyn Fn() -> bool| {
            let invocation = deck_core::command::Invocation::new(id);
            app.services.commands.invoke(&invocation).unwrap();
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(std::time::Instant::now() < until, "{id}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        run("clipboard.pin_current", &|| {
            engine.snapshot().pinned.len() == 1
        });
        assert_eq!(engine.snapshot().pinned[0].text, "b");
        run("clipboard.toggle_pause", &|| {
            engine.status().paused.is_some()
        });
        run("clipboard.toggle_pause", &|| {
            engine.status().paused.is_none()
        });
        run("clipboard.clear", &|| engine.snapshot().entries.is_empty());
        assert_eq!(engine.snapshot().pinned.len(), 1);
    }
}
