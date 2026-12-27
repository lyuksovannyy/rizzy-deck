//! The keyboard layouts that are set up in the system: reading them, and switching.
//!
//! Every call that asks the system takes some milliseconds, and on macOS it waits for the main thread,
//! so none is for the main thread.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::lock;
use super::{Factory, Request, ServiceError, ServiceId, TextToFix};
use crate::bridge;
use deck_core::apps::password_managers;
use deck_core::command::{Command, CommandError, CommandRegistry};
use deck_core::flume::Sender;
use deck_core::platform::Platform;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_input::InputError;
use deck_input::layouts::LayoutBackend;
use deck_layout::{Context, Language, Layout, LayoutId};
use deck_palette::providers::layout::Layouts as Known;
use gpui_kit::App;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Fixes what was just typed, or the selected text.
pub const FIX: &str = "layout.fix";
/// Opens the view of the palette that fixes a text which was typed in the wrong layout.
pub const FIX_TEXT: &str = "layout.fix_text";

/// The category of the commands.
const CATEGORY: &str = "Keyboard Layout";

/// The section "keyboard_layout" of the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutSettings {
    /// Fix what was just typed without selecting it. For that the keyboard is read.
    pub fix_typed: bool,
    /// Applications in which nothing is fixed.
    pub ignored_apps: Vec<String>,
    /// Do nothing while a window covers the whole screen.
    pub skip_fullscreen: bool,
    /// Switch the layout after a selection was fixed.
    pub switch_after: bool,
    /// The languages of layouts, in place of those that the system tells: "us: en, nl".
    pub languages: Vec<String>,
    /// Layouts that are neither what a text was typed in nor what it was meant in.
    pub skipped_layouts: Vec<String>,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            fix_typed: false,
            ignored_apps: apps_to_leave_alone(),
            skip_fullscreen: true,
            switch_after: true,
            languages: Vec::new(),
            skipped_layouts: Vec::new(),
        }
    }
}

/// Password managers, windows that ask for a password, games, and windows with another computer in
/// them, as far as this system has them.
fn apps_to_leave_alone() -> Vec<String> {
    let others: &[&str] = match Platform::current() {
        Platform::Linux => &[
            "polkit-kde-authentication-agent-1",
            "polkit-gnome-authentication-agent-1",
            "ksshaskpass",
            "pinentry*",
            "kwalletd",
            "ksecretd",
            "ksecretprompter",
            "gcr-prompter",
            "steam_app_*",
            "gamescope",
            "virt-manager",
            "virt-viewer",
            "remote-viewer",
            "VirtualBoxVM",
            "vmware*",
            "krdc",
            "remmina",
        ],
        Platform::Windows => &["VirtualBoxVM", "vmware*", "mstsc"],
        Platform::MacOs => &["VirtualBoxVM", "vmware*"],
    };
    let mut all = password_managers();
    all.extend(others.iter().map(|name| (*name).to_owned()));
    all
}

/// What the settings, the palette and the shortcuts find this by.
const KEYWORDS: [&str; 8] = [
    "wrong layout",
    "keyboard layout",
    "punto",
    "caramba",
    "xneur",
    "unscramble",
    "translit",
    "ghbdtn",
];

impl Section for LayoutSettings {
    const NAME: &'static str = "keyboard_layout";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind, description| {
            SettingDescriptor::new(Self::NAME, key, title, kind)
                .with_description(description)
                .with_keywords(KEYWORDS)
        };
        vec![
            new(
                "fix_typed",
                "Fix what I just typed",
                SettingKind::Toggle,
                match Platform::current() {
                    Platform::Linux => {
                        "The shortcut fixes the last words without selecting them. For this, Rizzy \
                         Deck reads what you type in other apps. It keeps only the last words, for \
                         at most a minute, in memory that is never written to the disk. It cannot \
                         recognise password fields. It stops on the lock screen and in the apps \
                         below."
                    }
                    Platform::Windows | Platform::MacOs => {
                        "The shortcut fixes the last words without selecting them. For this, Rizzy \
                         Deck reads what you type in other apps. It keeps only the last words, for \
                         at most a minute, in memory that is never written to the disk. It stops in \
                         the password fields that the system reports."
                    }
                },
            ),
            new(
                "ignored_apps",
                "Apps to leave alone",
                SettingKind::List,
                "Nothing is read or fixed in these. The apps that the clipboard history ignores are \
                 left alone, too. Add your terminal if you type passwords there.",
            ),
            new(
                "skip_fullscreen",
                "Off in full-screen apps",
                SettingKind::Toggle,
                "Most of them are games. This also covers full-screen videos and editors.",
            ),
            new(
                "switch_after",
                "Switch the keyboard layout after fixing a selection",
                SettingKind::Toggle,
                "To the one that the text was meant in, so that you can go on typing.",
            ),
            new(
                "languages",
                "Languages of your layouts",
                SettingKind::List,
                "They decide what a text can have been meant as. Without an entry they are found \
                 automatically. Write a layout and its languages: us: en, nl.",
            ),
            new(
                "skipped_layouts",
                "Layouts to leave out",
                SettingKind::List,
                "Texts are neither read as typed in these nor changed to them.",
            ),
        ]
    }
}

