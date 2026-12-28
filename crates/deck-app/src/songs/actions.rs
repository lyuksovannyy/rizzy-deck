//! What can be done with a song, or when there is none. The buttons, the menu and the keys all take it from
//! here.

use crate::builtin_keys::{self, BuiltinKey};
use crate::services::SongState;
use deck_songs::{RecognizeError, ServiceError, SongSettings, SoundError};
use gpui_kit::SharedString;

/// Something to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Act {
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
    /// Opens the system's settings where the permission is given.
    Permission,
    /// Opens the page Diagnostics.
    Diagnostics,
}

/// An action as it is shown.
#[derive(Debug, Clone)]
pub(super) struct Item {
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
pub(super) fn items(state: &SongState, settings: &SongSettings) -> Vec<Item> {
    match state {
        SongState::Found(_) => for_song(settings),
        SongState::NotFound => vec![item(Act::ListenAgain, "Listen Again", FIRST)],
        SongState::Failed {
            error,
            can_try_again,
        } => for_error(error, *can_try_again),
        SongState::Idle | SongState::Question | SongState::Running(_) => Vec::new(),
    }
}

fn for_song(settings: &SongSettings) -> Vec<Item> {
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
    items.push(Item {
        starts_group: true,
        ..item(Act::ListenAgain, "Listen Again", AGAIN)
    });
    items.push(item(Act::Providers, "Music Providers\u{2026}", None));
    items
}

fn for_error(error: &RecognizeError, can_try_again: bool) -> Vec<Item> {
    let again = |key| item(Act::ListenAgain, "Listen Again", key);
    match error {
        _ if can_try_again => vec![item(Act::TryAgain, "Try Again", FIRST), again(AGAIN)],
        RecognizeError::Sound(SoundError::NoPermission(_)) => vec![
            item(Act::Permission, "Open System Settings", FIRST),
            again(AGAIN),
        ],
        // Another request would come to the same.
        RecognizeError::Service(ServiceError::Refused { .. } | ServiceError::Changed(_)) => {
            vec![item(Act::Diagnostics, "Open Diagnostics", FIRST)]
        }
        RecognizeError::RateLimited { .. } | RecognizeError::OwnLimit { .. } => Vec::new(),
        _ => vec![again(FIRST)],
    }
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
    fn an_error_offers_only_what_can_help() {
        let settings = SongSettings::default();
        let of = |state| titles(&state, &settings);
        assert_eq!(
            of(failed(ServiceError::Timeout, true)),
            ["Try Again", "Listen Again"]
        );
        assert_eq!(of(failed(RecognizeError::Silent, false)), ["Listen Again"]);
        let denied = SoundError::NoPermission("no".into());
        assert_eq!(
            of(failed(denied, false)),
            ["Open System Settings", "Listen Again"]
        );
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
