//! The `[songs]` section of the settings, and the list of music providers it makes.

use crate::providers::{Listed, MusicProvider, Origin, ProviderError, built_in, is_on_at_first};
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The [`SongSettings::source`] that is everything the computer plays.
pub const WHAT_I_HEAR: &str = "";

/// How songs are recognized, kept and opened.
///
/// The built-in providers are never written into the file, only what the user changed about them.
/// So a new or corrected one arrives with an update, and one that the user switched off stays off, also
/// if it is on at first in a later version. Change the providers through the methods, not the fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SongSettings {
    /// The version of the question about sending fingerprints to Shazam that the user said yes to.
    /// See [`Self::is_accepted`] and [`crate::service::QUESTION_VERSION`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<u32>,
    /// The version of that question that the user said no to. It is not asked again then unless they want to
    /// recognize a song themselves; a shortcut or macro that works without a window leaves them alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declined: Option<u32>,
    /// What is listened to: [`WHAT_I_HEAR`], or the id of a source.
    pub source: String,
    /// The [`MusicProvider::id`] that songs open in. It may be off or gone; see [`Self::opens_in`].
    pub default_provider: String,
    /// Keep the recognized songs on the disk.
    pub keep_history: bool,
    /// The most songs kept.
    pub history_limit: usize,
    /// The order of the providers, by id. It may lack some and have some that are gone.
    pub provider_order: Vec<String>,
    /// The providers that the user switched on or off, by id.
    pub switched: BTreeMap<String, bool>,
    /// The user's providers. One with the id of a built-in one replaces it.
    pub providers: Vec<MusicProvider>,
}

impl Default for SongSettings {
    fn default() -> Self {
        Self {
            accepted: None,
            declined: None,
            source: WHAT_I_HEAR.to_owned(),
            default_provider: "spotify".to_owned(),
            keep_history: true,
            history_limit: 500,
            provider_order: Vec::new(),
            switched: BTreeMap::new(),
            providers: Vec::new(),
        }
    }
}

/// A provider that was removed, for [`SongSettings::restore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedProvider {
    provider: MusicProvider,
    /// Its place in the list.
    place: usize,
    is_on: bool,
    was_default: bool,
}

impl SongSettings {
    /// Whether the user said yes to this version of the question. A changed text asks again.
    pub fn is_accepted(&self, version: u32) -> bool {
        self.accepted == Some(version)
    }

    /// Notes the answer to this version of the question. A no also takes an earlier yes back.
    pub fn answer(&mut self, version: u32, is_yes: bool) {
        (self.accepted, self.declined) = match is_yes {
            true => (Some(version), None),
            false => (None, Some(version)),
        };
    }

    /// Whether the user said no to this version of the question.
    pub fn is_declined(&self, version: u32) -> bool {
        self.declined == Some(version)
    }

    /// Every provider in the user's order, for the editor: also those that are off or broken.
    pub fn listed(&self) -> Vec<Listed> {
        let own = self.tidy();
        let built_in = built_in();
        let mut listed: Vec<Listed> = Vec::new();
        for id in self.order(&own, &built_in) {
            let replacing = own.iter().find(|provider| provider.id == id);
            let original = built_in.iter().find(|provider| provider.id == id);
            let (provider, origin) = match (replacing, original) {
                (Some(provider), Some(_)) => (provider, Origin::Changed),
                (Some(provider), None) => (provider, Origin::Own),
                (None, Some(provider)) => (provider, Origin::BuiltIn),
                (None, None) => continue,
            };
            listed.push(Listed {
                provider: provider.clone(),
                origin,
                is_on: self.is_on(&id),
                problem: provider.check().err(),
            });
        }
        listed
    }

    /// The providers to offer for a song, in the user's order: those that are on and not broken.
    pub fn offered(&self) -> Vec<MusicProvider> {
        let usable = self.listed().into_iter().filter(Listed::is_usable);
        usable.map(|listed| listed.provider).collect()
    }

