//! What can be done with a song, or when there is none. The buttons, the menu and the keys all take it from
//! here.

use crate::builtin_keys::{self, BuiltinKey};
use crate::services::SongState;
use crate::services::{Services, songs};
use crate::ui::{keyed_danger, keyed_item};
use deck_core::platform::Platform;
use deck_songs::{Access, RecognizeError, ServiceError, Song, SongSettings, SoundError};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{App, AppContext as _, ClipboardItem, SharedString, Task};

/// Something to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Act {
    /// Opens the song at the provider with this id.
    OpenIn(String),
    /// Copies "Artist - Title".
    CopyName,
    /// Copies the address of the song at the provider that songs open in.
    CopyLink,
    /// Recognizes a song from the same source again.
    ListenAgain,
    /// Sends the same fingerprint once more.
    TryAgain,
    /// Opens the settings at the music providers.
    Providers,
    /// Opens the system's settings where this is allowed.
    Permission(Access),
    /// Opens the page Diagnostics.
    Diagnostics,
    /// Removes the song from the history. Only its entry there has this.
    Remove,
}

/// An action as it is shown.
#[derive(Debug, Clone)]
pub(crate) struct Item {
    pub act: Act,
    pub title: SharedString,
    pub key: Option<&'static BuiltinKey>,
    /// Whether a line sets it apart from the one before.
    pub starts_group: bool,
}

fn item(act: Act, title: impl Into<SharedString>, key: Option<&'static BuiltinKey>) -> Item {
    Item {
        act,
        title: title.into(),
        key,
        starts_group: false,
    }
}

const FIRST: Option<&BuiltinKey> = Some(&builtin_keys::OPEN_SONG);
const AGAIN: Option<&BuiltinKey> = Some(&builtin_keys::LISTEN_AGAIN);

/// What can be done now. The first is what Enter does, if it has that key.
pub(crate) fn items(state: &SongState, settings: &SongSettings) -> Vec<Item> {
    match state {
        SongState::Found(_) => for_song(settings),
        SongState::NotFound => vec![item(Act::ListenAgain, "Listen Again", FIRST)],
        SongState::Failed {
            error,
            can_try_again,
        } => for_error(error, *can_try_again, Platform::current()),
        SongState::Idle | SongState::Question | SongState::Running(_) => Vec::new(),
    }
}

/// What can be done with an entry of the history. The first is what Enter does, if it has that key.
pub(crate) fn of_entry(settings: &SongSettings) -> Vec<Item> {
    let mut items = with_song(settings);
    items.push(Item {
        starts_group: true,
        ..item(Act::Providers, "Music Providers\u{2026}", None)
    });
    let key = Some(&builtin_keys::REMOVE_SONG);
    items.push(Item {
        starts_group: true,
        ..item(Act::Remove, "Remove", key)
    });
    items
}

fn for_song(settings: &SongSettings) -> Vec<Item> {
    let mut items = with_song(settings);
    items.push(Item {
        starts_group: true,
        ..item(Act::ListenAgain, "Listen Again", AGAIN)
    });
    items.push(item(Act::Providers, "Music Providers\u{2026}", None));
    items
}

/// What can be done with any song.
fn with_song(settings: &SongSettings) -> Vec<Item> {
    let mut items = Vec::new();
    let default = settings.opens_in();
    if let Some(default) = &default {
        let title = format!("Open in {}", default.name);
        items.push(item(Act::OpenIn(default.id.clone()), title, FIRST));
    }
    let others = settings.offered().into_iter();
    let others = others.filter(|it| default.as_ref().is_none_or(|default| default.id != it.id));
    items.extend(others.map(|provider| {
        let title = format!("Open in {}", provider.name);
        item(Act::OpenIn(provider.id), title, None)
    }));
    let copy = item(
        Act::CopyName,
        "Copy Artist and Title",
        Some(&builtin_keys::COPY_SONG),
    );
    items.push(Item {
        starts_group: !items.is_empty(),
        ..copy
    });
    if default.is_some() {
        let key = Some(&builtin_keys::COPY_SONG_LINK);
        items.push(item(Act::CopyLink, "Copy Link", key));
    }
    items
}

fn for_error(error: &RecognizeError, can_try_again: bool, system: Platform) -> Vec<Item> {
    let again = |key| item(Act::ListenAgain, "Listen Again", key);
    match error {
        _ if can_try_again => vec![item(Act::TryAgain, "Try Again", FIRST), again(AGAIN)],
        // Elsewhere there is no page for it, and the error says what to do.
        RecognizeError::Sound(SoundError::NoPermission(access, _)) if system == Platform::MacOs => {
            vec![
                item(Act::Permission(*access), "Open System Settings", FIRST),
                again(AGAIN),
            ]
        }
        // Another request would come to the same.
        RecognizeError::Service(ServiceError::Refused { .. } | ServiceError::Changed(_)) => {
            vec![item(Act::Diagnostics, "Open Diagnostics", FIRST)]
        }
        RecognizeError::RateLimited { .. } | RecognizeError::OwnLimit { .. } => Vec::new(),
        _ => vec![again(FIRST)],
    }
}

