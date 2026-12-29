//! The windows of the viewer. Unlike the others there can be several: each request opens one, unless there is one
//! for the same file, which comes to the front.

use super::{APP_ID, Shell, Slot, overlay, palette_window};
use crate::app::BEGUN;
use crate::services::Services;
use crate::services::viewer::{Item, ViewJob, measure};
use crate::system::foreground;
use crate::theme;
use crate::viewer::{Act, ViewerEvent, ViewerView, bring_to_front};
use deck_media::folder;
use deck_recorder::takes::Halt;
use gpui_kit::base::Root;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use std::cmp::Ordering;
use std::time::{Duration, Instant};

/// The size without a picture, in design pixels.
const SIZE: (f32, f32) = (900.0, 640.0);
/// The size with the smallest picture, in pixels of the window. The menu of a picture fits into it.
const LEAST: Size<Pixels> = size(px(480.0), px(540.0));
/// The smallest that the user can make it, in design pixels.
const MIN_SIZE: (f32, f32) = (360.0, 260.0);
/// The most of the screen that a new window takes.
const SHARE: f32 = 0.8;
/// How long a window waits for the size of what it shows. Looking into a video may take longer.
const PATIENCE: Duration = Duration::from_millis(500);
/// How long after it was asked for a window may still get another size, as Wayland tells late how many pixels of the
/// screen one of the window has.
const SETTLES: Duration = Duration::from_secs(3);
/// The height of the title bar, in pixels of the window.
const TITLE: Pixels = px(34.0);

/// Windows starts a process for each of several files that are opened together. When one follows the last within this
/// time, it belongs to them.
const TOGETHER: Duration = Duration::from_millis(250);

/// Files that were opened one by one, but belong together.
struct Burst {
    /// The window that shows them.
    id: u64,
    items: Vec<Item>,
    last: Instant,
}

/// One of the windows.
pub(super) struct ViewerWindow {
    id: u64,
    window: Slot,
    /// What it was opened with.
    items: Vec<Item>,
}

/// The windows, and what is known of those that are gone.
#[derive(Default)]
pub(super) struct Viewers {
    windows: Vec<ViewerWindow>,
    /// How many there were.
    count: u64,
    /// The window that takes the next file if it comes at once.
    burst: Option<Burst>,
    /// The size that the user has given to one, for the next ones.
    size: Option<Size<Pixels>>,
    /// Whether the application ends with the last one, as the main window was closed.
    pub end_with_last: bool,
}

impl Viewers {
    /// Whether none is open or on its way.
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }
}

fn all(cx: &mut App) -> &mut Viewers {
    &mut cx.global_mut::<Shell>().viewers
}

/// Does something with the view in a window. `None` if the window is closing.
fn with_view<T>(
    window: WindowHandle<Root>,
    cx: &mut App,
    act: impl FnOnce(&mut ViewerView, &mut Window, &mut Context<ViewerView>) -> T,
) -> Option<T> {
    let done = window.update(cx, |root, window, cx| {
        let view = root.view().clone().downcast::<ViewerView>().ok()?;
        Some(view.update(cx, |view, cx| act(view, window, cx)))
    });
    done.ok().flatten()
}

/// Like [`show`], for a system that asks for each of several files alone: those that come together get one window. The
/// first one is shown at once.
pub(super) fn show_together(job: ViewJob, now: Instant, cx: &mut App) {
    let [item] = &job.items[..] else {
        return show(job, cx);
    };
    let item = item.clone();
    let viewers = all(cx);
    let burst = (viewers.burst.take())
        .filter(|burst| now.saturating_duration_since(burst.last) < TOGETHER)
        .filter(|burst| viewers.windows.iter().any(|viewer| viewer.id == burst.id));
    let Some(mut burst) = burst else {
        let before = viewers.count;
        show(job, cx);
        let viewers = all(cx);
        // Not if there was one with this file, as that has its folder.
        if viewers.count > before {
            viewers.burst = Some(Burst {
                id: viewers.count,
                items: vec![item],
                last: now,
            });
        }
        return;
    };
    burst.last = now;
    if !burst.items.contains(&item) {
        burst.items.push(item);
        // The processes come in any order.
        burst
            .items
            .sort_by(|a, b| match (a.source.file(), b.source.file()) {
                (Some(a), Some(b)) => folder::compare(a, b),
                _ => Ordering::Equal,
            });
        let items = burst.items.clone();
        let mut windows = viewers.windows.iter_mut();
        if let Some(viewer) = windows.find(|viewer| viewer.id == burst.id) {
            viewer.items = items.clone();
            // One that is still opening gets them then.
            if let Slot::Open(window) = viewer.window {
                with_view(window, cx, |view, _, cx| view.go_through(items, cx));
            }
        }
    }
    all(cx).burst = Some(burst);
}