    /// The provider that songs open in: the chosen one, or the first of [`Self::offered`] if that is
    /// off, broken or gone. `None` if all are off.
    pub fn opens_in(&self) -> Option<MusicProvider> {
        let mut offered = self.offered();
        let chosen = (offered.iter()).position(|provider| provider.id == self.default_provider);
        (!offered.is_empty()).then(|| offered.swap_remove(chosen.unwrap_or(0)))
    }

    /// Adds a provider, if its id is empty, or changes the one with its id, and returns the id. It
    /// says what is wrong with it otherwise, and then changes nothing.
    ///
    /// To change a built-in provider, pass it with its id. One that is as it was built in again is
    /// no longer a changed one.
    pub fn put(&mut self, mut provider: MusicProvider) -> Result<String, ProviderError> {
        for text in [&mut provider.id, &mut provider.name, &mut provider.url] {
            *text = text.trim().to_owned();
        }
        let icon = provider.icon.map(|icon| icon.trim().to_owned());
        provider.icon = icon.filter(|icon| !icon.is_empty());
        let listed = self.listed();
        let (same, others): (Vec<_>, Vec<_>) = listed
            .iter()
            .map(|listed| &listed.provider)
            .partition(|other| other.id == provider.id);
        // The page of a song belongs to the site that the search is on. With the original address, the
        // original one is back.
        if same.iter().any(|before| before.url != provider.url) {
            let mut built_in = built_in().into_iter();
            let original = built_in.find(|p| p.id == provider.id && p.url == provider.url);
            provider.song_url = original.and_then(|original| original.song_url);
        }
        provider.check()?;
        let name = provider.name.to_lowercase();
        if let Some(other) = others.iter().find(|p| p.name.trim().to_lowercase() == name) {
            return Err(ProviderError::NameTaken(other.name.clone()));
        }
        self.providers = self.tidy();
        if provider.id.is_empty() {
            provider.id = free_id(&provider.name, &self.providers);
            // Something with this id may have been there before.
            self.forget(&provider.id);
        }
        let id = provider.id.clone();
        if built_in().contains(&provider) {
            self.providers.retain(|other| other.id != id);
            return Ok(id);
        }
        match self.providers.iter_mut().find(|other| other.id == id) {
            Some(place) => *place = provider,
            None => self.providers.push(provider),
        }
        Ok(id)
    }

    /// Adds a copy below the original and returns its id. `None` if there is no such provider.
    pub fn duplicate(&mut self, id: &str) -> Option<String> {
        let listed = self.listed();
        let place = place_of(&listed, id)?;
        let original = &listed[place].provider;
        let is_free = |name: &String| {
            let name = name.to_lowercase();
            let mut names = listed.iter().map(|l| l.provider.name.to_lowercase());
            names.all(|other| other != name)
        };
        let first = format!("{} copy", original.name);
        let more = (2..).map(|number| format!("{first} {number}"));
        let name = std::iter::once(first.clone()).chain(more).find(is_free)?;
        self.providers = self.tidy();
        let copy = MusicProvider {
            id: free_id(&name, &self.providers),
            name,
            // The ids of songs are known for the original only.
            song_url: None,
            ..original.clone()
        };
        let id = copy.id.clone();
        self.forget(&id);
        self.providers.push(copy);
        self.move_to(&id, place + 1);
        Some(id)
    }

    /// Switches a provider on or off.
    pub fn switch(&mut self, id: &str, is_on: bool) {
        // The user's own ones are always on at first. Of a built-in one the choice is kept even if it is
        // the same as now without it: that may change with an update.
        let is_built_in = built_in().iter().any(|provider| provider.id == id);
        if is_on && !is_built_in {
            self.switched.remove(id);
        } else {
            self.switched.insert(id.to_owned(), is_on);
        }
    }

    /// Makes songs open in a provider, and switches it on. Returns whether that is possible: a
    /// broken one has to be mended first.
    pub fn make_default(&mut self, id: &str) -> bool {
        let listed = self.listed();
        let is_sound = |place: usize| listed[place].problem.is_none();
        if !place_of(&listed, id).is_some_and(is_sound) {
            return false;
        }
        if !self.is_on(id) {
            self.switch(id, true);
        }
        self.default_provider = id.to_owned();
        true
    }

