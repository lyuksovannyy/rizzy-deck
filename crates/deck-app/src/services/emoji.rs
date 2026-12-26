//! What the emoji picker remembers, and its settings.

use super::deliver::Delivery;
use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{Lifecycle, STOP_LIMIT};
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::fs;
use deck_core::paths::Paths;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_emoji::{Catalog, Tone, Usage};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long to wait for more picks before the file is written.
const SAVE_DELAY: Duration = Duration::from_secs(2);
/// The most recent entries that can be shown.
const MOST_RECENTS: u32 = 96;

/// When the picker offers the text of the query in other letters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StyleRows {
    /// Below everything that was found, whenever there is a letter or a digit in the query.
    #[default]
    Always,
    /// Only instead of an empty list.
    NothingFound,
}

/// Makes the switches of the categories, one field for each, because a setting is a field.
macro_rules! shown_categories {
    ($($field:ident = $id:literal,)+) => {
        /// Which categories of characters the picker has besides emojis.
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct ShownCategories {
            $(#[doc = concat!("Whether the category \"", $id, "\" is there.")] pub $field: bool,)+
        }

        impl Default for ShownCategories {
            fn default() -> Self {
                Self { $($field: true,)+ }
            }
        }

        impl ShownCategories {
            /// The names of the settings, with the category of each.
            const ALL: &'static [(&'static str, &'static str)] = &[$((stringify!($field), $id),)+];

            /// Whether the picker has the category with this id. Emojis are always there.
            pub fn has(&self, id: &str) -> bool {
                match id {
                    $($id => self.$field,)+
                    _ => true,
                }
            }
        }
    };
}

shown_categories! {
    show_arrows = "arrows",
    show_math = "math",
    show_box = "box",
    show_geometric = "geometric",
    show_symbols = "symbols",
    show_dingbats = "dingbats",
    show_currency = "currency",
    show_punctuation = "punctuation",
    show_letterlike = "letterlike",
    show_small = "small",
    show_greek = "greek",
    show_latin = "latin",
    show_music = "music",
    show_games = "games",
    show_braille = "braille",
    show_enclosed = "enclosed",
    show_kaomoji = "kaomoji",
}

/// The section "emoji" of the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmojiSettings {
    /// What happens to what is picked.
    pub delivery: Delivery,
    /// The skin tone of emojis for which no other was chosen.
    pub skin_tone: Tone,
    /// How many recent entries are shown; 0 turns them off.
    pub recents: u32,
    /// When the query is offered in other letters.
    pub style_rows: StyleRows,
    /// The categories of characters.
    #[serde(flatten)]
    pub shown: ShownCategories,
}

impl Default for EmojiSettings {
    fn default() -> Self {
        Self {
            delivery: Delivery::Paste,
            skin_tone: Tone::None,
            recents: 24,
            style_rows: StyleRows::Always,
            shown: ShownCategories::default(),
        }
    }
}

impl Section for EmojiSettings {
    const NAME: &'static str = "emoji";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new =
            |key: &str, title: &str, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        let mut list = vec![
            new("delivery", "When I pick an entry", Delivery::setting())
                .with_description(
                    "Paste puts it into the app you were in and brings back the text that was on the \
                     clipboard.",
                )
                .with_keywords(["clipboard", "insert", "type"]),
            new(
                "skin_tone",
                "Skin tone",
                SettingKind::choice([
                    ("none", "\u{1f44b} None"),
                    ("light", "\u{1f44b}\u{1f3fb} Light"),
                    ("medium_light", "\u{1f44b}\u{1f3fc} Medium-light"),
                    ("medium", "\u{1f44b}\u{1f3fd} Medium"),
                    ("medium_dark", "\u{1f44b}\u{1f3fe} Medium-dark"),
                    ("dark", "\u{1f44b}\u{1f3ff} Dark"),
                ]),
            )
            .with_description("A tone you pick for one emoji overrides this."),
            new(
                "recents",
                "Recently used",
                SettingKind::number(0.0, f64::from(MOST_RECENTS), 12.0),
            )
            .with_description("How many are at the top. 0 hides them.")
            .with_keywords(["history", "frequent"]),
            new(
                "style_rows",
                "Offer styled text",
                SettingKind::choice([
                    ("always", "Always"),
                    ("nothing_found", "When nothing is found"),
                ]),
            )
            .with_description("Shows what you type in other letters, such as \u{1d4f1}\u{1d4ee}\u{1d4f5}\u{1d4f5}\u{1d4f8}.")
            .with_keywords(["font", "letters", "fancy"]),
        ];
        // The titles are in the catalog, but the settings are read before anybody needs that.
        let title = |id: &str| Catalog::category_title(id).unwrap_or_default();
        list.extend(ShownCategories::ALL.iter().map(|(key, id)| {
            new(key, title(id), SettingKind::Toggle)
                .with_description("A category of the emoji picker.")
                .with_keywords(["symbols", "characters", "unicode"])
        }));
        list
    }
}

struct Inner {
    usage: Mutex<Usage>,
    slot: Slot<Sender<()>>,
    changes: Bus<()>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
}

/// The emojis and characters the user has picked. Clones share it; any thread may use it.
///
/// It works before it is started, and then forgets everything at the end.
#[derive(Clone)]
pub struct Emoji(Arc<Inner>);