/// Opens a window with these things, or brings the one to the front that has them.
pub(super) fn show(job: ViewJob, cx: &mut App) {
    let asked = Instant::now();
    overlay::window_opens(cx);
    foreground::claim();
    let ViewJob {
        items,
        edits,
        activation,
    } = job;
    let windows: Vec<_> = (cx.global::<Shell>().viewers.windows.iter())
        .map(|viewer| match viewer.window {
            Slot::Open(window) => Some(window),
            _ => None,
        })
        .collect();
    for (at, window) in windows.into_iter().enumerate() {
        let is_it = match window {
            Some(window) => {
                let found = with_view(window, cx, |view, window, cx| {
                    let is_it = view.is_showing(&items);
                    if is_it {
                        bring_to_front(window, activation.as_deref());
                        if edits {
                            view.edit_when_shown(window, cx);
                        }
                    }
                    is_it
                });
                found.unwrap_or(false)
            }
            // It is on its way, and comes to the front by itself.
            None => {
                (cx.global::<Shell>().viewers.windows.get(at)).is_some_and(|it| it.items == items)
            }
        };
        if is_it {
            cx.activate(true);
            return;
        }
    }
    let viewers = all(cx);
    viewers.count += 1;
    let id = viewers.count;
    let size = viewers.size;
    viewers.windows.push(ViewerWindow {
        id,
        window: Slot::Opening,
        items: items.clone(),
    });
    let first = items.first().map(|item| item.source.clone());
    cx.spawn(async move |cx| {
        let picture = match (size, first) {
            (None, Some(first)) => {
                let playback = cx.update(|cx| Services::global(cx).playback.clone());
                let halt = Halt::default();
                let late = halt.clone();
                let timer = cx.background_executor().timer(PATIENCE);
                let _late = cx.background_spawn(async move {
                    timer.await;
                    late.set();
                });
                cx.background_spawn(async move { measure(&first, &playback, &halt) })
                    .await
            }
            _ => None,
        };
        let first_items = items.clone();
        let opened = cx.update(|cx| {
            let first = First {
                size: size.unwrap_or_else(|| first_size(picture, 1.0, cx)),
                picture: picture.filter(|_| size.is_none()),
                asked,
            };
            open(id, items, edits, activation, first, cx)
        });
        let opened = opened.await;
        cx.update(|cx| {
            let mut windows = all(cx).windows.iter_mut();
            match (opened, windows.find(|viewer| viewer.id == id)) {
                (Ok(window), Some(viewer)) => {
                    viewer.window = Slot::Open(window);
                    if viewer.items != first_items {
                        let items = viewer.items.clone();
                        with_view(window, cx, |view, _, cx| view.go_through(items, cx));
                    }
                    cx.activate(true);
                }
                // Asked to hide while it was opening.
                (Ok(window), None) => palette_window::close(window, cx),
                (Err(error), _) => {
                    log::error!("the viewer did not open: {error:#}");
                    closed(id, cx);
                    super::end_if_unused(cx);
                }
            }
        });
    })
    .detach();
}

/// How a window begins.
#[derive(Clone, Copy)]
struct First {
    size: Size<Pixels>,
    /// The size of the picture that it is made for, unless the user has chosen the size of these windows.
    picture: Option<(u32, u32)>,
    /// When it was asked for.
    asked: Instant,
}

/// As large as the picture at full size, within limits. One pixel of the window has `scale` pixels of the screen, and of
/// the picture, in each direction.
fn first_size(picture: Option<(u32, u32)>, scale: f32, cx: &App) -> Size<Pixels> {
    let Some((width, height)) = picture else {
        return theme::window_size(SIZE, cx);
    };
    // Wayland does not say which one it will be, so it has to fit on each.
    let screens = match cx.primary_display() {
        Some(screen) => vec![screen],
        None => cx.displays(),
    };
    let screens = screens.into_iter().map(|it| it.visible_bounds().size);
    let screen = screens.reduce(|a, b| a.min(&b));
    let shadow = palette_window::SHADOW * 2.0;
    let around = size(px(shadow), TITLE + px(shadow));
    let wanted = size(px(width as f32 / scale), px(height as f32 / scale)) + around;
    let most = screen.map_or(theme::window_size(SIZE, cx), |screen| {
        screen.map(|side| side * SHARE)
    });
    wanted.min(&most.max(&LEAST)).max(&LEAST)
}