    /// Moves a provider to a place in [`Self::listed`], counted without itself; to the end if there
    /// is no such place.
    pub fn move_to(&mut self, id: &str, place: usize) {
        let ids = self.listed().into_iter().map(|listed| listed.provider.id);
        let mut ids: Vec<_> = ids.collect();
        let Some(from) = ids.iter().position(|other| other == id) else {
            return;
        };
        let id = ids.remove(from);
        ids.insert(place.min(ids.len()), id);
        self.provider_order = ids;
    }

    /// Puts a changed built-in provider back to how it was. Its place and whether it is on stay.
    pub fn reset(&mut self, id: &str) {
        self.providers = self.tidy();
        if built_in().iter().any(|provider| provider.id == id) {
            self.providers.retain(|provider| provider.id != id);
        }
    }

    /// Puts the built-in providers back to how they are at first: their names and addresses, their
    /// order and which of them are on. The user's own ones stay as they are and go to the end, and the
    /// default stays the default.
    pub fn reset_built_in(&mut self) {
        let is_own = |listed: &Listed| listed.origin == Origin::Own;
        let own = self.listed().into_iter().filter(is_own);
        let own: Vec<_> = own.map(|listed| listed.provider.id).collect();
        self.providers = self.tidy();
        self.providers.retain(|provider| own.contains(&provider.id));
        self.switched.retain(|id, _| own.contains(id));
        self.provider_order = own;
    }

    /// Whether [`Self::reset_built_in`] would change something in the list.
    pub fn is_built_in_changed(&self) -> bool {
        let mut reset = self.clone();
        reset.reset_built_in();
        reset.listed() != self.listed()
    }

    /// Removes one of the user's own providers. `None` for a built-in one, which can only be
    /// switched off.
    pub fn remove(&mut self, id: &str) -> Option<RemovedProvider> {
        let mut listed = self.listed();
        let place = place_of(&listed, id)?;
        let listed = listed.swap_remove(place);
        if listed.origin != Origin::Own {
            return None;
        }
        let removed = RemovedProvider {
            provider: listed.provider,
            place,
            is_on: listed.is_on,
            was_default: self.default_provider == id,
        };
        self.providers = self.tidy();
        self.providers.retain(|provider| provider.id != id);
        self.forget(id);
        Some(removed)
    }

    /// Puts a removed provider back as it was, and returns its id.
    pub fn restore(&mut self, removed: RemovedProvider) -> String {
        let RemovedProvider {
            mut provider,
            place,
            is_on,
            was_default,
        } = removed;
        self.providers = self.tidy();
        // Another one may have been added under the same name.
        if self.providers.iter().any(|other| other.id == provider.id) {
            provider.id = free_id(&provider.name, &self.providers);
        }
        let id = provider.id.clone();
        self.providers.push(provider);
        self.move_to(&id, place);
        self.switch(&id, is_on);
        // Unless the user chose another meanwhile.
        if was_default && self.default_provider == Self::default().default_provider {
            self.default_provider.clone_from(&id);
        }
        id
    }

    /// Forgets the place and the switch of a provider, and that it is the default.
    fn forget(&mut self, id: &str) {
        self.provider_order.retain(|other| other != id);
        self.switched.remove(id);
        if self.default_provider == id {
            self.default_provider = Self::default().default_provider;
        }
    }

    fn is_on(&self, id: &str) -> bool {
        let switched = self.switched.get(id).copied();
        switched.unwrap_or_else(|| is_on_at_first(id))
    }

