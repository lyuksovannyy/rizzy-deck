//! The files that were opened in the viewer, the last one first: to open them again, or to take them off the list.
//!
//! The service [`Recent`](crate::services::Recent) has them, which the palette asks as well.

use crate::bridge;
use crate::builtin_keys::{self, BuiltinKey};
use crate::pages::hand_over;
use crate::pages::recorder::text::{ago, moment};
use crate::pages::recorder::widgets::{PANEL_INSET, icon_button, list_focus, reveal};
use crate::services::viewer::ViewJob;
use crate::services::{
    REMEMBER_FILES, Request, Services, folder_of, kind_icon, kind_name, name_of,
};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{
    EmptyState, EntryMenu as _, ListRow, Weight, does, keyed_danger, keyed_item, page_action,
};
use deck_media::RecentFile;
use deck_palette::open::Opener;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::SystemTime;

/// What can be done with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Open,
    ShowInFolder,
    CopyPath,
    Remove,
}

/// All of it, for the menus and the keys.
const ACTS: [(Act, &str, &BuiltinKey); 4] = [
    (Act::Open, "Open", &builtin_keys::OPEN_RECENT),
    (
        Act::ShowInFolder,
        "Show in Folder",
        &builtin_keys::SHOW_RECENT_IN_FOLDER,
    ),
    (Act::CopyPath, "Copy Path", &builtin_keys::COPY_RECENT_PATH),
    (
        Act::Remove,
        "Remove from Recent",
        &builtin_keys::REMOVE_RECENT,
    ),
];

/// The list.
pub struct FilesView {
    services: Services,
    files: Vec<RecentFile>,
    /// Those that were not there when it was looked last.
    gone: HashSet<PathBuf>,
    /// The place of the row that has the keyboard, or gets it.
    current: usize,
    /// The current row has to come into view.
    must_reveal: bool,
    is_shown: bool,
    looking: Option<Task<()>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl FilesView {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        bridge::deliver(services.recent.subscribe(), cx, |this: &mut Self, _, cx| {
            this.reload(cx)
        })
        .detach();
        // Files may have come and gone meanwhile.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.look(cx);
            }
        })
        .detach();
        Self {
            files: services.recent.list(),
            services,
            gone: HashSet::new(),
            current: 0,
            must_reveal: false,
            is_shown: false,
            looking: None,
            focus: list_focus(cx),
            scroll: ScrollHandle::new(),
        }
    }

    pub(super) fn set_shown(&mut self, is_shown: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_shown, is_shown) != is_shown {
            self.look(cx);
        }
    }

    /// Where the files are, the last one first, for tests.
    pub fn paths(&self) -> Vec<PathBuf> {
        self.files.iter().map(|file| file.path.clone()).collect()
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let path = self.files.get(self.current).map(|file| file.path.clone());
        self.files = self.services.recent.list();
        // The same file stays the current one. If it is gone, the one in its place is.
        let place = path.and_then(|path| self.files.iter().position(|file| file.path == path));
        let last = self.files.len().saturating_sub(1);
        self.current = place.unwrap_or(self.current.min(last));
        self.look(cx);
        cx.notify();
    }

    /// Finds out which files are still there. A slow disk may take a while for that.
    fn look(&mut self, cx: &mut Context<Self>) {
        if !self.is_shown {
            self.looking = None;
            return;
        }
        let paths = self.paths();
        let gone = cx.background_spawn(async move {
            let gone = paths.into_iter().filter(|path| !path.exists());
            gone.collect::<HashSet<_>>()
        });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let gone = gone.await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                if std::mem::replace(&mut this.gone, gone) != this.gone {
                    cx.notify();
                }
            });
        }));
    }

    fn select(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.current = row.min(self.files.len().saturating_sub(1));
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn perform(&mut self, act: Act, file: PathBuf, cx: &mut Context<Self>) {
        match act {
            Act::Open => (self.services).request(Request::View(ViewJob::of_files([file]))),
            Act::ShowInFolder => {
                let reveal = move |opener: &dyn Opener| {
                    let shown = opener.reveal_path(&file);
                    shown.map_err(|error| error.to_string())
                };
                hand_over(&self.services, "The folder could not be opened", reveal, cx);
            }
            Act::CopyPath => {
                let path = file.display().to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(path));
            }
            Act::Remove => self.services.recent.remove(&file),
        }
    }

    /// What can be done with this file now.
    fn acts(
        &self,
        file: &RecentFile,
    ) -> impl Iterator<Item = (Act, &'static str, &'static BuiltinKey)> {
        let is_gone = self.gone.contains(&file.path);
        ACTS.into_iter()
            .filter(move |(act, ..)| !(is_gone && *act == Act::ShowInFolder))
    }

    fn menu(this: &Entity<Self>, path: &PathBuf, mut menu: PopupMenu, cx: &App) -> PopupMenu {
        let view = this.read(cx);
        let Some(file) = view.files.iter().find(|file| file.path == *path) else {
            return menu;
        };
        for (act, title, key) in view.acts(file) {
            let key = key.shown(cx);
            let item = match act {
                Act::Remove => {
                    menu = menu.separator();
                    keyed_danger(title, key)
                }
                _ => keyed_item(title, key),
            };
            let path = path.clone();
            menu = menu.item(does(this, item, move |view, _, cx| {
                view.perform(act, path.clone(), cx);
            }));
        }
        menu
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // While a menu is open its keys are for it.
        if !self.focus.is_focused(window) || self.files.is_empty() {
            return;
        }
        let key = &event.keystroke;
        let last = self.files.len() - 1;
        let to = match key.key.as_str() {
            _ if key.modifiers.modified() => None,
            "up" => Some(self.current.saturating_sub(1)),
            "down" => Some((self.current + 1).min(last)),
            "home" => Some(0),
            "end" => Some(last),
            _ => None,
        };
        if let Some(to) = to {
            cx.stop_propagation();
            self.current = to;
            self.must_reveal = true;
            cx.notify();
            return;
        }
        let file = &self.files[self.current];
        let act = (self.acts(file)).find(|(_, _, own)| own.pressed(key));
        if let Some((act, ..)) = act {
            cx.stop_propagation();
            // One press is for one file.
            if !event.is_held {
                self.perform(act, file.path.clone(), cx);
            }
        }
    }

    fn render_row(
        &self,
        row: usize,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let file = &self.files[row];
        let tokens = cx.tokens();
        let is_current = row == self.current;
        let name = name_of(&file.path);
        let is_gone = self.gone.contains(&file.path);
        let what = match is_gone {
            true => "Not there any more",
            false => kind_name(file.kind),
        };
        let folder = folder_of(&file.path);
        let opened = file.opened_unix_ms;
        let when = ago(opened, &moment(opened, now), now);
        let path = file.path.clone();
        let (of_button, of_row) = (path.clone(), path.clone());
        let weak = cx.weak_entity();
        let more = icon_button(("more-file", row), "ellipsis", "More", cx)
            .tab_stop(false)
            .accessibility_label(format!("More for {name}"))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| match weak.upgrade() {
                Some(this) => Self::menu(&this, &of_button, menu, cx),
                None => menu,
            });
        let end = div()
            .id("end")
            .flex()
            .items_center()
            .gap(u(8.0))
            .child(
                div()
                    .text_size(u(text::SMALL))
                    .text_color(match is_current {
                        true => tokens.text_secondary,
                        false => tokens.text_tertiary,
                    })
                    .child(when.clone()),
            )
            .child(
                div()
                    .id("buttons")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.current = row;
                            cx.notify();
                        }),
                    )
                    // A click on them is not one on the row.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(more),
            );
        let line = ListRow::new("file", name.clone())
            .icon(match is_gone {
                true => "file-x",
                false => kind_icon(file.kind),
            })
            .detail(format!("{what}  \u{b7}  {folder}"))
            .label(format!("{name}, {what}, {folder}, {when}"))
            .position(row, self.files.len())
            .selected(is_current)
            .track_focus(is_current.then_some(&self.focus))
            .trailing(end)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                // Enter and Space click it, too. The keys of the list are for that.
                if matches!(event, ClickEvent::Keyboard(_)) {
                    return;
                }
                this.select(row, window, cx);
                if event.click_count() == 2 {
                    this.perform(Act::Open, path.clone(), cx);
                }
            }));
        let line = div()
            .id(("recent-file", row))
            .test_support()
            .w_full()
            .flex_none()
            .child(line);
        let line = match is_current && self.must_reveal {
            true => reveal(line, &self.scroll),
            false => line,
        };
        line.entry_menu_of(
            cx.weak_entity(),
            None,
            move |this, window, cx| this.select(row, window, cx),
            move |this, menu, _, cx| Self::menu(this, &of_row, menu, cx),
        )
    }
}