fn open(
    id: u64,
    items: Vec<Item>,
    edits: bool,
    activation: Option<String>,
    begins: First,
    cx: &mut App,
) -> Task<Result<WindowHandle<Root>>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, begins.size, cx)),
        window_min_size: Some(theme::window_size(MIN_SIZE, cx)),
        window_background: theme::window_background(cx),
        app_id: Some(APP_ID.to_owned()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    cx.open_window(options, move |window, cx| {
        theme::follow_system(window);
        let view = cx.new(|cx| {
            let mut view = ViewerView::new(items, window, cx);
            if edits {
                view.edit_when_shown(window, cx);
            }
            view
        });
        let own = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            // It may have something that is worth a question. Fails when it is gone.
            let asked = own.update(cx, |view, cx| view.perform(Act::Close, window, cx));
            if asked.is_err() {
                close(id, window, cx);
            }
            // It is on its way already.
            false
        });
        cx.subscribe(&view, {
            let handle = window.window_handle();
            move |_, event, cx| match event {
                ViewerEvent::Close => cx.defer(move |cx| {
                    // Fails when the system closed the window first.
                    let _ = handle.update(cx, |_, window, cx| close(id, window, cx));
                }),
            }
        })
        .detach();
        log_when_shown(&view, begins.asked, window, cx);
        view.focus_handle(cx).focus(window, cx);
        if activation.is_some() {
            bring_to_front(window, activation.as_deref());
        }
        let mut ours = vec![window.viewport_size()];
        // One pixel of the picture is one of the screen, and only the window knows how many of these it has.
        let mut fitted = 1.0;
        let mut fit = move |ours: &mut Vec<Size<Pixels>>, window: &mut Window, cx: &mut App| {
            let scale = window.scale_factor();
            if scale == fitted || begins.picture.is_none() || begins.asked.elapsed() > SETTLES {
                return;
            }
            fitted = scale;
            let size = first_size(begins.picture, scale, cx);
            ours.push(size);
            window.resize(size);
        };
        fit(&mut ours, window, cx);
        cx.new(|cx| {
            // What is typed here is not read.
            let is_active = window.is_window_active();
            let mut unread = is_active.then(|| Services::global(cx).typing.main_window());
            cx.observe_window_activation(window, move |_, window, cx| {
                if !window.is_window_active() {
                    unread = None;
                } else if unread.is_none() {
                    unread = Some(Services::global(cx).typing.main_window());
                }
            })
            .detach();
            cx.observe_window_bounds(window, move |_, window, cx| {
                let WindowBounds::Windowed(bounds) = window.window_bounds() else {
                    return;
                };
                if ours.contains(&bounds.size) {
                    fit(&mut ours, window, cx);
                } else {
                    all(cx).size = Some(bounds.size);
                }
            })
            .detach();
            Root::new(view, window, cx)
        })
    })
}

/// Notes in the log how long the user waited for the first file of a window.
fn log_when_shown(view: &Entity<ViewerView>, asked: Instant, window: &mut Window, cx: &mut App) {
    let mut asked = Some(asked);
    let when_read = move |view: Entity<ViewerView>, window: &mut Window, cx: &mut App| {
        if view.read(cx).is_opening() {
            return;
        }
        let Some(asked) = asked.take() else {
            return;
        };
        // The next one is still about to be drawn.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, _| {
                log::debug!(
                    "a viewer shows its first file {} ms after it was asked for, and {} ms after the process began",
                    asked.elapsed().as_millis(),
                    BEGUN.elapsed().as_millis(),
                );
            });
        });
    };
    window.observe(view, cx, when_read).detach();
}

/// Closes a window the way its close button does.
fn close(id: u64, window: &mut Window, cx: &mut App) {
    window.remove_window();
    closed(id, cx);
}

/// Forgets a window. The application may end with the last one.
fn closed(id: u64, cx: &mut App) {
    let viewers = all(cx);
    viewers.windows.retain(|viewer| viewer.id != id);
    if viewers.is_empty() {
        let may_end = std::mem::take(&mut viewers.end_with_last);
        super::last_viewer_closed(may_end, cx);
    }
}

/// Closes all of them, and goes on running.
pub(super) fn hide(cx: &mut App) {
    let viewers = all(cx);
    viewers.end_with_last = false;
    for viewer in std::mem::take(&mut viewers.windows) {
        if let Slot::Open(window) = viewer.window {
            palette_window::close(window, cx);
        }
    }
}
