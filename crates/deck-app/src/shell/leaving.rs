//! What is asked before the main window closes and before the application ends: what becomes of changes that are not
//! saved, and of what is still being saved.

use super::main_window::{self, MainWindow};
use super::{Shell, Slot};
use crate::services::{ExportId, ExportState, Services};
use crate::ui::{Act, Left, choose};
use gpui_kit::base::Root;
use gpui_kit::{App, Entity, Window};
use std::rc::Rc;
use std::time::Duration;

/// How long a window that is wanted for a question may take to open.
const OPEN_LIMIT: Duration = Duration::from_secs(5);

/// Asks about everything on the pages of this window that is not saved, and goes on with `then` unless the user
/// stays.
pub(super) fn ask(
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(Left, &mut Window, &mut App) + 'static,
) {
    ask_about(Left::Discarded, Rc::new(then), window, cx);
}

type Then = Rc<dyn Fn(Left, &mut Window, &mut App)>;

fn ask_about(before: Left, then: Then, window: &mut Window, cx: &mut App) {
    let main = window.root::<Root>().flatten();
    let main = main.and_then(|root| root.read(cx).view().clone().downcast::<MainWindow>().ok());
    let Some(main) = main else {
        return then(before, window, cx);
    };
    let Some((page, unsaved)) = main.update(cx, |main, cx| main.unsaved(cx)) else {
        return then(before, window, cx);
    };
    show(&main, page, window, cx);
    unsaved.ask(window, cx, move |left, window, cx| {
        let left = match before {
            Left::Saving => before,
            Left::Discarded => left,
        };
        // Another page may have something, too.
        ask_about(left, then.clone(), window, cx);
    });
}

/// Shows what the question is about.
fn show(main: &Entity<MainWindow>, page: &'static str, window: &mut Window, cx: &mut App) {
    if cx.global::<Shell>().page != page
        && let Some(page) = crate::pages::find(page)
    {
        main.update(cx, |main, cx| main.open(page, window, cx));
    }
}

/// Ends the application with `how`, after asking what there is to ask.
pub(super) fn quit(cx: &mut App, how: fn(&mut App)) {
    let is_open = matches!(cx.global::<Shell>().main, Slot::Open(_));
    // What is not saved is on the pages of the window, so without it there is only what is being saved.
    if !is_open && !Services::global(cx).exports.is_busy() {
        return how(cx);
    }
    show_main(cx);
    cx.spawn(async move |cx| {
        let step = Duration::from_millis(20);
        let mut waited = Duration::ZERO;
        loop {
            let window = cx.update(|cx| match cx.global::<Shell>().main {
                Slot::Open(window) => Some(window),
                _ => None,
            });
            if let Some(window) = window {
                let asked = window.update(cx, |_, window, cx| {
                    // Not while the root is being updated, as the pages are asked through it.
                    window.defer(cx, move |window, cx| {
                        ask(window, cx, move |left, window, cx| {
                            finish_saving(left, window, cx, how);
                        });
                    });
                });
                if asked.is_ok() {
                    return;
                }
            }
            if waited >= OPEN_LIMIT {
                // Nobody can be asked. What is being saved is given up without a trace.
                cx.update(how);
                return;
            }
            cx.background_executor().timer(step).await;
            waited += step;
        }
    })
    .detach();
}

/// Opens the main window, for which the viewer alone is not enough.
fn show_main(cx: &mut App) {
    super::start_deck(cx);
    main_window::show(cx);
}

/// Goes on with `how` at once if nothing is being saved. Otherwise it waits for that where the user has just wanted
/// it, or asks.
pub(super) fn finish_saving(left: Left, window: &mut Window, cx: &mut App, how: fn(&mut App)) {
    let exports = Services::global(cx).exports.clone();
    let open = exports.list().into_iter();
    let open: Vec<_> = open.filter(|export| !export.state.is_over()).collect();
    // It closes the window, which cannot be done from inside of it.
    let quit = move |cx: &mut App| cx.defer(how);
    let Some(first) = open.first() else {
        return quit(cx);
    };
    // There may be something new once it is saved.
    let wait = move |cx: &mut App| when_saved(cx, move |cx| self::quit(cx, how));
    if left == Left::Saving {
        return wait(cx);
    }
    let what = match open.len() {
        1 => format!("\u{201c}{}\u{201d} is not finished.", first.title),
        n => format!("{n} saves are not finished."),
    };
    let text = format!(
        "{what} If you quit now, nothing of it is kept. Your recordings stay as they are.",
    );
    let quit_now: Act = Rc::new(move |_, cx| quit(cx));
    let wait: Act = Rc::new(move |_, cx| wait(cx));
    choose(
        "Something is still being saved",
        text,
        ("Quit now".into(), quit_now),
        Some(("Quit when it is saved".into(), wait)),
        window,
        cx,
    );
}

/// Goes on with `then` as soon as everything is saved. If something is not, it stays, and the window shows why.
pub(super) fn when_saved(cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    let exports = Services::global(cx).exports.clone();
    let events = exports.events();
    let open = exports.list().into_iter();
    let mut open: Vec<ExportId> = open
        .filter(|export| !export.state.is_over())
        .map(|export| export.id)
        .collect();
    for id in &open {
        // The recording it may wait for ends with the application.
        exports.start_now(*id);
    }
    let waiting = cx.spawn(async move |cx| {
        while !open.is_empty() {
            let Ok(export) = events.recv_async().await else {
                return;
            };
            if !open.contains(&export.id) || !export.state.is_over() {
                continue;
            }
            let is_done = match export.state {
                ExportState::Saved(_) => true,
                // The deck does not start to show that.
                ExportState::Cancelled => cx.update(|cx| super::is_viewer_alone(cx)),
                _ => false,
            };
            if !is_done {
                cx.update(show_main);
                return;
            }
            open.retain(|id| *id != export.id);
        }
        cx.update(then);
    });
    cx.global_mut::<Shell>().quits = Some(waiting);
}