/// The shortcut of [`FIX`] as a setting. It is kept with the other shortcuts and not in the section, so
/// the settings page and the palette add it.
pub(crate) fn shortcut_setting() -> SettingDescriptor {
    let (title, kind) = ("Fix keyboard layout", SettingKind::Shortcut);
    SettingDescriptor::new(LayoutSettings::NAME, "shortcut", title, kind)
        .with_description(
            "Select a text that was typed in the wrong keyboard layout and press these keys. The text \
             is replaced and the layout switched. If you switch on the option below, the last words \
             that you typed need not be selected. Pause is a good key for this.",
        )
        .with_keywords(KEYWORDS.into_iter().chain(["shortcut", "keys", FIX]))
}

/// Reads "us: en, nl". The error is for the user.
fn languages_of(line: &str) -> Result<(LayoutId, Vec<Language>), String> {
    let read = || {
        let (layout, languages) = line.split_once(':')?;
        let languages: Option<Vec<Language>> = languages.split(',').map(Language::parse).collect();
        let layout = layout.trim();
        (!layout.is_empty()).then_some((LayoutId::new(layout), languages?))
    };
    read().ok_or_else(|| {
        format!("\u{201c}{line}\u{201d} is not a layout and its languages, such as us: en, nl.")
    })
}

/// What is wrong with the first line of [`LayoutSettings::languages`] that cannot be read.
pub(crate) fn unreadable_languages(settings: &LayoutSettings) -> Option<String> {
    let mut lines = settings.languages.iter();
    lines.find_map(|line| languages_of(line).err())
}

/// Why the keyboard layouts cannot be read or switched. The text is for the user.
#[derive(Debug, thiserror::Error)]
pub enum LayoutsError {
    /// They are not part of this run, as in a test without back ends.
    #[error("reading the keyboard layouts is switched off")]
    Off,
    /// There is no back end for this system.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The system refused.
    #[error(transparent)]
    Input(#[from] InputError),
    /// The user has removed the layout meanwhile.
    #[error("this layout is no longer set up")]
    Gone,
}

/// The layout was not switched.
#[derive(Debug)]
pub struct NotSwitched {
    /// What the active layout is called, if the system tells.
    pub active: Option<String>,
    /// Why.
    pub error: LayoutsError,
}

/// The keyboard layouts of the system. Clones share it.
#[derive(Clone)]
pub struct Layouts {
    shared: Arc<Shared>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
}

#[derive(Default)]
struct Shared {
    open: Mutex<Option<Factory<Arc<dyn LayoutBackend>>>>,
    /// Opened with the first question.
    backend: Mutex<Option<Arc<dyn LayoutBackend>>>,
    /// The layout that a fix switched to last.
    last_target: Mutex<Option<LayoutId>>,
    /// Whether a text is being fixed, or waits for that.
    is_fixing: Arc<AtomicBool>,
}

/// A fix that runs or waits. There is one at a time.
pub(super) struct Fixing(Arc<AtomicBool>);

impl Drop for Fixing {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The key of the diagnostic about lines that cannot be read.
const LANGUAGES: &str = "keyboard-layout-languages";

impl Layouts {
    pub(super) fn new(settings: &SettingsStore, diagnostics: &Diagnostics) -> Self {
        Self {
            shared: Arc::default(),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
        }
    }

    /// Tells the user of lines in the settings that cannot be read, now and after every change.
    pub(super) fn follow_settings(&self, cx: &App) {
        self.check_settings();
        let this = self.clone();
        bridge::deliver_to_app(self.settings.subscribe(), cx, move |changes, _| {
            if changes.iter().any(|it| it.section == LayoutSettings::NAME) {
                this.check_settings();
            }
        })
        .detach();
    }

    fn check_settings(&self) {
        let service = ServiceId::Settings;
        match unreadable_languages(&self.settings.get()) {
            Some(problem) => self.diagnostics.report(
                Diagnostic::warning(service, LANGUAGES, problem)
                    .with_fix("Correct it under Keyboard layout fixing in the settings."),
            ),
            None => self.diagnostics.clear(service, LANGUAGES),
        }
    }

