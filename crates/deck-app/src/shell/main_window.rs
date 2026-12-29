//! The main window: title bar, sidebar and the open page.

use super::{APP_ID, Shell, Slot, leaving, overlay};
use crate::builtin_keys::{self, Where};
use crate::pages::diagnostics::{DiagnosticsPage, Indicator};
use crate::pages::shortcuts::{self, Welcome, WelcomeDone};
use crate::pages::{self, FOOTER_PAGES, OpenedPage, Page as _, PageEntry};
use crate::services::viewer::ViewJob;
use crate::services::{Request, Services};
use crate::system::foreground;
use crate::theme::{self, ActiveTokens as _, text, u};
use crate::ui::{ICON_GAP, Keycaps, ListRow, ROW_INSET, Unsaved, icon};
use crate::viewer::drop_target;
use gpui_kit::base::{ElementExt as _, Root};
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Sizable as _, Theme, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

/// The first size of the window, in design pixels.
const SIZE: (f32, f32) = (1080.0, 720.0);
const MIN_SIZE: (f32, f32) = (820.0, 520.0);
const SIDEBAR_WIDTH: f32 = 200.0;
/// The sidebar with icons only.
const COMPACT_SIDEBAR_WIDTH: f32 = 56.0;
/// The width of the window, in design pixels, below which the sidebar is compact.
const COMPACT_BELOW: f32 = 720.0;

const CONTEXT: &str = "Main";

actions!(
    main_window,
    [
        /// Opens the palette.
        OpenPalette,
        /// Opens the settings.
        OpenSettings,
        /// Closes the window.
        CloseWindow,
        /// Ends the application.
        Quit,
        /// Opens the next page of the sidebar.
        NextPage,
        /// Opens the previous page of the sidebar.
        PreviousPage,
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        builtin_keys::OPEN_PALETTE.bind(OpenPalette, context, cx),
        builtin_keys::OPEN_SETTINGS.bind(OpenSettings, context, cx),
        builtin_keys::CLOSE_WINDOW.bind(CloseWindow, context, cx),
        builtin_keys::QUIT.bind(Quit, context, cx),
        builtin_keys::NEXT_PAGE.bind(NextPage, context, cx),
        builtin_keys::PREVIOUS_PAGE.bind(PreviousPage, context, cx),
    ]);
}

fn sidebar_width(window: &Window) -> f32 {
    if theme::design_width(window) < COMPACT_BELOW {
        COMPACT_SIDEBAR_WIDTH
    } else {
        SIDEBAR_WIDTH
    }
}

/// The width a page has in the main window, in design pixels. At a large interface scale this gets
/// as small as 350, so a page needs a layout for that.
pub fn page_width(window: &Window) -> f32 {
    theme::design_width(window) - sidebar_width(window)
}

