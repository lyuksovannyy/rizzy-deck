//! Recognizing a song: from the command to the result.
//!
//! [`begin`] carries out the commands. The window ([`SongView`]) asks whether songs may be recognized,
//! shows that it listens, and then the song with what can be done with it. It stays until the user closes it.
//! After that, or without one, the result comes as a notification ([`ended`]).
//!
//! While the page Songs is in front, it shows all of that itself, with the same view ([`SongPlace::Page`]).
//!
//! [`crate::services::Songs`] does the work, and says what is true of the user's privacy.

pub(crate) mod actions;
mod morph;
mod moving;
mod place;
mod render;
mod source;
mod view;

pub(crate) use source::{SourceButton, SourceChosen};
pub use view::{SongEvent, SongPlace, SongView};

use crate::services::{Began, Level, Notice, Services, SongJob, SongState, sentence};
use crate::shell;
use deck_math::{Clock as _, SystemClock};
use deck_songs::{RecognizeError, Song};
use gpui_kit::{App, EntityId, Global};
use std::time::{SystemTime, UNIX_EPOCH};

/// The size of the window while it listens, in design pixels.
const BAR: (f32, f32) = (440.0, 126.0);
/// The size with anything else in it.
pub(crate) const CARD: (f32, f32) = (520.0, 344.0);

/// The size of a window that opens with this.
pub(crate) fn size_for(state: &SongState) -> (f32, f32) {
    match state {
        SongState::Running(_) => BAR,
        _ => CARD,
    }
}

/// What the page Songs shows, for [`is_watched`].
#[derive(Clone, Copy, Default)]
struct OnPage {
    /// Which page said it: the one of a window that is closed goes after the next one has come.
    page: Option<EntityId>,
    is_shown: bool,
    /// Whether its window has the keyboard.
    is_active: bool,
}

impl Global for OnPage {}

/// The page says whether it is on the screen, and whether its window has the keyboard.
pub(crate) fn on_page(page: EntityId, is_shown: bool, is_active: bool, cx: &mut App) {
    let other = cx.try_global::<OnPage>().and_then(|last| last.page);
    if !is_shown && other != Some(page) {
        return;
    }
    cx.set_global(OnPage {
        page: Some(page),
        is_shown,
        is_active,
    });
}

/// Whether the user is on the page Songs, which shows everything itself.
pub(crate) fn is_page_in_front(cx: &App) -> bool {
    let page = cx.try_global::<OnPage>().copied().unwrap_or_default();
    page.is_shown && page.is_active
}

/// Whether what is going on is on the screen, so that a notification is not needed. The window is above all
/// others, also while the user is in another one.
pub(crate) fn is_watched(cx: &App) -> bool {
    shell::shows_songs(cx) || is_page_in_front(cx)
}

/// Notices about songs take the place of each other.
pub(crate) const TAG: &str = "song";
const NOT_FOUND: &str = "Shazam did not find this song. Try a part with less talking.";
const NOT_FOUND_TITLE: &str = "No song found";
const FAILED_TITLE: &str = "The song was not recognized";

/// Recognizes a song, asks whether that is allowed, or ends it, as the command wants it.
pub(crate) fn begin(job: SongJob, cx: &mut App) {
    let services = Services::global(cx).clone();
    let songs = &services.songs;
    let tell = |title: &str, body: &str| {
        let notice = Notice::new(Level::Info, title, body);
        services.notify.show(notice.with_tag(TAG));
    };
    if job.is_quiet && songs.is_running() {
        songs.cancel();
        if !is_watched(cx) {
            tell("Stopped listening", "");
        }
        return;
    }
    match songs.recognize(job) {
        Began::Show if is_page_in_front(cx) => {}
        Began::Show => shell::show_songs(cx),
        Began::Quietly => {}
        Began::Declined => tell(
            "Recognizing songs is not allowed",
            "You said no to it. Allow it in Settings > Songs, or run \"Recognize Song\" to be asked \
             again.",
        ),
    }
}

/// Tells the user how a recognition ended that nobody was looking at.
pub(crate) fn ended(turn: u64, state: &SongState, cx: &App) {
    let services = Services::global(cx);
    let notice = match state {
        SongState::Found(song) => {
            let about = match about(song) {
                about if about.is_empty() => song.artist.clone(),
                about => format!("{}\n{about}", song.artist),
            };
            Notice::private(Level::Success, TAG, song.title.clone(), about)
        }
        SongState::NotFound => Notice::new(Level::Info, NOT_FOUND_TITLE, NOT_FOUND).with_tag(TAG),
        SongState::Failed { error, .. } => {
            Notice::new(Level::Warning, FAILED_TITLE, why(error)).with_tag(TAG)
        }
        _ => return,
    };
    services.notify.show(notice);
    // On the page it stays, for when the user comes back to that window.
    if !cx.try_global::<OnPage>().is_some_and(|page| page.is_shown) {
        services.songs.leave(turn);
    }
}

/// The album and the year, as far as they are known.
pub(crate) fn about(song: &Song) -> String {
    let parts = [song.album.as_deref(), song.year.as_deref()];
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    parts.join(" \u{b7} ")
}

/// An error as a sentence, and when it is worth another try.
fn why(error: &RecognizeError) -> String {
    let text = sentence(&error.to_string());
    match error {
        RecognizeError::RateLimited { until } | RecognizeError::OwnLimit { until } => {
            format!("{text} Try again after {}.", time_of(*until))
        }
        _ => text,
    }
}

/// The time of day, such as "14:32". It is a minute later than the last one that is too early.
fn time_of(until: SystemTime) -> String {
    let seconds = until.duration_since(UNIX_EPOCH).unwrap_or_default();
    let minutes = i64::try_from(seconds.as_secs().div_ceil(60)).unwrap_or_default();
    match SystemClock.local(minutes.saturating_mul(60)) {
        Some(local) => {
            let (hour, minute, _) = local.time();
            format!("{hour:02}:{minute:02}")
        }
        None => "a while".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_songs::{ServiceError, SoundError};
    use std::time::Duration;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn errors_say_what_to_do() {
        assert_eq!(
            why(&RecognizeError::Silent),
            "Nothing is playing. No request was sent."
        );
        let gone = SoundError::Gone("firefox is not playing now".into());
        assert_eq!(why(&gone.into()), "Firefox is not playing now.");
        assert_eq!(
            why(&ServiceError::Refused { status: 403 }.into()),
            "Shazam refused the request (403). Its unofficial interface may have changed."
        );
        let until = SystemTime::now() + Duration::from_secs(600);
        for (error, start) in [
            (
                RecognizeError::OwnLimit { until },
                "That was 30 requests in an hour. Try again after ",
            ),
            (
                RecognizeError::RateLimited { until },
                "Shazam takes no more requests from your network for now. Try again after ",
            ),
        ] {
            let text = why(&error);
            let time = text.strip_prefix(start).unwrap();
            assert!(time.len() == 6 && time.as_bytes()[2] == b':', "{text}");
        }
    }

    #[test]
    fn the_album_and_the_year_are_there_if_they_are_known() {
        let mut song = deck_songs::fake::song();
        assert_eq!(about(&song), "Paper Boats - Single \u{b7} 2026");
        song.album = None;
        assert_eq!(about(&song), "2026");
        song.year = None;
        assert_eq!(about(&song), "");
    }
}