    /// The user's providers, each with an id of its own: somebody may have written the file by hand.
    /// The same list gives the same ids each time.
    fn tidy(&self) -> Vec<MusicProvider> {
        let mut tidy: Vec<MusicProvider> = Vec::new();
        for (index, provider) in self.providers.iter().enumerate() {
            let mut provider = provider.clone();
            if provider.id.is_empty() || tidy.iter().any(|other| other.id == provider.id) {
                // Not one that a later entry has.
                let taken: Vec<_> = (tidy.iter().chain(&self.providers[index..]))
                    .cloned()
                    .collect();
                provider.id = free_id(&provider.name, &taken);
            }
            tidy.push(provider);
        }
        tidy
    }

    /// The ids of all providers in the user's order. A built-in one that has no place yet follows
    /// the one before it in the built-in list, and an own one goes to the end.
    fn order(&self, own: &[MusicProvider], built_in: &[MusicProvider]) -> Vec<String> {
        let is_known = |id: &String| own.iter().chain(built_in).any(|known| known.id == *id);
        let mut ids: Vec<String> = Vec::new();
        for id in self.provider_order.iter().filter(|id| is_known(id)) {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let mut before: Option<&str> = None;
        for provider in built_in {
            if !ids.contains(&provider.id) {
                let place = before.and_then(|before| ids.iter().position(|id| id == before));
                ids.insert(place.map_or(0, |place| place + 1), provider.id.clone());
            }
            before = Some(&provider.id);
        }
        for provider in own {
            if !ids.contains(&provider.id) {
                ids.push(provider.id.clone());
            }
        }
        ids
    }
}

fn place_of(listed: &[Listed], id: &str) -> Option<usize> {
    listed.iter().position(|listed| listed.provider.id == id)
}

/// What the ids made here begin with. No built-in provider may have such an id, also in a later version:
/// it would replace the user's own one.
const OWN: &str = "own-";

/// An id made of a name, which none of `own` has, and never a built-in provider.
fn free_id(name: &str, own: &[MusicProvider]) -> String {
    let name = name.to_lowercase();
    let words = name.split(|c: char| !c.is_alphanumeric());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    let id = match words.join("-") {
        id if id.is_empty() => format!("{OWN}provider"),
        id => format!("{OWN}{id}"),
    };
    let is_free = |id: &String| own.iter().all(|other| other.id != *id);
    let more = (2..).map(|number| format!("{id}-{number}"));
    let mut ids = std::iter::once(id.clone()).chain(more);
    // One of the endless numbers is free.
    ids.find(is_free).unwrap_or(id)
}

/// Registers the section in `store` with the sources to listen to, as (id, name), and the providers
/// that are on, so that the settings page offers them and [`SettingsStore::set_value`] takes them.
///
/// Call it at the start, when the section changes, and when other sources are there. [`WHAT_I_HEAR`]
/// is always offered first. Pass a chosen source that is gone at the moment as well, with a name
/// that says so.
pub fn register(store: &SettingsStore, sources: &[(String, String)]) {
    let settings = store.get::<SongSettings>();
    for listed in settings.listed() {
        if let Some(problem) = listed.problem {
            let id = listed.provider.id;
            log::warn!("music provider {id:?} is left out: {problem}");
        }
    }
    store.register_with::<SongSettings>(described(&settings, sources));
}

impl Section for SongSettings {
    const NAME: &'static str = "songs";