/// The view of the main window.
pub struct MainWindow {
    page: &'static str,
    /// The pages that were opened. They stay, so that going back finds them as they were.
    views: HashMap<&'static str, OpenedPage>,
    focus: FocusHandle,
    /// Counts what is wrong, for the row of the Diagnostics page.
    problems: Entity<Indicator>,
    /// Scrolls the pages of the sidebar.
    sidebar: ScrollHandle,
    /// In place of the page until the user closes it, which any page that opens does, too.
    welcome: Option<Entity<Welcome>>,
    /// Whether files are dragged over the window, and not over a page that takes them itself.
    is_target: bool,
    /// Where the page is, as it was drawn last.
    page_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl MainWindow {
    /// The window's view, at a page.
    pub fn new(page: &'static PageEntry, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let problems = cx.new(Indicator::new);
        cx.observe(&problems, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            page: page.id,
            views: HashMap::new(),
            focus: cx.focus_handle(),
            problems,
            sidebar: ScrollHandle::new(),
            welcome: None,
            is_target: false,
            page_bounds: Rc::default(),
        };
        let mut least = min_size(cx);
        cx.observe_global_in::<Theme>(window, move |_, window, cx| {
            // GPUI cannot change the minimum of an open window, but it can make room.
            if least != min_size(cx) {
                least = min_size(cx);
                let size = window.viewport_size();
                if !window.is_maximized()
                    && !window.is_fullscreen()
                    && (size.width < least.width || size.height < least.height)
                {
                    window.resize(size.max(&least));
                }
            }
        })
        .detach();
        // Whoever asked for a page gets that one, and the welcome another time.
        let is_direct = super::take_direct(cx);
        if shortcuts::welcome_is_due(cx) && !is_direct {
            this.greet(page, window, cx);
        } else {
            this.open(page, window, cx);
        }
        this
    }

    /// Shows the welcome, and the page after it.
    fn greet(&mut self, page: &'static PageEntry, window: &mut Window, cx: &mut Context<Self>) {
        let welcome = cx.new(|cx| Welcome::new(page.title, window, cx));
        welcome.read(cx).initial_focus().focus(window, cx);
        cx.subscribe_in(
            &welcome,
            window,
            move |this, _, _: &WelcomeDone, window, cx| {
                this.open(page, window, cx);
            },
        )
        .detach();
        self.welcome = Some(welcome);
        if cx.has_global::<Shell>() {
            cx.global_mut::<Shell>().greeted = true;
        }
    }

    /// Shows a page.
    pub fn open(&mut self, page: &'static PageEntry, window: &mut Window, cx: &mut Context<Self>) {
        if self.welcome.take().is_some() {
            shortcuts::close_welcome(cx);
        }
        let last = std::mem::replace(&mut self.page, page.id);
        let is_new = !self.views.contains_key(page.id);
        if last != page.id
            && let Some(last) = self.views.get(last)
        {
            (last.shown)(false, window, cx);
        }
        let opened = self
            .views
            .entry(page.id)
            .or_insert_with(|| (page.build)(window, cx));
        if is_new || last != page.id {
            (opened.shown)(true, window, cx);
        }
        // What had the focus may be on the page that is gone, and keys need a focus inside the
        // window to arrive.
        let focus = opened.focus.as_ref().unwrap_or(&self.focus);
        focus.focus(window, cx);
        let go_to = opened.go_to.clone();
        if let Some(part) = super::take_part(cx) {
            go_to(&part, window, cx);
        }
        if cx.has_global::<Shell>() {
            cx.global_mut::<Shell>().page = page.id;
        }
        cx.notify();
    }

    /// The view of the page shown.
    pub fn current_view(&self) -> Option<AnyView> {
        self.views.get(self.page).map(|page| page.view.clone())
    }

    /// What is not saved on one of the pages, with that page.
    pub(super) fn unsaved(&self, cx: &mut App) -> Option<(&'static str, Unsaved)> {
        // The one that is seen goes first.
        let shown = self.views.get_key_value(self.page);
        let others = self.views.iter().filter(|(page, _)| **page != self.page);
        let mut pages = shown.into_iter().chain(others);
        pages.find_map(|(page, view)| Some((*page, (view.unsaved)(cx)?)))
    }

    /// Whether the welcome is in place of the page.
    #[cfg(test)]
    pub(super) fn is_greeting(&self) -> bool {
        self.welcome.is_some()
    }

    /// Whether files that are dropped here are for the page, such as sounds for the soundboard.
    fn is_for_page(&self, at: Point<Pixels>) -> bool {
        self.welcome.is_none()
            && pages::find(self.page).is_some_and(|page| page.takes_files)
            && self.page_bounds.get().contains(&at)
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let pages = pages::all();
        let current = pages.iter().position(|page| page.id == self.page);
        let next = (current.unwrap_or(0) as isize + by).rem_euclid(pages.len() as isize);
        self.open(&pages[next as usize], window, cx);
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        TitleBar::new()
            .on_close_window(|_, window, cx| close(window, cx))
            .bg(tokens.window.opacity(0.0))
            .border_color(tokens.separator)
            .child(
                div()
                    .text_size(u(text::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tokens.text_secondary)
                    .child(deck_core::APP_NAME),
            )
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let width = sidebar_width(window);
        let compact = width < SIDEBAR_WIDTH;
        let tokens = cx.tokens();
        let search = Button::new("search")
            .outline()
            .small()
            .w_full()
            .h(u(32.0))
            .px(u(if compact { 0.0 } else { ROW_INSET }))
            .tooltip("Search commands and settings")
            .accessibility_label("Search")
            .on_click(|_, _, cx| Services::global(cx).request(Request::ShowPalette))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(ICON_GAP))
                    .text_size(u(text::BODY))
                    .text_color(tokens.text_tertiary)
                    .child(icon("search", 16.0, tokens.text_tertiary))
                    .map(|this| {
                        if compact {
                            this.justify_center()
                        } else {
                            this.child(div().flex_1().child("Search")).child(
                                Keycaps::parse(builtin_keys::OPEN_PALETTE.keys)
                                    .at(Where::MainWindow),
                            )
                        }
                    }),
            );
        let problems = self.problems.read(cx);
        let (problems, has_error) = (problems.problems(), problems.has_error());
        let badge = |row: ListRow| {
            let count = if problems == 1 {
                "1 problem".to_owned()
            } else {
                format!("{problems} problems")
            };
            let color = if has_error {
                tokens.danger
            } else {
                tokens.warning
            };
            row.label(format!("{}, {count}", DiagnosticsPage::TITLE))
                // A compact sidebar has no room for the count.
                .icon_color(compact.then_some(color))
                .trailing(
                    div()
                        .text_size(u(text::SMALL))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color)
                        .child(problems.to_string()),
                )
        };
        let row = |page: &'static PageEntry| {
            ListRow::new(SharedString::from(format!("page-{}", page.id)), page.title)
                .icon(page.icon)
                .height(32.0)
                .compact(compact)
                .role(Role::Tab)
                .tab_stop()
                .selected(page.id == self.page && self.welcome.is_none())
                .on_click(cx.listener(move |this, _, window, cx| this.open(page, window, cx)))
                .map(|row| {
                    if page.id == DiagnosticsPage::ID && problems > 0 {
                        badge(row)
                    } else {
                        row
                    }
                })
        };
        let (top, bottom) = pages::all().split_at(pages::all().len() - FOOTER_PAGES);
        div()
            .id("sidebar")
            .role(Role::TabList)
            .aria_label("Pages")
            .w(u(width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("pages")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.sidebar)
                            .flex()
                            .flex_col()
                            .gap(u(2.0))
                            .p(u(8.0))
                            .child(div().flex_none().pb(u(8.0)).child(search))
                            .children(top.iter().map(row)),
                    )
                    .vertical_scrollbar(&self.sidebar),
            )
            // Always in sight, however low the window is.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(u(2.0))
                    .p(u(8.0))
                    .children(bottom.iter().map(row)),
            )
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (text_color, separator) = (cx.tokens().text, cx.tokens().separator);
        // The end of a drag outside of the window is not told.
        let is_target = self.is_target && cx.has_active_drag();
        let page_bounds = self.page_bounds.clone();
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(|_: &OpenPalette, _, cx| {
                Services::global(cx).request(Request::ShowPalette);
            })
            .on_action(|_: &OpenSettings, _, cx| {
                Services::global(cx).request(Request::OpenSetting(None));
            })
            .on_action(|_: &Quit, _, cx| Services::global(cx).request(Request::Quit))
            .on_action(|_: &CloseWindow, window, cx| close(window, cx))
            .on_action(cx.listener(|this, _: &NextPage, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousPage, window, cx| this.step(-1, window, cx)))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let at = event.event.position;
                    let is_target = event.bounds.contains(&at) && !this.is_for_page(at);
                    if std::mem::replace(&mut this.is_target, is_target) != is_target {
                        cx.notify();
                    }
                }),
            )
            // They left the window, about which no move tells.
            .on_file_drop_exit(cx.listener(|this, _, _, cx| {
                this.is_target = false;
                cx.notify();
            }))
            // A page that takes files gets them before this.
            .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                this.is_target = false;
                let job = ViewJob::of_files(files.paths().iter().cloned());
                Services::global(cx).request(Request::View(job));
                cx.notify();
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(text_color)
            .child(self.render_title_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_sidebar(window, cx))
                    .child(div().w(px(1.0)).h_full().bg(separator))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .on_prepaint(move |bounds, _, _| page_bounds.set(bounds))
                            .map(|this| match &self.welcome {
                                Some(welcome) => this.child(welcome.clone()),
                                None => this.children(self.current_view()),
                            }),
                    ),
            )
            .when(is_target, |this| this.child(drop_target(cx)))
    }
}

