//! The versions of a recording in the list: rows below the recording that is open. Each is played, edited, renamed
//! and deleted by itself.

use super::MediaPage;
use super::library::Session;
use super::player::{Soon, length_of, progress_words};
use super::recordings::Row;
use crate::builtin_keys::{self, BuiltinKey};
use crate::pages::hand_over;
use crate::pages::recorder::studio::is_stacked;
use crate::pages::recorder::text::{bytes, moment};
use crate::pages::recorder::widgets::{list_focus, reveal};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EntryMenu as _, ask_name, confirm, does, icon, keyed_danger, keyed_item};
use deck_recorder::takes::{Version, inside};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

/// One place in the list for the arrow keys: a recording, or a version of the one that is open.
type Stop = (PathBuf, Option<u32>);

impl MediaPage {
    /// Goes on with `then` once the user has said what becomes of changes that are not saved.
    pub(super) fn leave_player(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let player = self.recordings.player.clone();
        let unsaved = player.and_then(|player| player.update(cx, |player, cx| player.unsaved(cx)));
        let Some(unsaved) = unsaved else {
            return then(self, window, cx);
        };
        let page = cx.weak_entity();
        unsaved.ask(window, cx, move |_, window, cx| {
            // Fails when the window is closing.
            let _ = page.update(cx, |page, cx| then(page, window, cx));
        });
    }

    /// Whether this is what the player has, to be watched or to be edited.
    fn is_shown(&self, folder: Option<&Path>, version: Option<u32>, cx: &App) -> bool {
        self.recordings.open.as_deref() == folder
            && match folder {
                None => true,
                Some(folder) => self
                    .player_of(folder, cx)
                    .is_some_and(|player| player.version() == version),
            }
    }

    /// Opens a recording or one of its versions, or closes the open one, and goes on with `then`. What is not saved
    /// of the one before is asked about.
    pub(super) fn go_to(
        &mut self,
        folder: Option<PathBuf>,
        version: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.is_shown(folder.as_deref(), version, cx) {
            return then(self, window, cx);
        }
        self.leave_player(window, cx, move |this, window, cx| {
            this.recordings.open.clone_from(&folder);
            this.follow_player(window, cx);
            if folder.is_some()
                && let Some(player) = &this.recordings.player
            {
                player.update(cx, |player, cx| {
                    if player.is_editing() || player.version() != version {
                        player.watch(version, cx);
                    }
                });
            }
            then(this, window, cx);
            cx.notify();
        });
    }

    /// Lets a right click select an entry, unless a question had to be asked for it.
    pub(super) fn select_for_menu(
        &mut self,
        folder: &Path,
        version: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let player = self.recordings.player.clone();
        let unsaved = player.and_then(|player| player.update(cx, |player, cx| player.unsaved(cx)));
        if unsaved.is_none() {
            self.go_to(Some(folder.to_owned()), version, window, cx, |_, _, _| {});
        }
    }

    /// The versions of a recording, as the player has them if it is open.
    pub(super) fn versions_of(&self, session: &Session, cx: &App) -> Vec<Version> {
        let player = self.player_of(&session.folder, cx);
        let known = player.and_then(|player| player.versions());
        known.unwrap_or(&session.versions).to_vec()
    }

    /// Everything that the arrow keys go through.
    fn stops(&self, cx: &App) -> Vec<Stop> {
        let Some(found) = &self.recordings.found else {
            return Vec::new();
        };
        let chosen = self.chosen(true);
        let mut stops = Vec::new();
        for (index, session) in found.list.iter().enumerate() {
            stops.push((session.folder.clone(), None));
            if chosen == Some(index) {
                let versions = self.versions_of(session, cx);
                let numbers = versions.iter().rev().map(|version| version.number);
                stops.extend(numbers.map(|number| (session.folder.clone(), Some(number))));
            }
        }
        stops
    }