    fn descriptors() -> Vec<SettingDescriptor> {
        described(&Self::default(), &[])
    }
}

/// The descriptors that [`register`] registers, for whoever offers only a part of them.
pub fn described(settings: &SongSettings, sources: &[(String, String)]) -> Vec<SettingDescriptor> {
    let new =
        |key: &str, title: &str, kind| SettingDescriptor::new(SongSettings::NAME, key, title, kind);
    let heard = (WHAT_I_HEAR.to_owned(), "What I hear".to_owned());
    let sources = std::iter::once(heard).chain(sources.iter().cloned());
    let offered = settings.offered().into_iter();
    let providers = offered.map(|provider| (provider.id, provider.name));
    vec![
        // Not a switch: it can only be turned on by the question, so no value of it is taken here.
        new("accepted", "Recognition service", SettingKind::Entries)
            .with_description("Whether fingerprints of what you hear may be sent to Shazam.")
            .with_keywords(["shazam", "privacy", "consent", "allow", "withdraw", "song"]),
        new("source", "Listen to", SettingKind::choice(sources))
            .with_description("Where songs are recognized from.")
            .with_keywords(["song", "music", "microphone", "source", "shazam"]),
        new(
            "default_provider",
            "Open songs in",
            SettingKind::choice(providers),
        )
        .with_description("The music provider that a recognized song opens in.")
        .with_keywords(["spotify", "soundcloud", "youtube", "default", "music"]),
        // Its editor also has `provider_order` and `switched`, which are ids.
        new("providers", "Music providers", SettingKind::Entries)
            .with_description("The sites a recognized song can be opened on.")
            .with_keywords(["spotify", "soundcloud", "youtube", "custom", "search"]),
        new("keep_history", "Keep a history", SettingKind::Toggle)
            .with_description("Save the songs that were recognized, without any sound.")
            .with_keywords(["songs", "privacy", "recognized"]),
        new(
            "history_limit",
            "Songs to keep",
            SettingKind::number(10.0, 5000.0, 10.0),
        )
        .with_description("The most songs in the history. The oldest go first.")
        .with_keywords(["history", "limit", "maximum"]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::toml::{self, Value};

    fn mine(name: &str) -> MusicProvider {
        MusicProvider::new("", name, "https://example.com/find?q={query}")
    }

    fn ids(settings: &SongSettings) -> Vec<String> {
        let listed = settings.listed().into_iter();
        listed.map(|listed| listed.provider.id).collect()
    }

    fn find(settings: &SongSettings, id: &str) -> Listed {
        let mut listed = settings.listed().into_iter();
        listed.find(|listed| listed.provider.id == id).unwrap()
    }

    fn built_in_ids() -> Vec<String> {
        built_in().into_iter().map(|provider| provider.id).collect()
    }

    #[test]
    fn nothing_is_written_that_the_user_did_not_change() {
        let table = toml::Table::try_from(SongSettings::default()).unwrap();
        for key in ["providers", "provider_order"] {
            assert_eq!(table[key], Value::Array(Vec::new()));
        }
        assert!(table["switched"].as_table().unwrap().is_empty());
        assert_eq!(ids(&SongSettings::default()), built_in_ids());
        let mut settings = SongSettings::default();
        // It is on already.
        settings.make_default("deezer");
        assert!(settings.switched.is_empty());
    }

    #[test]
    fn what_the_user_switched_stays_so_after_an_update() {
        let mut settings = SongSettings::default();
        // Back to how they are in this version. A later one may begin with something else.
        for (id, is_on) in [("youtube", true), ("tidal", false)] {
            settings.switch(id, !is_on);
            settings.switch(id, is_on);
            assert_eq!(settings.switched.get(id), Some(&is_on));
        }
        // Own ones always begin switched on.
        let id = settings.put(mine("Mine")).unwrap();
        settings.switch(&id, false);
        assert_eq!(settings.switched.get(&id), Some(&false));
        settings.switch(&id, true);
        assert!(!settings.switched.contains_key(&id));
    }

    #[test]
    fn no_built_in_provider_can_take_the_place_of_an_own_one() {
        assert!(built_in_ids().iter().all(|id| !id.starts_with(OWN)));
        let mut settings = SongSettings::default();
        let id = settings.put(mine("Qobuz")).unwrap();
        let copy = settings.duplicate("spotify").unwrap();
        let removed = settings.remove(&id).unwrap();
        settings.put(mine("Qobuz")).unwrap();
        let restored = settings.restore(removed);
        for id in [id, copy, restored] {
            assert!(id.starts_with(OWN), "{id}");
        }
    }

    #[test]
    fn the_example_of_a_file_reads_as_meant() {
        let store = SettingsStore::in_memory();
        register(&store, &[]);
        let settings: SongSettings = toml::from_str(
            r#"
            default_provider = "spotify"
            provider_order = ["spotify", "my-radio", "soundcloud", "gone", "spotify"]
            [switched]
            youtube = false
            tidal = true
            [[providers]]
            id = "my-radio"
            name = "My radio"
            url = "https://example.com/find?q={query}"
            "#,
        )
        .unwrap();
        let mut expected = built_in_ids();
        expected.insert(1, "my-radio".into());
        assert_eq!(ids(&settings), expected);
        let offered: Vec<_> = settings.offered().into_iter().map(|p| p.id).collect();
        assert_eq!(
            offered,
            [
                "spotify",
                "my-radio",
                "soundcloud",
                "youtube-music",
                "apple-music",
                "deezer",
                "tidal"
            ]
        );
        store.set(&settings).unwrap();
        assert_eq!(store.get::<SongSettings>(), settings);
    }

    #[test]
    fn an_update_brings_new_defaults_to_their_place() {
        // The order of a version that had neither TIDAL nor Spotify, moved by the user.
        let settings = SongSettings {
            provider_order: ["deezer", "mine", "youtube", "soundcloud"]
                .map(String::from)
                .to_vec(),
            switched: BTreeMap::from([("deezer".into(), false)]),
            providers: vec![MusicProvider {
                id: "mine".into(),
                ..mine("Mine")
            }],
            ..SongSettings::default()
        };
        assert_eq!(
            ids(&settings),
            [
                "spotify",
                "deezer",
                "tidal",
                "bandcamp",
                "amazon-music",
                "yandex-music",
                "genius",
                "mine",
                "youtube",
                "apple-music",
                "soundcloud",
                "youtube-music",
            ]
        );
        assert!(!find(&settings, "deezer").is_on);
        assert!(find(&settings, "spotify").is_on && !find(&settings, "tidal").is_on);
    }

    #[test]
    fn own_providers_are_added_and_changed() {
        let mut settings = SongSettings::default();
        let id = settings.put(mine("  My Radio! ")).unwrap();
        assert_eq!(id, "own-my-radio");
        let listed = settings.listed().pop().unwrap();
        assert_eq!(listed.provider.name, "My Radio!");
        assert_eq!((listed.origin, listed.is_on), (Origin::Own, true));

        let before = settings.clone();
        for (name, taken) in [("my radio!", "My Radio!"), ("SPOTIFY", "Spotify")] {
            let error = settings.put(mine(name)).unwrap_err();
            assert_eq!(error, ProviderError::NameTaken(taken.into()));
        }
        assert!(settings.put(MusicProvider::new("", "X", "x")).is_err());
        assert_eq!(settings, before);

        let mut changed = listed.provider;
        changed.name = "Another".into();
        assert_eq!(settings.put(changed).unwrap(), "own-my-radio");
        assert_eq!(settings.providers.len(), 1);
        assert_eq!(settings.put(mine("My radio")).unwrap(), "own-my-radio-2");
        assert_eq!(settings.put(mine("???")).unwrap(), "own-provider");
    }

    #[test]
    fn a_changed_built_in_provider_can_be_reset() {
        let mut settings = SongSettings::default();
        let original = find(&settings, "apple-music").provider;
        let mut changed = original.clone();
        changed.name = "Apple".into();
        settings.put(changed.clone()).unwrap();
        let listed = find(&settings, "apple-music");
        assert_eq!(listed.origin, Origin::Changed);
        assert_eq!(listed.provider.song_url, original.song_url);
        assert_eq!(ids(&settings), built_in_ids());
        assert!(settings.remove("apple-music").is_none());

        // Another site does not have the pages of the old one.
        changed.url = "https://example.com/{query}".into();
        settings.put(changed.clone()).unwrap();
        assert_eq!(find(&settings, "apple-music").provider.song_url, None);
        settings.reset("apple-music");
        assert_eq!(settings, SongSettings::default());

        // With the old address the pages are back, whoever types it.
        changed.name.clone_from(&original.name);
        settings.put(changed).unwrap();
        let mut again = find(&settings, "apple-music").provider;
        assert_eq!(again.song_url, None);
        again.url.clone_from(&original.url);
        settings.put(again).unwrap();
        assert_eq!(settings, SongSettings::default());

        // Changing it back by hand is the same.
        let mut changed = original.clone();
        changed.name = "Apple".into();
        settings.put(changed).unwrap();
        settings.put(original).unwrap();
        assert_eq!(settings, SongSettings::default());
        settings.put(mine("Mine")).unwrap();
        settings.reset("own-mine");
        assert_eq!(settings.providers.len(), 1);
    }

    #[test]
    fn the_built_in_providers_are_reset_together_and_own_ones_stay() {
        let mut settings = SongSettings::default();
        assert!(!settings.is_built_in_changed());
        let first = settings.put(mine("First")).unwrap();
        let second = settings.put(mine("Second")).unwrap();
        // Own ones at the end are no change.
        assert!(!settings.is_built_in_changed());
        settings.move_to(&second, 0);
        assert!(settings.is_built_in_changed());
        settings.switch(&first, false);
        settings.switch("tidal", true);
        settings.switch("spotify", false);
        assert!(settings.make_default("deezer"));
        let mut changed = find(&settings, "youtube").provider;
        changed.name = "Videos".into();
        settings.put(changed).unwrap();

        settings.reset_built_in();
        assert!(!settings.is_built_in_changed());
        let mut expected = built_in_ids();
        expected.extend([second, first.clone()]);
        assert_eq!(ids(&settings), expected);
        assert_eq!(find(&settings, "youtube").origin, Origin::BuiltIn);
        assert!(find(&settings, "spotify").is_on && !find(&settings, "tidal").is_on);
        assert!(!find(&settings, &first).is_on);
        assert_eq!(settings.default_provider, "deezer");
    }

    #[test]
    fn a_default_that_is_off_or_gone_has_a_stand_in() {
        let mut settings = SongSettings::default();
        let opens_in = |settings: &SongSettings| settings.opens_in().unwrap().id;
        assert_eq!(opens_in(&settings), "spotify");
        settings.move_to("youtube", 0);
        settings.switch("spotify", false);
        assert_eq!(opens_in(&settings), "youtube");
        settings.switch("spotify", true);
        assert_eq!(opens_in(&settings), "spotify");
        assert!(settings.make_default("tidal"));
        assert_eq!(opens_in(&settings), "tidal");
        settings.default_provider = "gone".into();
        assert_eq!(opens_in(&settings), "youtube");
        assert!(!settings.make_default("gone"));
        for id in built_in_ids() {
            settings.switch(&id, false);
        }
        assert!(settings.opens_in().is_none());
    }

    #[test]
    fn a_removed_provider_comes_back_as_it_was() {
        let mut settings = SongSettings::default();
        let id = settings.put(mine("Mine")).unwrap();
        settings.move_to(&id, 2);
        assert!(settings.make_default(&id));
        let before = settings.clone();
        let removed = settings.remove(&id).unwrap();
        assert!(settings.remove(&id).is_none());
        assert_eq!(settings.default_provider, "spotify");
        assert!(settings.providers.is_empty() && !settings.provider_order.contains(&id));
        settings.restore(removed.clone());
        assert_eq!(settings, before);

        // One of the same name took its place.
        settings.remove(&id).unwrap();
        settings.put(mine("Mine")).unwrap();
        assert_eq!(settings.restore(removed), "own-mine-2");
        assert_eq!(settings.providers.len(), 2);
    }

    #[test]
    fn a_new_provider_does_not_take_over_what_another_left() {
        let mut settings = SongSettings {
            default_provider: "own-mine".into(),
            provider_order: vec!["own-mine".into(), "spotify".into()],
            switched: BTreeMap::from([("own-mine".into(), false)]),
            ..SongSettings::default()
        };
        settings.put(mine("Mine")).unwrap();
        assert!(find(&settings, "own-mine").is_on);
        assert_eq!(ids(&settings).last().unwrap(), "own-mine");
        assert_eq!(settings.opens_in().unwrap().id, "spotify");
    }

    #[test]
    fn a_copy_is_below_the_original() {
        let mut settings = SongSettings::default();
        assert_eq!(
            settings.duplicate("apple-music").unwrap(),
            "own-apple-music-copy"
        );
        let second = settings.duplicate("apple-music").unwrap();
        let copy = find(&settings, &second);
        assert_eq!(copy.provider.name, "Apple Music copy 2");
        assert!(copy.origin == Origin::Own && copy.provider.song_url.is_none());
        assert_eq!(
            ids(&settings)[4..7],
            [
                "apple-music",
                "own-apple-music-copy-2",
                "own-apple-music-copy"
            ]
        );
        assert!(settings.duplicate("gone").is_none());
    }

    #[test]
    fn entries_written_by_hand_are_all_shown() {
        let with_id = |id: &str, name: &str| MusicProvider {
            id: id.into(),
            ..mine(name)
        };
        let mut settings = SongSettings {
            providers: vec![
                with_id("", "A"),
                with_id("a", "B"),
                with_id("a", "C"),
                with_id("spotify", "Mine"),
                with_id("spotify", "Other"),
                MusicProvider::new("broken", "Broken", "nothing"),
            ],
            ..SongSettings::default()
        };
        let own: Vec<_> = settings.listed().split_off(11);
        let own: Vec<_> = own.iter().map(|l| l.provider.id.as_str()).collect();
        assert_eq!(own, ["own-a", "a", "own-c", "own-other", "broken"]);
        assert_eq!(find(&settings, "spotify").origin, Origin::Changed);

        let broken = find(&settings, "broken");
        assert_eq!(broken.problem, Some(ProviderError::NoPlaceholder));
        assert!(broken.is_on && !broken.is_usable());
        assert!(settings.offered().iter().all(|p| p.id != "broken"));
        assert!(!settings.make_default("broken"));

        settings.remove("own-c").unwrap();
        assert_eq!(settings.providers.len(), 5);
        assert_eq!(settings.providers[0].id, "own-a");
    }

    #[test]
    fn every_setting_can_be_found_and_set_but_not_the_answer_to_the_question() {
        let store = SettingsStore::in_memory();
        let mut settings = SongSettings {
            accepted: Some(1),
            source: "mic".into(),
            ..SongSettings::default()
        };
        settings.put(mine("Mine")).unwrap();
        settings.switch("youtube", false);
        store.set(&settings).unwrap();
        register(&store, &[("mic".into(), "Microphone".into())]);
        assert_eq!(store.get::<SongSettings>(), settings);

        let table = toml::Table::try_from(&settings).unwrap();
        let described = store.all_descriptors();
        for key in table.keys() {
            if ["provider_order", "switched"].contains(&key.as_str()) {
                continue;
            }
            let id = format!("songs.{key}");
            assert!(described.iter().any(|d| d.id == id), "{key}");
            if key != "accepted" {
                let value = store.get_value(&id).unwrap();
                store.set_value(&id, value).unwrap();
            }
        }
        store
            .set_value("songs.default_provider", "own-mine")
            .unwrap();
        for off in ["youtube", "gone"] {
            assert!(store.set_value("songs.default_provider", off).is_err());
        }

        store.reset_value("songs.accepted").unwrap();
        for yes in [
            Value::Integer(1),
            Value::Boolean(true),
            Value::Array(vec![]),
        ] {
            assert!(store.set_value("songs.accepted", yes).is_err());
        }
        assert!(!store.get::<SongSettings>().is_accepted(1));
    }

    #[test]
    fn a_new_text_asks_again() {
        let mut settings = SongSettings::default();
        assert!(!settings.is_accepted(1));
        settings.answer(1, true);
        assert!(settings.is_accepted(1) && !settings.is_accepted(2));
        settings.answer(1, false);
        assert!(!settings.is_accepted(1) && settings.is_declined(1));
        assert!(!settings.is_declined(2));
        settings.answer(2, true);
        assert!(settings.is_accepted(2) && !settings.is_declined(2));
    }
}
