//! The list of versions of the file that is shown, beside it. What is chosen in it is shown, so everything that can be
//! done to an entry is done to the file on the stage.

use super::menu::{Act, Offer};
use super::{Files, ViewerView};
use crate::pages::recorder::text::{bytes, moment};
use crate::pages::recorder::widgets::{Lead, Row, reveal};
use crate::services::KnownVersion;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EntryMenu as _, EntryMenus as _, does, icon, keyed_item, step};
use deck_media::Source;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What the list needs to be drawn.
pub(super) struct VersionList {
    /// Has the keyboard for all entries.
    pub focus: FocusHandle,
    /// Where the menu of the current one opens.
    menu: FocusHandle,
    scroll: ScrollHandle,
}

impl VersionList {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true).tab_index(0),
            menu: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }
}

/// What an entry is called.
fn title(version: &KnownVersion) -> String {
    match version.number {
        Some(number) => format!("v{number}"),
        None => "Original".to_owned(),
    }
}

impl ViewerView {
    pub(super) fn has_versions(&self) -> bool {
        self.version_shown().is_some()
    }

    /// The place of the file that is shown in the list. They are all in one folder, so the names tell.
    fn version_shown(&self) -> Option<usize> {
        let name = self.file()?.file_name();
        let mut versions = self.versions.iter();
        versions.position(|version| version.file.file_name() == name)
    }

    fn show_version(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.version_shown() == Some(at) {
            return;
        }
        let Some(version) = self.versions.get(at) else {
            return;
        };
        let file = self.as_listed(&version.file);
        self.show_beside(Source::File(file).into(), cx);
    }

    /// The path of a file beside the current one as the list of files has it. The folder may have been opened over a
    /// link, and what is known about files has the paths without one.
    pub(super) fn as_listed(&self, file: &Path) -> PathBuf {
        let beside = self.file().zip(file.file_name());
        let beside = beside.map(|(shown, name)| shown.with_file_name(name));
        let is_listed = |file: &PathBuf| match &self.files {
            Files::Folder(Some(files)) => files.contains(file),
            _ => false,
        };
        (beside.filter(is_listed)).unwrap_or_else(|| file.to_owned())
    }

    /// What can be done to the entry that is shown.
    fn offers_of_version(&self) -> Vec<Offer> {
        let at = self.version_shown().and_then(|at| self.versions.get(at));
        let is_version = at.is_some_and(|version| version.number.is_some());
        let edit = match is_version {
            true => "Edit This Version",
            false => "Edit",
        };
        // While it is still read nobody knows better.
        let why_not = self.why_not_edit().ok().flatten();
        let mut offers = vec![Offer::new(edit, Act::Edit).unless(why_not)];
        offers.extend(self.offers_of_file());
        offers
    }

    fn version_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() || matches!(&*keystroke.key, "left" | "right") {
            return;
        }
        let to = step(&keystroke.key, self.version_shown(), self.versions.len());
        if let Some(to) = to {
            cx.stop_propagation();
            self.show_version(to, cx);
        }
    }

    pub(super) fn render_versions(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.version_shown();
        let has_keyboard = self.list.focus.is_focused(window) && window.last_input_was_keyboard();
        let now = SystemTime::now();
        let rows = self.versions.iter().enumerate().map(|(at, version)| {
            let is_shown = shown == Some(at);
            let when = moment(version.saved_unix_ms, now);
            let row = Row {
                detail: format!("{when} \u{b7} {}", bytes(version.bytes)).into(),
                is_selected: is_shown,
                has_ring: is_shown && has_keyboard,
                ..Row::new(Lead::Icon("image"), title(version))
            };
            let view = cx.entity();
            let more = is_shown.then(|| {
                let more = Button::new("version-actions").ghost().small();
                more.icon(icon("ellipsis", 14.0, cx.tokens().text_secondary))
                    .tab_stop(false)
                    .tooltip("Actions")
                    .accessibility_label("Actions")
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                        fill(&view, menu, cx)
                    })
                    .into_any_element()
            });
            let row = row.render(("version", at), more, cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.list.focus.focus(window, cx);
                    this.show_version(at, cx);
                },
            ));
            let row = match is_shown {
                true => reveal(row, &self.list.scroll),
                false => row,
            };
            row.entry_menu_of(
                cx.weak_entity(),
                is_shown.then_some(&self.list.menu),
                move |view, window, cx| {
                    view.list.focus.focus(window, cx);
                    view.show_version(at, cx);
                },
                |view, menu, _, cx| fill(view, menu, cx),
            )
        });
        let rows: Vec<_> = rows.collect();
        let heading = div()
            .px(u(8.0))
            .pb(u(4.0))
            .text_size(u(text::SMALL))
            .text_color(cx.tokens().text_secondary)
            .child("Versions");
        let list = div()
            .id("versions")
            .role(Role::ListBox)
            .aria_label("Versions")
            .test_support()
            .track_focus(&self.list.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.version_key(event, cx)))
            .entry_menus(&self.list.menu)
            .flex()
            .flex_col()
            .gap(u(2.0))
            .children(rows);
        let content = div().child(heading).child(list);
        Self::scrolled("versions-panel", "Versions", &self.list.scroll, content)
    }
}

/// Fills a menu with what can be done to the entry that is shown.
fn fill(view: &Entity<ViewerView>, menu: PopupMenu, cx: &mut Context<PopupMenu>) -> PopupMenu {
    let offers = view.read(cx).offers_of_version();
    offers.into_iter().fold(menu, |menu, offer| {
        let act = offer.act;
        let key = offer.key.and_then(|key| key.shown(cx));
        let item = keyed_item(offer.title, key).disabled(offer.why_not.is_some());
        menu.item(does(view, item, move |view, window, cx| {
            view.perform(act, window, cx);
        }))
    })
}