/// The least size of the window at the current interface scale.
fn min_size(cx: &App) -> Size<Pixels> {
    theme::window_size(MIN_SIZE, cx)
}

/// The options the main window opens with.
pub(super) fn options(cx: &App) -> WindowOptions {
    let bounds = cx
        .global::<Shell>()
        .bounds
        .unwrap_or_else(|| WindowBounds::centered(None, theme::window_size(SIZE, cx), cx));
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(min_size(cx)),
        window_background: theme::window_background(cx),
        app_id: Some(APP_ID.to_owned()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    }
}

/// Opens the main window, or brings it to the front.
pub(super) fn show(cx: &mut App) {
    overlay::window_opens(cx);
    foreground::claim();
    match &cx.global::<Shell>().main {
        Slot::Closed => {}
        Slot::Opening => return,
        Slot::Open(window) => {
            // Fails when the window is closing already.
            let _ = window
                .clone()
                .update(cx, |_, window, _| window.activate_window());
            cx.activate(true);
            return;
        }
    }
    cx.global_mut::<Shell>().main = Slot::Opening;
    let options = options(cx);
    let opened = cx.open_window(options, |window, cx| {
        window.set_window_title(deck_core::APP_NAME);
        theme::follow_system(window);
        window.on_window_should_close(cx, |window, cx| {
            close(window, cx);
            // It is on its way already.
            false
        });
        let page = pages::find(cx.global::<Shell>().page).unwrap_or(&pages::all()[0]);
        let view = cx.new(|cx| MainWindow::new(page, window, cx));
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
            Root::new(view, window, cx)
        })
    });
    cx.spawn(async move |cx| {
        let opened = opened.await;
        cx.update(|cx| {
            let slot = &mut cx.global_mut::<Shell>().main;
            match opened {
                Ok(window) if matches!(slot, Slot::Opening) => {
                    *slot = Slot::Open(window);
                    // A page that was asked for after the view had been made.
                    if super::take_direct(cx)
                        && let Some(page) = pages::find(cx.global::<Shell>().page)
                    {
                        super::open_in(window, page, cx);
                    }
                    cx.activate(true);
                }
                // Asked to hide while it was opening, or even to show again, and then another
                // window was faster.
                Ok(window) => {
                    // Fails when the system closed the window first.
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
                Err(error) => {
                    *slot = Slot::Closed;
                    log::error!("the main window did not open: {error:#}");
                }
            }
        });
    })
    .detach();
}

