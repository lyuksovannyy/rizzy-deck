//! The window in which a song is recognized: the same kind of window as the one of the palette, and it goes
//! the same way, with Escape or when it loses the focus. The recognition goes on without it then, and the
//! result comes as a notification.

use super::palette_window::{self, Popup};
use super::{Shell, Slot};
use crate::bridge;
use crate::services::{Services, SongNews, SongState};
use crate::songs::{self, SongEvent, SongPlace, SongView};
use gpui_kit::base::Root;
use gpui_kit::*;

/// The size, in design pixels.
const SIZE: (f32, f32) = (520.0, 344.0);

pub(super) const POPUP: Popup = Popup {
    name: "the song window",
    title: "Rizzy Deck song recognition",
    size: SIZE,
    slot: |shell| &mut shell.songs,
    build,
};

/// Opens the window unless it is open. It shows whatever is going on.
pub fn show_songs(cx: &mut App) {
    palette_window::show_popup(POPUP, cx);
}

/// Closes the window if it is open.
pub(super) fn hide(cx: &mut App) {
    palette_window::hide_popup(POPUP, cx);
}

/// Whether the window is open or about to be.
pub fn shows_songs(cx: &App) -> bool {
    !matches!(cx.global::<Shell>().songs, Slot::Closed)
}

/// Tells of the recognitions that end while the window is closed.
pub(super) fn follow(cx: &App) {
    let news = Services::global(cx).songs.subscribe();
    bridge::deliver_to_app(news, cx, |news, cx| {
        for news in news {
            if let SongNews::Ended(turn, state) = news
                && !songs::is_watched(cx)
            {
                songs::ended(turn, &state, cx);
            }
        }
    })
    .detach();
}

fn build(window: &mut Window, cx: &mut App) -> Entity<Root> {
    let view = cx.new(|cx| SongView::new(SongPlace::Window, window, cx));
    cx.subscribe(&view, |_, event, cx| match event {
        SongEvent::Dismiss => hide(cx),
        // Only on the page.
        SongEvent::ListenAgain => {}
    })
    .detach();
    view.update(cx, |view, cx| view.focus(window, cx));
    if *view.read(cx).state() == SongState::Idle {
        // Given up while it was opening, and it goes as soon as it is there.
        cx.defer(hide);
    }
    cx.new(|cx| Root::new(view, window, cx))
}
