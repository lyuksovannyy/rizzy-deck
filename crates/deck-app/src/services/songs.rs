//! Songs: until they can be recognized here, only the music providers in the settings.

use super::Finder;
use deck_core::settings::{SettingsError, SettingsStore};
use deck_core::text::sentence;
use deck_palette::Action;
use deck_songs::SongSettings;
use deck_songs::settings::described;

/// The id of [`SongSettings::providers`].
pub(crate) const PROVIDERS: &str = "songs.providers";
/// The id of [`SongSettings::default_provider`].
pub(crate) const DEFAULT_PROVIDER: &str = "songs.default_provider";

/// The settings of what the application cannot do yet: recognizing a song, and the history. They are not
/// shown, as nothing would follow from them.
const NOT_YET: [&str; 4] = ["accepted", "source", "keep_history", "history_limit"];

/// Registers the section with the providers there are.
pub(super) fn register(store: &SettingsStore) {
    for listed in store.get::<SongSettings>().listed() {
        if let Some(problem) = listed.problem {
            let id = listed.provider.id;
            log::warn!("the music provider {id:?} is left out: {problem}");
        }
    }
    offer(store);
}

/// Offers the providers that are on as the default one.
fn offer(store: &SettingsStore) {
    let mut settings = described(&store.get(), &[]);
    settings.retain(|setting| !NOT_YET.contains(&setting.key.as_str()));
    store.register_with::<SongSettings>(settings);
}

/// Changes the section, and with it what can be chosen in the settings. Every change of the providers goes
/// through here.
pub(crate) fn change<T>(
    store: &SettingsStore,
    change: impl FnOnce(&mut SongSettings) -> T,
) -> Result<T, SettingsError> {
    let mut result = None;
    store.update::<SongSettings>(|settings| result = Some(change(settings)))?;
    // Whoever hears of the change on the main thread, such as the settings page, does so after this.
    offer(store);
    // `update` has called the closure if it was successful.
    Ok(result.expect("the change was made"))
}

/// Opens an address of a provider in the browser that the user chose. It may take a second, so call it on
/// a background thread.
pub(crate) fn open(finder: &Finder, url: String) -> Result<(), String> {
    let action = Action::OpenUrl {
        url,
        browser: None,
        private: false,
    };
    let opened = finder.engine().perform(&action);
    opened
        .map(drop)
        .map_err(|error| sentence(&error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(store: &SettingsStore) -> Vec<String> {
        let settings = store.all_descriptors().into_iter();
        let mut settings = settings.filter(|setting| setting.id == DEFAULT_PROVIDER);
        match settings.next().unwrap().kind {
            deck_core::settings::SettingKind::Choice { options } => {
                options.into_iter().map(|(_, name)| name).collect()
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn only_what_works_is_in_the_settings_and_the_choices_follow() {
        let store = SettingsStore::in_memory();
        register(&store);
        let ids = store
            .all_descriptors()
            .into_iter()
            .map(|setting| setting.id);
        let ids: Vec<_> = ids.filter(|id| id.starts_with("songs.")).collect();
        assert_eq!(ids, [DEFAULT_PROVIDER, PROVIDERS]);
        assert_eq!(choices(&store).len(), 6);
        change(&store, |songs| {
            songs.switch("tidal", true);
            songs.switch("spotify", false);
        })
        .unwrap();
        let choices = choices(&store);
        assert!(choices.contains(&"TIDAL".into()) && !choices.contains(&"Spotify".into()));
        // What is not shown can still be kept.
        change(&store, |songs| songs.keep_history = false).unwrap();
        assert!(!store.get::<SongSettings>().keep_history);
    }

    #[test]
    fn a_song_is_encoded_like_a_search_of_the_palette() {
        for text in ["AC/DC & co. #1 100% ~\"x\"_-", "Ночь", "\u{591c}\u{1f3b5}"] {
            let provider = deck_songs::MusicProvider::new("x", "X", "https://x.org/?q={query}");
            let engine =
                deck_palette::engines::SearchEngine::new("x", "X", "", "https://x.org/?q={query}");
            let song = deck_songs::Song::new(text, "");
            assert_eq!(provider.search_link(&song), engine.search_url(text));
        }
    }
}
