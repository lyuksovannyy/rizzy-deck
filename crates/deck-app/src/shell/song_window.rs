//! The window in which a song is recognized. It is a small bar while it listens, and grows into a card with
//! the result; [`SongView`] does that.
//!
//! Unlike the other popups it stays when the user clicks elsewhere or another window gets the focus, and it
//! stays above the other windows. It goes with Escape, its close button, an action that leads elsewhere, "Stop
//! Listening", or when the whole application hides its windows. Only if it is gone while the recognition goes
//! on does the result come as a notification.
//!
//! **The keyboard**: it gets it once, when the user opens it, so that Escape and the keys of the result work
//! at once, as in the other popups. A click elsewhere takes it away, and the window never takes it back by
//! itself, not even with a result: only a click on it or the command does that. Escape is for it only while it
//! has the keyboard. There is no global shortcut for that, as it would take the key from the program that the
//! user is in.
//!
//! | System | Above the other windows |
//! |---|---|
//! | Wayland with layers (KDE Plasma, Hyprland, Sway, COSMIC) | yes, on the overlay layer, full screen windows included |
//! | Wayland without (GNOME) | **no**: a normal window, which stays open but can get behind others. Wayland has no way to ask for more |
//! | X11 | as the window manager likes: it is asked with `_NET_WM_STATE_ABOVE`. Not run yet |
//! | Windows | yes, a topmost window. A game in exclusive full screen covers it. Not run yet |
//! | macOS | yes, a panel on the level of popups, on every space. Not run yet |
//!
//! It is moved with the mouse or with Alt and the arrow keys, and opens where it was the last time on that screen.
//! How that is done on each system is in `songs::place`.

use super::overlay::stack::Kind;
use super::palette_window::{self, Popup};
use super::{Shell, Slot};
use crate::bridge;
use crate::services::{Services, SongNews, SongState};
use crate::songs::{self, SongEvent, SongPlace, SongView};
use gpui_kit::base::Root;
use gpui_kit::*;

pub(super) const POPUP: Popup = Popup {
    kind: Kind::Songs,
    name: "the song window",
    title: "Rizzy Deck song recognition",
    size: songs::CARD,
    slot: |shell| &mut shell.songs,
    build,
    grows: Some(songs::CARD),
    moves: Some(put_on_layer),
};

/// See [`Popup::moves`].
fn put_on_layer(root: &Root, window: &Window, cx: &mut App) {
    if let Ok(view) = root.view().clone().downcast::<SongView>() {
        view.update(cx, |view, cx| view.put_on_layer(root, window, cx));
    }
}

/// Opens the window unless it is open. It shows whatever is going on.
pub fn show_songs(cx: &mut App) {
    let size = songs::size_for(&Services::global(cx).songs.state());
    palette_window::show_popup(Popup { size, ..POPUP }, cx);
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
    view.update(cx, |view, cx| {
        view.focus(window, cx);
        view.open_in_place(window, cx);
    });
    if *view.read(cx).state() == SongState::Idle {
        // Given up while it was opening, and it goes as soon as it is there.
        cx.defer(hide);
    }
    cx.new(|cx| Root::new(view, window, cx))
}