    /// Shows what is above or below in the list, and gives its row the keyboard.
    pub(super) fn choose_next(&mut self, way: isize, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.stops(cx);
        let Some(player) = &self.recordings.player else {
            return;
        };
        let player = player.read(cx);
        let now = (player.session().folder.clone(), player.version());
        let at = stops.iter().position(|stop| *stop == now);
        let next = at.and_then(|at| stops.get(at.checked_add_signed(way)?).cloned());
        let Some((folder, version)) = next else {
            return;
        };
        let to = folder.clone();
        self.go_to(
            Some(folder),
            version,
            window,
            cx,
            move |this, window, cx| {
                // In a list where the rows open, the original is one of the versions, if there are some.
                let found = this.recordings.found.clone();
                let session = found.and_then(|found| {
                    let mut all = found.list.iter();
                    all.find(|session| session.folder == to).cloned()
                });
                let has_original = is_stacked(window)
                    && session.is_some_and(|session| !this.versions_of(&session, cx).is_empty());
                let row = match version {
                    Some(number) => Row::Version(number),
                    None if has_original => Row::Original,
                    None => Row::Recording,
                };
                let focus = this.row_focus(&to, row, cx);
                this.focus_on(&focus, cx);
                this.recordings.must_reveal = true;
            },
        );
    }

    /// The keyboard of a row.
    pub(super) fn row_focus(&mut self, folder: &Path, row: Row, cx: &App) -> FocusHandle {
        let rows = &mut self.recordings.rows;
        let focus = rows.entry((folder.to_owned(), row));
        focus.or_insert_with(|| list_focus(cx)).clone()
    }

    /// Edits a recording or a version of it.
    pub(super) fn edit_recording(
        &mut self,
        folder: &Path,
        version: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_player(folder, version, Soon::Edit(version), window, cx);
    }

    pub(super) fn ask_player(
        &mut self,
        folder: &Path,
        version: Option<u32>,
        what: Soon,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_to(
            Some(folder.to_owned()),
            version,
            window,
            cx,
            move |this, window, cx| {
                let Some(player) = this.recordings.player.clone() else {
                    return;
                };
                let focus = player.read(cx).focus_handle();
                this.focus_on(&focus, cx);
                player.update(cx, |player, cx| {
                    if !(player.is_editing() && matches!(what, Soon::Edit(_))) {
                        player.ask_for(what, window, cx);
                    }
                });
            },
        );
    }

    /// The keys that a recording and its versions have in common. False for all others.
    pub(super) fn on_row_key(
        &mut self,
        (session, version): (&Session, Option<u32>),
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let is = |key: &BuiltinKey| key.pressed(&event.keystroke);
        let is_plain = !event.keystroke.modifiers.modified();
        let folder = &session.folder;
        if is(&builtin_keys::DELETE_RECORDING) || is(&builtin_keys::DELETE_RECORDING_TOO) {
            match version {
                Some(number) => self.ask_to_delete_version(session, number, window, cx),
                None => self.ask_to_delete(session, window, cx),
            }
        } else if is(&builtin_keys::EDIT_CHOSEN) {
            if !event.is_held {
                self.edit_recording(folder, version, window, cx);
            }
        } else if is_plain && event.keystroke.key == "up" {
            self.choose_next(-1, window, cx);
        } else if is_plain && event.keystroke.key == "down" {
            self.choose_next(1, window, cx);
        } else if is(&builtin_keys::PLAY_CHOSEN) {
            // The row is chosen already, so the keys are free for what it shows.
            if !event.is_held {
                self.play(folder, version, window, cx);
            }
        } else if is(&builtin_keys::GO_TO_PLAYER) {
            if let Some(player) = &self.recordings.player {
                player.read(cx).focus_handle().focus(window, cx);
            }
        } else if let Some(number) = version
            && is(&builtin_keys::RENAME_VERSION)
        {
            self.ask_to_rename(session, number, window, cx);
        } else {
            return false;
        }
        true
    }

    fn version(&self, session: &Session, number: u32, cx: &App) -> Option<Version> {
        let mut versions = self.versions_of(session, cx).into_iter();
        versions.find(|version| version.number == number)
    }

    pub(super) fn ask_to_rename(
        &mut self,
        session: &Session,
        number: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(version) = self.version(session, number, cx) else {
            return;
        };
        let (page, folder) = (cx.weak_entity(), session.folder.clone());
        ask_name(
            format!("Rename {}", version.title()),
            "It is the name in the list. Its files keep theirs.",
            "Rename",
            version.title(),
            window,
            cx,
            move |name, window, cx| {
                let folder = folder.clone();
                // Fails when the window is closing.
                let _ = page.update(cx, |page, cx| {
                    page.with_player(&folder, window, cx, move |player, cx| {
                        player.rename_version(number, name.clone(), cx);
                    });
                });
            },
        );
    }