/// The actions as a menu. `entry` lets an item of it do something.
pub(crate) fn menu(
    items: Vec<Item>,
    menu: PopupMenu,
    cx: &App,
    entry: impl Fn(PopupMenuItem, Act) -> PopupMenuItem,
) -> PopupMenu {
    items.into_iter().fold(menu, |menu, item| {
        let keys = item.key.and_then(|key| key.shown(cx));
        let shown = match item.act {
            Act::Remove => keyed_danger(item.title, keys),
            _ => keyed_item(item.title, keys),
        };
        let menu = match item.starts_group {
            true => menu.separator(),
            false => menu,
        };
        menu.item(entry(shown, item.act))
    })
}

/// Copies "Artist - Title", or the address at the provider that songs open in. It says what was copied;
/// `None` if there is nothing to copy.
pub(crate) fn copy(song: &Song, act: &Act, cx: &mut App) -> Option<String> {
    let (text, said) = match act {
        Act::CopyName => (song.label(), "Copied artist and title".to_owned()),
        Act::CopyLink => {
            let settings: SongSettings = Services::global(cx).settings.get();
            let provider = settings.opens_in()?;
            let said = format!("Copied the link to {}", provider.name);
            (provider.link(song), said)
        }
        _ => return None,
    };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    Some(said)
}

/// Opens a song at a provider, unless that is gone or off. The reason of an error does not name the song.
pub(crate) fn open(song: &Song, provider: &str, cx: &App) -> Option<Task<Result<(), String>>> {
    let services = Services::global(cx);
    let settings: SongSettings = services.settings.get();
    let mut offered = settings.offered().into_iter();
    let url = offered.find(|it| it.id == provider)?.link(song);
    let finder = services.finder.clone();
    Some(cx.background_spawn(async move { songs::open(&finder, url) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::SystemTime;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn titles(state: &SongState, settings: &SongSettings) -> Vec<String> {
        let items = items(state, settings).into_iter();
        items.map(|item| item.title.to_string()).collect()
    }

    fn failed(error: impl Into<RecognizeError>, can_try_again: bool) -> SongState {
        SongState::Failed {
            error: error.into(),
            can_try_again,
        }
    }

    #[test]
    fn a_song_opens_in_the_default_provider_first() {
        let found = SongState::Found(Arc::new(deck_songs::fake::song()));
        let mut settings = SongSettings::default();
        settings.make_default("deezer");
        settings.switch("youtube", false);
        assert_eq!(
            titles(&found, &settings),
            [
                "Open in Deezer",
                "Open in Spotify",
                "Open in SoundCloud",
                "Open in YouTube Music",
                "Open in Apple Music",
                "Copy Artist and Title",
                "Copy Link",
                "Listen Again",
                "Music Providers\u{2026}",
            ]
        );
        for listed in settings.listed() {
            settings.switch(&listed.provider.id, false);
        }
        assert_eq!(
            titles(&found, &settings),
            [
                "Copy Artist and Title",
                "Listen Again",
                "Music Providers\u{2026}"
            ]
        );
    }

    #[test]
    fn an_entry_of_the_history_has_the_same_and_can_be_removed() {
        let settings = SongSettings::default();
        let found = SongState::Found(Arc::new(deck_songs::fake::song()));
        let mut expected = titles(&found, &settings);
        expected.retain(|title| title != "Listen Again");
        expected.push("Remove".into());
        let entry = of_entry(&settings).into_iter();
        let entry: Vec<_> = entry.map(|item| item.title.to_string()).collect();
        assert_eq!(entry, expected);
    }

    #[test]
    fn an_error_offers_only_what_can_help() {
        let settings = SongSettings::default();
        let of = |state| titles(&state, &settings);
        assert_eq!(
            of(failed(ServiceError::Timeout, true)),
            ["Try Again", "Listen Again"]
        );
        assert_eq!(of(failed(RecognizeError::Silent, false)), ["Listen Again"]);
        for access in [Access::Input, Access::OtherApps] {
            let denied = SoundError::NoPermission(access, "no".into()).into();
            let acts = |system| {
                let items = for_error(&denied, false, system).into_iter();
                items.map(|item| item.act).collect::<Vec<_>>()
            };
            let settings = Act::Permission(access);
            assert_eq!(acts(Platform::MacOs), [settings, Act::ListenAgain]);
            // Only macOS has such a page.
            for system in [Platform::Linux, Platform::Windows] {
                assert_eq!(acts(system), [Act::ListenAgain]);
            }
        }
        assert_eq!(
            of(failed(ServiceError::Changed("x".into()), false)),
            ["Open Diagnostics"]
        );
        let until = SystemTime::now();
        assert!(of(failed(RecognizeError::OwnLimit { until }, false)).is_empty());
        assert_eq!(of(SongState::NotFound), ["Listen Again"]);
        assert!(of(SongState::Question).is_empty());
    }
}