    /// Begins a fix, unless there is one already.
    pub(super) fn begin(&self) -> Option<Fixing> {
        let is_fixing = &self.shared.is_fixing;
        let was_fixing = is_fixing.swap(true, Ordering::AcqRel);
        (!was_fixing).then(|| Fixing(is_fixing.clone()))
    }

    /// Sets how the back end is opened. It is opened when somebody needs it.
    pub(super) fn set(&self, open: Factory<Arc<dyn LayoutBackend>>) {
        *lock(&self.shared.open) = Some(open);
    }

    /// The back end. One that did not open is tried again the next time.
    pub fn backend(&self) -> Result<Arc<dyn LayoutBackend>, LayoutsError> {
        let mut backend = lock(&self.shared.backend);
        if let Some(backend) = &*backend {
            return Ok(backend.clone());
        }
        let open = lock(&self.shared.open).clone().ok_or(LayoutsError::Off)?;
        let opened = open()?;
        log::info!("the keyboard layouts come from {}", opened.name());
        *backend = Some(opened.clone());
        Ok(opened)
    }

    /// The layouts as they are now, with what a choice between them depends on.
    pub fn read(&self) -> Result<Known, LayoutsError> {
        let backend = self.backend()?;
        let all = backend.list()?;
        // Without it a choice is still possible.
        let active = backend.active().unwrap_or_else(|error| {
            log::debug!("the active keyboard layout is not known: {error}");
            None
        });
        let active = active.and_then(|index| all.get(index));
        let settings: LayoutSettings = self.settings.get();
        // As the system spells it.
        let known = |id: &str| {
            let is_same = |layout: &&Layout| layout.id.as_str().eq_ignore_ascii_case(id.trim());
            all.iter().find(is_same).map(|layout| layout.id.clone())
        };
        let languages = settings.languages.iter().filter_map(|line| {
            let (layout, languages) = languages_of(line).ok()?;
            Some((known(layout.as_str())?, languages))
        });
        let context = Context {
            active: active.map(|layout| layout.id.clone()),
            last_target: lock(&self.shared.last_target).clone(),
            languages: languages.collect(),
            skipped: (settings.skipped_layouts.iter())
                .filter_map(|id| known(id))
                .collect(),
        };
        Ok(Known { all, context })
    }

    /// Switches to a layout, and returns when the system has confirmed it. Some desktops have a layout
    /// for each window, so call it while the window it is for has the keyboard.
    pub fn switch_to(&self, id: &LayoutId) -> Result<(), NotSwitched> {
        let nothing_known = |error| NotSwitched {
            active: None,
            error,
        };
        let backend = self.backend().map_err(nothing_known)?;
        let all = backend
            .list()
            .map_err(|error| nothing_known(error.into()))?;
        let switched = match all.iter().position(|layout| layout.id == *id) {
            Some(index) => backend.activate(index).map_err(LayoutsError::from),
            None => Err(LayoutsError::Gone),
        };
        switched.map_err(|error| {
            let active = backend.active().ok().flatten();
            NotSwitched {
                active: active.and_then(|index| Some(all.get(index)?.name.clone())),
                error,
            }
        })?;
        self.note_target(id.clone());
        Ok(())
    }

    /// A fix has switched to this layout.
    pub(super) fn note_target(&self, id: LayoutId) {
        *lock(&self.shared.last_target) = Some(id);
    }