    pub(super) fn ask_to_delete_version(
        &mut self,
        session: &Session,
        number: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(version) = self.version(session, number, cx) else {
            return;
        };
        if self.services.exports.is_saving(&session.folder) {
            self.services.notify.error(
                "The version was not deleted",
                "Something of this recording is being saved. Try again when that is finished.",
            );
            return;
        }
        let title = version.title();
        let text = format!(
            "Its files ({}) are deleted for good. The original and the other versions stay.",
            bytes(version.bytes)
        );
        let (page, folder) = (cx.weak_entity(), session.folder.clone());
        confirm(
            format!(
                "Delete {title} of \u{201c}{}\u{201d}?",
                session.title(SystemTime::now())
            ),
            text,
            "Delete version",
            window,
            cx,
            move |window, cx| {
                // Fails when the window is closing.
                let _ = page.update(cx, |page, cx| {
                    page.with_player(&folder, window, cx, move |player, cx| {
                        player.delete_version(number, cx);
                    });
                    // The row that had the keyboard goes.
                    let focus = page.row_focus(&folder, Row::Recording, cx);
                    page.focus_on(&focus, cx);
                });
            },
        );
    }

    /// Does something with the player of a recording that is open. The versions of others are not listed.
    fn with_player(
        &mut self,
        folder: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl Fn(&mut super::player::RecordingPlayer, &mut Context<super::player::RecordingPlayer>)
        + 'static,
    ) {
        self.follow_player(window, cx);
        let is_open = self.player_of(folder, cx).is_some();
        if let Some(player) = self.recordings.player.as_ref().filter(|_| is_open) {
            player.update(cx, |player, cx| act(player, cx));
        }
        cx.notify();
    }

    /// Shows the folder of a version.
    fn reveal_version(&self, session: &Session, version: &Version, cx: &mut Context<Self>) {
        let folder = inside(&session.folder, &version.folder);
        let folder = folder.unwrap_or_else(|| session.folder.clone());
        let reveal = move |opener: &dyn deck_palette::open::Opener| {
            let shown = opener.reveal_path(&folder);
            shown.map_err(|error| error.to_string())
        };
        hand_over(&self.services, "The folder could not be opened", reveal, cx);
    }

    /// How the save of a recording goes on, for its row.
    pub(super) fn saving_words(&self, folder: &Path) -> Option<String> {
        let exports = self.services.exports.list().into_iter();
        let mut own = exports.filter(|export| export.folder == folder);
        own.find_map(|export| progress_words(&export.state))
    }

    /// The versions below an open recording, the newest first. With `has_original` the recording is one of them,
    /// where its own row is for closing it.
    pub(super) fn render_versions(
        &mut self,
        session: &Session,
        has_original: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let versions = self.versions_of(session, cx);
        if versions.is_empty() {
            return None;
        }
        let now = self
            .player_of(&session.folder, cx)
            .map(|player| player.version());
        let mut rows = Vec::new();
        if has_original {
            rows.push(self.render_version(session, None, now == Some(None), window, cx));
        }
        for version in versions.iter().rev() {
            let is_shown = now == Some(Some(version.number));
            rows.push(self.render_version(session, Some(version), is_shown, window, cx));
        }
        let list = div()
            .id("versions")
            .role(Role::List)
            .aria_label("Versions")
            .test_support()
            .w_full()
            .flex_none()
            .pl(u(if has_original { 0.0 } else { 16.0 }))
            .flex()
            .flex_col()
            .gap(u(2.0))
            .children(rows);
        Some(list.into_any_element())
    }

