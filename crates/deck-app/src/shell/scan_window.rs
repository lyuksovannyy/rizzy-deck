//! The window with what was read on the screen: the same kind of window as the one of the palette, and it
//! goes the same way, with Escape or when it loses the focus.
//!
//! A text is saved from here, as no file dialog can be open together with a window that closes when it loses
//! the focus. The window closes for the dialog, and comes back if nothing was saved.

use super::overlay::stack::Kind;
use super::palette_window::{self, Popup};
use super::{Shell, Slot};
use crate::scan::{ScanEvent, ScanView, Session};
use crate::services::{Services, sentence};
use gpui_kit::base::Root;
use gpui_kit::*;

/// The size, in design pixels.
const SIZE: (f32, f32) = (640.0, 440.0);

pub(super) const POPUP: Popup = Popup {
    kind: Kind::Scan,
    name: "the scan result",
    title: "Rizzy Deck scan result",
    size: SIZE,
    slot: |shell| &mut shell.scan,
    build,
    grows: None,
    moves: None,
};

/// What waits for the window that is opening.
pub(super) struct Waiting {
    session: Session,
    problem: Option<String>,
}

/// Shows what was read in a picture, or reads it first. It takes the place of an earlier result.
pub fn show_scan(session: Session, cx: &mut App) {
    show(session, None, cx);
}

fn show(session: Session, problem: Option<String>, cx: &mut App) {
    hide(cx);
    cx.global_mut::<Shell>().session = Some(Waiting { session, problem });
    palette_window::show_popup(POPUP, cx);
}

/// Closes the window if it is open, and forgets what was read.
pub(super) fn hide(cx: &mut App) {
    cx.global_mut::<Shell>().session = None;
    palette_window::hide_popup(POPUP, cx);
}

/// Asks for a file and writes what was read into it.
fn save(session: Session, cx: &mut App) {
    let Some((name, contents)) = session.file(cx) else {
        return;
    };
    hide(cx);
    let services = Services::global(cx).clone();
    let folder = std::env::home_dir().unwrap_or_default();
    let answer = cx.prompt_for_new_path(&folder, Some(name));
    let write = async move |cx: &mut AsyncApp| {
        let problem = match answer.await {
            Ok(Ok(Some(file))) => {
                let write = move || deck_core::fs::write_atomic(&file, contents);
                match cx.background_spawn(async move { write() }).await {
                    Ok(()) => return services.notify.success("The file is saved", ""),
                    Err(error) => Some(format!("Not saved: {}", sentence(&error.to_string()))),
                }
            }
            Ok(Err(error)) => {
                log::warn!("no file dialog: {error}");
                Some("The file dialog could not be opened.".to_owned())
            }
            // Cancelled.
            Ok(Ok(None)) | Err(_) => None,
        };
        cx.update(|cx| {
            // The user may have scanned something else meanwhile.
            let shell = cx.global::<Shell>();
            if matches!(shell.scan, Slot::Closed) && shell.area.is_none() {
                show(session, problem, cx);
            }
        });
    };
    super::spawn_unseen(write, cx);
}

fn build(window: &mut Window, cx: &mut App) -> Entity<Root> {
    let waiting = cx.global_mut::<Shell>().session.take();
    let Some(Waiting { session, problem }) = waiting else {
        // Closed while it was opening, and it goes as soon as it is there.
        let empty = cx.new(|_| Empty);
        return cx.new(|cx| Root::new(empty, window, cx));
    };
    let view = cx.new(|cx| ScanView::new(session, window, cx));
    cx.subscribe(&view, |view, event, cx| match event {
        ScanEvent::Dismiss => hide(cx),
        ScanEvent::Save => {
            let session = view.read(cx).session().clone();
            save(session, cx);
        }
    })
    .detach();
    view.update(cx, |view, cx| {
        if let Some(problem) = problem {
            view.set_problem(problem, cx);
        }
        view.focus(window, cx);
    });
    cx.new(|cx| Root::new(view, window, cx))
}