    /// The commands for the palette, shortcuts, macros and radial menus.
    pub(crate) fn register(&self, commands: &CommandRegistry, requests: Sender<Request>) {
        let command = |id, title| {
            Command::new(id, title)
                .with_category(CATEGORY)
                .with_icon("keyboard")
                .with_keywords(KEYWORDS)
        };
        let fix = requests.clone();
        commands.register(
            command(FIX, "Fix Keyboard Layout")
                .with_subtitle("Of what you just typed, if that is on, or of the selected text"),
            Arc::new(move |_| fix.send(Request::FixLayout).map_err(CommandError::failed)),
        );
        commands.register(
            command(FIX_TEXT, "Fix Keyboard Layout of a Text\u{2026}"),
            Arc::new(move |_| {
                let sent = requests.send(Request::FixText(TextToFix::default()));
                sent.map_err(CommandError::failed)
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_input::layouts::FakeLayouts;
    use deck_layout::testing::{nl, ru, us};

    fn without_back_end() -> Layouts {
        Layouts::new(&SettingsStore::in_memory(), &Diagnostics::default())
    }

    fn layouts() -> (Layouts, FakeLayouts) {
        let fake = FakeLayouts::new(vec![us(), ru()]);
        let layouts = without_back_end();
        let opened = fake.clone();
        layouts.set(Arc::new(move || Ok(Arc::new(opened.clone()))));
        (layouts, fake)
    }

    #[test]
    fn they_are_read_anew_with_the_active_and_the_last_one() {
        let (layouts, fake) = layouts();
        let known = layouts.read().unwrap();
        assert_eq!(known.all.len(), 2);
        assert_eq!(known.context.active, Some(us().id));
        assert_eq!(known.context.last_target, None);
        layouts.switch_to(&ru().id).unwrap();
        assert_eq!(fake.switches(), [1]);
        let known = layouts.read().unwrap();
        assert_eq!(known.context.active, Some(ru().id));
        assert_eq!(known.context.last_target, Some(ru().id));
        fake.set_up(vec![nl()]);
        fake.hide_active(true);
        let known = layouts.read().unwrap();
        assert_eq!(known.all[0].id, nl().id);
        assert_eq!(known.context.active, None);
    }

    #[test]
    fn a_switch_that_fails_says_what_is_active() {
        let (layouts, fake) = layouts();
        fake.refuse_switch(true);
        let failed = layouts.switch_to(&ru().id).unwrap_err();
        assert_eq!(failed.active, Some(us().name));
        assert_eq!(layouts.read().unwrap().context.last_target, None);
        fake.refuse_switch(false);
        let failed = layouts.switch_to(&nl().id).unwrap_err();
        assert!(matches!(failed.error, LayoutsError::Gone));
        assert!(matches!(without_back_end().read(), Err(LayoutsError::Off)));
    }

    #[test]
    fn a_back_end_that_did_not_open_is_tried_again() {
        let layouts = without_back_end();
        let tries = Arc::new(Mutex::new(0));
        let count = tries.clone();
        layouts.set(Arc::new(move || {
            *lock(&count) += 1;
            match *lock(&count) {
                1 => Err(ServiceError::Off(super::super::ServiceId::Input)),
                _ => Ok(Arc::new(FakeLayouts::new(vec![us()]))),
            }
        }));
        assert!(layouts.read().is_err());
        assert!(layouts.read().is_ok() && layouts.read().is_ok());
        assert_eq!(*lock(&tries), 2);
    }

    #[test]
    fn the_settings_say_what_a_layout_is_for() {
        let (layouts, _) = layouts();
        let change = |change: fn(&mut LayoutSettings)| {
            layouts.settings.update::<LayoutSettings>(change).unwrap();
            layouts.check_settings();
        };
        change(|it| {
            it.languages = vec!["US: nl , en".into(), "de: de".into()];
            it.skipped_layouts = vec![" RU".into(), "nothing".into()];
        });
        let context = layouts.read().unwrap().context;
        let dutch_first = ["nl", "en"].map(|code| Language::parse(code).unwrap());
        assert_eq!(context.languages.len(), 1);
        assert_eq!(context.languages[&us().id], dutch_first);
        assert_eq!(context.skipped.into_iter().collect::<Vec<_>>(), [ru().id]);
        assert!(layouts.diagnostics.of(ServiceId::Settings).is_empty());

        for line in ["us", "us:", ": en", "us: en,", "us: English"] {
            assert!(languages_of(line).is_err(), "{line}");
        }
        change(|it| it.languages.push("ru = ru".into()));
        let told = layouts.diagnostics.of(ServiceId::Settings);
        assert!(told[0].problem.contains("ru = ru"), "{told:?}");
        // The lines that can be read still count.
        assert_eq!(layouts.read().unwrap().context.languages.len(), 1);
        change(|it| it.languages.truncate(1));
        assert!(layouts.diagnostics.of(ServiceId::Settings).is_empty());
    }

    #[test]
    fn one_fix_at_a_time() {
        let (layouts, _) = layouts();
        let first = layouts.begin();
        assert!(first.is_some() && layouts.begin().is_none());
        drop(first);
        assert!(layouts.begin().is_some());
    }

    #[test]
    fn apps_with_secrets_are_left_alone_and_terminals_are_not() {
        use deck_core::apps::is_on;
        let list = LayoutSettings::default().ignored_apps;
        assert!(is_on(&list, &["org.keepassxc.KeePassXC"]));
        if Platform::current() == Platform::Linux {
            for app in ["org.kde.kwalletd6", "pinentry-qt", "steam_app_620"] {
                assert!(is_on(&list, &[app]), "{app}");
            }
        }
        for app in ["org.kde.konsole", "org.kde.kate", "firefox"] {
            assert!(!is_on(&list, &[app]), "{app}");
        }
    }
}