    fn render_version(
        &mut self,
        session: &Session,
        version: Option<&Version>,
        is_shown: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let number = version.map(|version| version.number);
        let now = SystemTime::now();
        let (title, duration, size, made) = match version {
            Some(version) => (
                match &version.name {
                    // The number is what saving speaks of.
                    Some(name) => format!("v{}: {name}", version.number),
                    None => version.title(),
                },
                version.duration_ms,
                version.bytes,
                version.created_unix_ms,
            ),
            None => (
                "Original".to_owned(),
                session.manifest.duration_ms,
                session.bytes,
                session.manifest.created_unix_ms,
            ),
        };
        let facts = [length_of(duration), bytes(size), moment(made, now)].join("  \u{b7}  ");
        let focus = self.row_focus(
            &session.folder,
            number.map_or(Row::Original, Row::Version),
            cx,
        );
        let is_editing = is_shown
            && (self.player_of(&session.folder, cx)).is_some_and(|player| player.is_editing());
        let tokens = cx.tokens();
        let sign = if is_editing { "scissors" } else { "film" };
        let (rest, hovered, pressed) = match is_shown {
            true => (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            ),
            false => (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed),
        };
        let (on_click, on_key) = (session.folder.clone(), session.clone());
        let (selected, listed) = (session.folder.clone(), session.clone());
        let shown = version.cloned();
        let row = div()
            .id(("version", number.unwrap_or(1)))
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{title}, {facts}")))
            .aria_selected(is_shown)
            .test_support()
            .track_focus(&focus)
            .w_full()
            .flex()
            .items_center()
            .gap(u(8.0))
            .px(u(8.0))
            .py(u(4.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .bg(rest)
            .hover(|style| style.bg(hovered))
            .active(|style| style.bg(pressed))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.go_to(Some(on_click.clone()), number, window, cx, |_, _, _| {});
            }))
            .on_key_down(cx.listener(move |this, event, window, cx| {
                if this.on_row_key((&on_key, number), event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(icon(sign, 14.0, tokens.text_secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().line_height(u(20.0)).child(title))
                    .child(
                        div()
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(tokens.text_secondary)
                            .child(facts),
                    ),
            );
        let row = match self.recordings.must_reveal && focus.is_focused(window) {
            true => reveal(row, &self.recordings.scroll),
            false => row.relative(),
        };
        let menu = row.entry_menu_of(
            cx.weak_entity(),
            None,
            move |this, window, cx| this.select_for_menu(&selected, number, window, cx),
            move |page, menu, _, cx| match &shown {
                Some(version) => version_menu(menu, page, &listed, version, true, cx),
                None => super::recordings::original_menu(menu, page, &listed, cx),
            },
        );
        div().w_full().flex_none().child(menu).into_any_element()
    }
}

/// What can be done with a version: for its row, and for the button beside the player, which has buttons for the
/// first ones.
pub(super) fn version_menu(
    menu: PopupMenu,
    page: &Entity<MediaPage>,
    session: &Session,
    version: &Version,
    is_row: bool,
    cx: &App,
) -> PopupMenu {
    let number = version.number;
    let session = Rc::new(session.clone());
    type Run = fn(&mut MediaPage, &Session, &Version, &mut Window, &mut Context<MediaPage>);
    let version_of = version.clone();
    let item = |item: PopupMenuItem, run: Run| {
        let (session, version) = (session.clone(), version_of.clone());
        does(page, item, move |page, window, cx| {
            run(page, &session, &version, window, cx)
        })
    };
    let this = page.read(cx);
    let player = this.player_of(&session.folder, cx);
    let player = player.filter(|player| player.version() == Some(number));
    let is_playing = player.is_some_and(|player| player.is_playing());
    let is_saving = this.services.exports.is_saving(&session.folder);
    let can_copy = this.can_copy(&session.folder, Some(number), cx);
    // Keys work on the row of what is shown, and not on the button.
    let key = |key: &'static BuiltinKey| key.shown(cx).filter(|_| is_row);
    let menu = match is_row {
        true => menu
            .item(item(
                keyed_item(
                    if is_playing { "Pause" } else { "Play" },
                    key(&builtin_keys::PLAY_CHOSEN),
                ),
                |page, session, version, window, cx| {
                    page.play(&session.folder, Some(version.number), window, cx);
                },
            ))
            .item(
                item(
                    keyed_item("Edit this version", key(&builtin_keys::EDIT_CHOSEN)),
                    |page, session, version, window, cx| {
                        page.edit_recording(&session.folder, Some(version.number), window, cx);
                    },
                )
                .disabled(version.edit.is_none()),
            ),
        false => menu,
    };
    menu.item(item(
        keyed_item("Rename\u{2026}", key(&builtin_keys::RENAME_VERSION)),
        |page, session, version, window, cx| {
            page.ask_to_rename(session, version.number, window, cx);
        },
    ))
    .item(
        item(
            PopupMenuItem::new("Save as\u{2026}"),
            |page, session, version, window, cx| {
                let (folder, number) = (&session.folder, Some(version.number));
                page.ask_player(folder, number, Soon::SaveAs, window, cx);
            },
        )
        .disabled(!can_copy),
    )
    .item(item(
        PopupMenuItem::new("Show in folder"),
        |page, session, version, _, cx| page.reveal_version(session, version, cx),
    ))
    .separator()
    .item(
        item(
            keyed_danger(
                "Delete version\u{2026}",
                key(&builtin_keys::DELETE_RECORDING),
            ),
            |page, session, version, window, cx| {
                page.ask_to_delete_version(session, version.number, window, cx);
            },
        )
        .disabled(is_saving),
    )
}