impl Focusable for FilesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.services.recent.is_on() {
            let button = page_action(
                "open-viewer-setting",
                "Open Settings",
                None,
                Weight::Side,
                false,
                cx,
            );
            let state = EmptyState::new(
                "history",
                "Opened files are not listed",
                "Turn on \u{201c}Remember opened files\u{201d} in the settings to find them here.",
            );
            return state
                .action(button.on_click(cx.listener(|this, _, _, _| {
                    let setting = Some(REMEMBER_FILES.to_owned());
                    this.services.request(Request::OpenSetting(setting));
                })))
                .into_any_element();
        }
        if self.files.is_empty() {
            let button = page_action(
                "open-first-file",
                "Open File\u{2026}",
                None,
                Weight::Main,
                false,
                cx,
            );
            let state = EmptyState::new(
                "image",
                "No recent files",
                "The pictures, videos and sounds that you open are listed here. You can also drop \
                 one on this window.",
            );
            return state
                .action(button.on_click(cx.listener(|this, _, _, _| {
                    this.services.request(Request::OpenFile);
                })))
                .into_any_element();
        }
        let now = SystemTime::now();
        let rows: Vec<_> = (0..self.files.len())
            .map(|row| self.render_row(row, now, cx).into_any_element())
            .collect();
        self.must_reveal = false;
        div()
            .size_full()
            .relative()
            .on_key_down(cx.listener(Self::on_key))
            .child(
                div()
                    .id("recent-files")
                    .role(Role::ListBox)
                    .aria_label("Recent files")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(PANEL_INSET))
                    .py(u(8.0))
                    .flex()
                    .flex_col()
                    .gap(u(2.0))
                    .children(rows),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }
}