/// Closes the main window and keeps running.
pub(super) fn hide(cx: &mut App) {
    let slot = std::mem::replace(&mut cx.global_mut::<Shell>().main, Slot::Closed);
    if let Slot::Open(window) = slot {
        // Fails when the window is closing already.
        let _ = window.update(cx, |_, window, cx| remember_and_remove(window, cx));
    }
}

/// Closes the main window the way its close button does, once the user has said what becomes of changes that are
/// not saved. Where that ends the application, what is still being saved is a question, too.
pub(super) fn close(window: &mut Window, cx: &mut App) {
    leaving::ask(window, cx, |left, window, cx| {
        // Closing the window is one way to be done with the welcome.
        if cx.global::<Shell>().greeted && shortcuts::welcome_is_due(cx) {
            shortcuts::close_welcome(cx);
        }
        let viewers = &mut cx.global_mut::<Shell>().viewers;
        let has_viewers = !viewers.is_empty();
        // The application goes on for them, and may end with the last one.
        viewers.end_with_last |= has_viewers;
        if super::closing_quits(cx) && !has_viewers {
            leaving::finish_saving(left, window, cx, super::end_now);
        } else {
            cx.global_mut::<Shell>().main = Slot::Closed;
            remember_and_remove(window, cx);
            super::main_window_closed(cx);
        }
    });
}

fn remember_and_remove(window: &mut Window, cx: &mut App) {
    cx.global_mut::<Shell>().bounds = Some(window.window_bounds());
    window.remove_window();
}