impl Emoji {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            usage: Mutex::default(),
            slot: Slot::new(ServiceId::Emoji, states.clone()),
            changes: Bus::new(),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
        }))
    }

    /// Reads what was picked in earlier runs, and saves what is picked from now on.
    pub(super) fn start(&self, paths: &Paths, lifecycle: &Lifecycle) {
        let inner = &self.0;
        inner.slot.starting();
        // Now, so that the first time the picker opens is as fast as the others.
        Catalog::get();
        let path = paths.data_dir.join("emoji.json");
        let lost = "The emoji picker starts without your recent emojis and skin tones";
        let file = match fs::load_json_or_set_aside::<Usage>(&path) {
            Ok(loaded) => {
                let (usage, aside) = loaded.or_default();
                *lock(&inner.usage) = usage;
                if let Some(aside) = aside {
                    let problem = Diagnostic::set_aside(ServiceId::Emoji, &aside, lost);
                    inner.diagnostics.report(problem);
                }
                Some(path)
            }
            Err(error) => {
                // What is there must not be overwritten.
                let problem =
                    Diagnostic::stuck_file(ServiceId::Emoji, &path, &error.to_string(), lost);
                inner.diagnostics.report(problem);
                None
            }
        };
        inner.changes.publish(());

        let (wake, woken) = flume::unbounded::<()>();
        let this = self.clone();
        let worker = std::thread::Builder::new()
            .name("emoji".into())
            .spawn(move || this.save_changes(&woken, file));
        if !inner.slot.ready(wake) {
            return;
        }
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Emoji, STOP_LIMIT, move || {
            // The worker writes what is left once nobody can wake it any more.
            drop(this.0.slot.stop());
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the thread that saves picked emojis panicked");
            }
        });
    }

    fn save_changes(&self, woken: &Receiver<()>, file: Option<PathBuf>) {
        while woken.recv().is_ok() {
            // Several picks in a row are one change.
            while woken.recv_timeout(SAVE_DELAY).is_ok() {}
            let Some(file) = &file else { continue };
            let usage = lock(&self.0.usage).clone();
            match fs::save_json(file, &usage) {
                Ok(()) => self.0.diagnostics.clear(ServiceId::Emoji, "save"),
                Err(error) => {
                    let problem = format!("Picked emojis are not remembered: {error}");
                    let problem = Diagnostic::warning(ServiceId::Emoji, "save", problem);
                    self.0.diagnostics.report(problem);
                }
            }
        }
    }

    /// Whether picks are remembered in the next run.
    pub fn status(&self) -> Result<(), ServiceError> {
        self.0.slot.get().map(drop)
    }

    /// The settings.
    pub fn settings(&self) -> EmojiSettings {
        self.0.settings.get()
    }

    /// What was picked so far.
    pub fn usage(&self) -> Usage {
        lock(&self.0.usage).clone()
    }

    /// Changes what is remembered, and saves it soon.
    pub fn update(&self, change: impl FnOnce(&mut Usage)) {
        change(&mut lock(&self.0.usage));
        if let Ok(wake) = self.0.slot.get() {
            // Fails when the service has ended meanwhile.
            let _ = wake.send(());
        }
        self.0.changes.publish(());
    }

    /// Something was picked or forgotten.
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.changes.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::Headless;

    #[test]
    fn picks_are_there_in_the_next_run() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let emoji = app.services.emoji.clone();
        assert_eq!(emoji.status(), Ok(()));
        emoji.update(|usage| {
            usage.record("\u{1f600}");
            usage.record("\u{2192}");
        });
        drop(app);
        assert!(emoji.status().is_err());
        let app = Headless::start(folder.path()).unwrap();
        let usage = app.services.emoji.usage();
        assert_eq!(usage.recent(9), ["\u{2192}", "\u{1f600}"]);
    }

    #[test]
    fn a_damaged_file_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(folder.path());
        paths.create_all().unwrap();
        std::fs::write(paths.data_dir.join("emoji.json"), "{ no").unwrap();
        let app = Headless::start(folder.path()).unwrap();
        assert!(app.services.emoji.usage().is_empty());
        let problems = app.services.diagnostics.of(ServiceId::Emoji);
        assert_eq!(problems.len(), 1);
        let kept = std::fs::read_dir(&paths.data_dir).unwrap().flatten();
        let is_kept = |file: std::fs::DirEntry| {
            std::fs::read_to_string(file.path()).is_ok_and(|text| text == "{ no")
        };
        assert!(kept.into_iter().any(is_kept));
    }

    #[test]
    fn every_category_of_characters_has_a_switch() {
        let settings = SettingsStore::in_memory();
        settings.register::<EmojiSettings>();
        for category in Catalog::get().categories() {
            let is_emoji = category.kind == deck_emoji::Kind::Emoji;
            let switch = ShownCategories::ALL
                .iter()
                .find(|(_, id)| *id == category.id);
            assert_eq!(switch.is_none(), is_emoji, "{}", category.id);
            let Some((key, id)) = switch else { continue };
            let key = format!("emoji.{key}");
            assert!(settings.get::<EmojiSettings>().shown.has(id));
            settings.set_value(&key, false).unwrap();
            assert!(!settings.get::<EmojiSettings>().shown.has(id), "{id}");
            let descriptors = EmojiSettings::descriptors();
            let descriptor = descriptors.iter().find(|it| it.id == key).unwrap();
            assert_eq!(descriptor.title, category.title);
        }
        settings.set_value("emoji.delivery", "copy").unwrap();
        settings
            .set_value("emoji.style_rows", "nothing_found")
            .unwrap();
        settings
            .set_value("emoji.skin_tone", "medium_dark")
            .unwrap();
        let changed: EmojiSettings = settings.get();
        assert_eq!(changed.delivery, Delivery::Copy);
        assert_eq!(changed.style_rows, StyleRows::NothingFound);
        assert_eq!(changed.skin_tone, Tone::MediumDark);
    }
}
