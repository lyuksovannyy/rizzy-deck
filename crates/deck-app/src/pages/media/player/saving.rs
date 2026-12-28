//! Saving what was changed: as a version, in place, or as a copy somewhere else; and how that goes on.

use super::super::library::Session;
use super::editing::because;
use super::keys::{Press, hint, key_of};
use super::{PlayerRequest, Playing, RecordingPlayer, Status};
use crate::builtin_keys::BuiltinKey;
use crate::pages::recorder::widgets::{Titled as _, Tone, slim_note};
use crate::services::{Export, ExportState};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{confirm, icon, keyed_item, percent};
use deck_recorder::takes::{
    Edit, EditsFile, OpenedTake, SaveJob, SaveProgress, SaveTo, TakeStore, Version,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Why nothing can be saved while something is.
const IS_SAVING: &str = "Wait until the last save is finished";
/// The same when nothing would be in it.
const NOTHING_KEPT: &str = "Everything is left out";
/// How long drafts may take to be written before the recording is read again.
const LIMIT: Duration = Duration::from_secs(10);

/// A way to save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SaveAct {
    Version,
    InPlace,
    Elsewhere,
}

/// It as it is offered: for the button, its menu and its key.
#[derive(Debug, Clone)]
pub(super) struct SaveOffer {
    pub title: String,
    pub key: Option<&'static BuiltinKey>,
    pub act: SaveAct,
    /// Why it is impossible now.
    pub why_not: Option<&'static str>,
}

/// How a save is doing, in a few words: "Saving: 42 %, about 20 s left". `None` once it is through.
pub(in super::super) fn progress_words(state: &ExportState) -> Option<String> {
    Some(match state {
        ExportState::Waiting => "Waiting to be saved".into(),
        ExportState::Held => "Starts when the recording stops".into(),
        ExportState::Running(SaveProgress { done, left }) => {
            let done = percent(f64::from(*done));
            match left {
                Some(left) => format!("Saving: {done}, about {} left", rough(*left)),
                None => format!("Saving: {done}"),
            }
        }
        ExportState::Stopping => "Stopping\u{2026}".into(),
        ExportState::Failed(_) => "Not saved".into(),
        ExportState::Saved(_) | ExportState::Cancelled => return None,
    })
}

/// "20 s", "3 min".
fn rough(time: Duration) -> String {
    let seconds = time.as_secs().max(1);
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds.div_ceil(60)),
        _ => format!("{} h", seconds.div_ceil(3600)),
    }
}

impl RecordingPlayer {
    /// Whether something of this recording is being saved.
    pub(super) fn is_saving(&self) -> bool {
        self.services.exports.is_saving(self.folder())
    }

    /// Why no copy can be made, also not once the recording is read.
    pub fn why_not_copy(&self) -> Option<&'static str> {
        if self.has_failed() {
            Some("It cannot be played")
        } else {
            self.is_saving().then_some(IS_SAVING)
        }
    }

    /// Says why the copy that was asked for is not made.
    pub(super) fn refuse_copy(&self) {
        let why = self.copy_offer().why_not.unwrap_or("Try again");
        let notify = &self.services.notify;
        notify.error("The copy was not saved", format!("{why}."));
    }

    /// What stands in the way of saving anything.
    pub(super) fn why_not_now(&self) -> Option<&'static str> {
        let is_read = self.original.is_some() && self.store.is_some();
        self.why_not_copy().or_else(|| {
            let is_open = is_read && self.status == Status::Ready;
            (!is_open).then_some("The recording is not open yet")
        })
    }

    /// Why nothing can be saved with this recording at all.
    pub(super) fn why_not_kept(&self) -> Option<&'static str> {
        let keeps = (self.store.as_ref()).is_none_or(TakeStore::keeps_edits);
        if self.is_foreign() {
            Some("This recording belongs to the call recorder")
        } else {
            (!keeps).then_some("Nothing can be saved with this recording")
        }
    }

    /// The same for what is saved with the recording.
    fn why_not_here(&self) -> Option<&'static str> {
        if let Some(why_not) = self.why_not_kept() {
            Some(why_not)
        } else if !self.is_editing() || self.edit == self.saved_edit() {
            Some("Nothing is changed")
        } else if !self.keeps_something() {
            Some(NOTHING_KEPT)
        } else {
            self.why_not_now()
        }
    }

    pub(super) fn version_offer(&self) -> SaveOffer {
        SaveOffer {
            title: format!("Save as v{}", self.edits.next_version),
            key: key_of(Press::SaveVersion),
            act: SaveAct::Version,
            why_not: self.why_not_here(),
        }
    }

    /// Every way to save, the usual one first.
    pub(super) fn save_offers(&self) -> Vec<SaveOffer> {
        let over = match self.edits.base {
            Some(base) => self.title_of(base),
            None => "the original".to_owned(),
        };
        let mut offers = Vec::new();
        if !self.is_foreign() {
            offers.push(self.version_offer());
            offers.push(SaveOffer {
                title: format!("Save in place, over {over}\u{2026}"),
                key: None,
                act: SaveAct::InPlace,
                why_not: self.why_not_here(),
            });
        }
        offers.push(self.copy_offer());
        offers
    }

    pub(super) fn copy_offer(&self) -> SaveOffer {
        SaveOffer {
            title: "Save as\u{2026}".into(),
            key: key_of(Press::SaveAs),
            act: SaveAct::Elsewhere,
            why_not: self
                .why_not_now()
                .or_else(|| (self.is_editing() && !self.keeps_something()).then_some(NOTHING_KEPT)),
        }
    }

    /// Does it, whoever asked for it. False if it is impossible now.
    pub(super) fn save_with(
        &mut self,
        act: SaveAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut offers = self.save_offers().into_iter();
        let offer = offers.find(|offer| offer.act == act);
        if offer.is_none_or(|offer| offer.why_not.is_some()) {
            return false;
        }
        match act {
            SaveAct::Version => self.save_version(cx),
            SaveAct::InPlace => self.ask_to_replace(window, cx),
            SaveAct::Elsewhere => self.ask_where(window, cx),
        }
        true
    }

    pub(super) fn save_version(&mut self, cx: &mut Context<Self>) {
        let title = format!("v{} of {}", self.edits.next_version, self.name());
        self.start_saving(title, SaveTo::NewVersion, true, cx);
    }

    /// The name of the recording.
    fn name(&self) -> String {
        self.title()
    }

    fn ask_to_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let base = self.edits.base;
        let (title, text, ok) = match base {
            Some(base) => {
                let version = self.title_of(base);
                (
                    format!("Overwrite {version}?"),
                    format!(
                        "The files of {version} are overwritten with the changed ones. This cannot be undone. \
                         The original and the other versions stay as they are."
                    ),
                    format!("Overwrite {version}"),
                )
            }
            None => {
                let mut text =
                    "The original files are overwritten with the changed ones, and what \
                                was cut off or left out is gone. This cannot be undone."
                        .to_owned();
                if !self.edits.versions.is_empty() {
                    text.push_str(
                        " Its versions stay, but they can no longer be edited, only played.",
                    );
                }
                (
                    "Overwrite the original recording?".to_owned(),
                    text,
                    "Overwrite the original".to_owned(),
                )
            }
        };
        let player = cx.weak_entity();
        confirm(title, text, ok, window, cx, move |_, cx| {
            // Fails when the player is gone.
            let _ = player.update(cx, |player, cx| {
                // Something may have changed while it was asked.
                if player.edits.base != base || player.why_not_here().is_some() {
                    return;
                }
                let name = match base {
                    Some(base) => format!("{} of {}", player.title_of(base), player.name()),
                    None => player.name(),
                };
                player.start_saving(name, SaveTo::InPlace { version: base }, true, cx);
            });
        });
    }

    /// Asks for a name and a folder for a copy of what is played or edited.
    fn ask_where(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut name = self.folder_name();
        if let Some(version) = self.version() {
            name = format!("{name} {}", self.title_of(version));
        } else if self.is_editing() && !self.edit.is_empty() {
            name.push_str(" edited");
        }
        let parts = |parts: usize| parts.max(1);
        let take = self.take.as_ref();
        let files = take.map_or(1, |take| {
            let is_kept = |id: &str| !self.is_editing() || self.edit.is_kept(id, None);
            let videos = take.tiles.iter().filter(|tile| is_kept(&tile.id));
            let videos = videos.map(|tile| parts(tile.parts.len()));
            let sounds = take.sounds.iter().filter(|sound| sound.in_tile.is_none());
            let sounds = sounds.filter(|sound| is_kept(&sound.id));
            let sounds = sounds.map(|sound| parts(sound.parts.len()));
            videos.chain(sounds).sum::<usize>()
        });
        let folder = self.settings.save_folder.clone();
        let folder = folder.filter(|folder| folder.is_dir()).or_else(|| {
            let output: deck_recorder::RecorderSettings = self.services.settings.get();
            // Beside the recordings, and not among them.
            Some(output.output_folder().parent()?.to_owned())
        });
        let folder = folder.unwrap_or_else(|| std::env::home_dir().unwrap_or_default());
        let form = cx.new(|cx| SaveAs {
            name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
            folder,
            files,
            problem: None,
        });
        let (player, focused) = (cx.weak_entity(), Cell::new(false));
        window.open_alert_dialog(cx, move |dialog, window, cx| {
            if !focused.replace(true) {
                let name = form.read(cx).name.clone();
                name.update(cx, |name, cx| {
                    name.focus(window, cx);
                    name.select_all(window, cx);
                });
            }
            let (player, asked) = (player.clone(), form.clone());
            dialog
                .title("Save as")
                .confirm()
                .ok_text("Save")
                .cancel_text("Cancel")
                .child(form.clone())
                .on_ok(move |_, _, cx| {
                    let Some((folder, name)) = asked.update(cx, SaveAs::answer) else {
                        return false;
                    };
                    // Fails when the player is gone, and then there is nothing to save.
                    let _ = player.update(cx, |player, cx| player.save_copy(folder, name, cx));
                    true
                })
        });
    }

    fn save_copy(&mut self, folder: PathBuf, name: String, cx: &mut Context<Self>) {
        self.settings.save_folder = Some(folder.clone());
        self.unsaved.settings = true;
        let title = format!("\u{201c}{name}\u{201d}");
        let to = SaveTo::Elsewhere { folder, name };
        self.start_saving(title, to, self.is_editing(), cx);
    }

    /// Saves the changes, or what is watched as it is.
    fn start_saving(
        &mut self,
        title: String,
        to: SaveTo,
        has_changes: bool,
        cx: &mut Context<Self>,
    ) {
        // An edit counts from the recording. A version that is only watched is copied from its own files, without
        // encoding them again.
        let (take, edit) = match (has_changes, self.watched) {
            (true, _) => (self.original.clone(), self.edit.clone()),
            (false, Some(_)) => (self.take.clone(), Edit::default()),
            (false, None) => (self.original.clone(), Edit::default()),
        };
        let copied = self.watched.filter(|_| !has_changes);
        let copied = copied.and_then(|number| self.edits.version(number).cloned());
        let (Some(store), Some(take)) = (self.store.clone(), take) else {
            return;
        };
        self.is_used = true;
        // The save waits for the draft, which is compared with what was saved.
        self.unsaved.draft |= has_changes;
        self.save();
        if has_changes && !matches!(to, SaveTo::Elsewhere { .. }) {
            self.on_its_way = Some(edit.clone());
        }
        let edit = Arc::new(edit);
        let job = SaveJob {
            store,
            take,
            copied,
            edit,
            to,
        };
        self.services.playback.save(title, job);
        self.follow_lock(cx);
        cx.emit(PlayerRequest::Changed);
        cx.notify();
    }

    /// A save of this recording has changed.
    pub(super) fn on_export(&mut self, export: &Export, cx: &mut Context<Self>) {
        // Beside a file that is played there may be a recording.
        if self.session().is_none() || export.folder != self.folder() {
            return;
        }
        if export.state.is_over() {
            if !matches!(export.state, ExportState::Saved(_)) {
                self.on_its_way = None;
            }
            self.look_again(cx);
        } else {
            self.follow_lock(cx);
        }
        cx.notify();
    }

    /// Reads what is beside the recording after a save. If its files are others now, or were closed for that,
    /// everything is opened again.
    pub(super) fn look_again(&mut self, cx: &mut Context<Self>) {
        let playback = self.services.playback.clone();
        let (folder, is_foreign) = (self.folder().to_owned(), self.is_foreign());
        let found = cx.background_spawn(async move {
            playback.finish_views(Some(&folder), LIMIT);
            let opened = TakeStore::open(&folder, is_foreign);
            (Session::load(folder, is_foreign), opened)
        });
        self._look = Some(cx.spawn(async move |this, cx| {
            let (session, opened) = found.await;
            // Fails when the player is gone.
            let _ = this.update(cx, |this, cx| this.looked_again(session, opened, cx));
        }));
    }

    fn looked_again(
        &mut self,
        session: Result<Session, String>,
        opened: OpenedTake,
        cx: &mut Context<Self>,
    ) {
        if self.store.is_none() {
            // It is being deleted, or read for the first time.
            return;
        }
        let is_replaced = self.store.as_ref() != Some(&opened.store);
        let was_closed = match &self.open {
            Some(open) => open.player.ended().is_disconnected(),
            None => self.is_shown && self.status != Status::Ready,
        };
        let (base, was_saved) = (self.edits.base, self.edit == self.saved_edit());
        self.edits = opened.edits;
        let is_gone = |edits: &EditsFile, number| edits.version(number).is_none();
        if self.unsaved.base && !is_replaced {
            // It was chosen after that was written.
            self.edits.base = base.filter(|base| !is_gone(&self.edits, *base));
        }
        self.store = Some(opened.store);
        if !self.is_saving() {
            self.on_its_way = None;
        }
        if let Ok(session) = session {
            self.playing = Playing::Recording(Box::new(session));
        }
        if is_replaced {
            // The changes are in the files now.
            self.editing = None;
            self.watched = None;
            self.edit = self.edits.draft.clone();
            (self.unsaved.draft, self.unsaved.base) = (false, false);
        } else if was_saved && base.is_some_and(|base| is_gone(&self.edits, base)) {
            // The version was deleted, and nobody has changed anything about it since. So its changes are not some
            // for the recording.
            self.editing = None;
            self.edit = Edit::default();
            self.unsaved.draft = true;
            self.tell_edit();
            self.changed(cx);
        }
        self.is_locked = false;
        self.follow_lock(cx);
        let watched = self.watched;
        if watched.is_some_and(|number| is_gone(&self.edits, number)) {
            self.watched = None;
            self.reopen(Duration::ZERO, cx);
        } else if is_replaced || was_closed {
            let at = if is_replaced {
                Duration::ZERO
            } else {
                self.position
            };
            self.reopen(at, cx);
        }
        cx.emit(PlayerRequest::Changed);
        cx.notify();
    }

    // Versions

    /// The versions, once it is known which there are.
    pub fn versions(&self) -> Option<&[Version]> {
        self.store.as_ref().map(|_| &self.edits.versions[..])
    }

    /// What to open of what is played with another program: its video, or the folder if there are several files.
    pub fn target(&self) -> Option<PathBuf> {
        let take = self.take.as_ref()?;
        let program = take.tile(deck_recorder::takes::PROGRAM);
        let program = program.and_then(|tile| tile.parts.first());
        Some(program.map_or_else(|| take.folder.clone(), |part| part.file.clone()))
    }

    /// Plays this version, or the recording.
    pub fn watch(&mut self, version: Option<u32>, cx: &mut Context<Self>) {
        self.is_used = true;
        self.editing = None;
        self.soon = None;
        if self.watched != version {
            self.watched = version;
            self.reopen(Duration::ZERO, cx);
        } else {
            self.tell_edit();
        }
        cx.emit(PlayerRequest::Changed);
        cx.notify();
    }

    pub fn rename_version(&mut self, number: u32, name: String, cx: &mut Context<Self>) {
        self.change_versions("The version was not renamed", cx, move |_, store| {
            Ok(store.rename_version(number, Some(name))?)
        });
    }

    /// Deletes a version for good. What is changed about it stays, and counts for the recording.
    pub fn delete_version(&mut self, number: u32, cx: &mut Context<Self>) {
        self.change_versions("The version was not deleted", cx, move |playback, store| {
            playback.delete_version(store, number)
        });
    }

    fn change_versions(
        &mut self,
        problem: &'static str,
        cx: &mut Context<Self>,
        change: impl FnOnce(
            &crate::services::Playback,
            &TakeStore,
        ) -> Result<
            Option<deck_recorder::takes::EditsFile>,
            crate::services::PlaybackError,
        > + Send
        + 'static,
    ) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.is_used = true;
        let playback = self.services.playback.clone();
        let changed = cx.background_spawn(async move {
            playback.finish_views(Some(store.folder()), LIMIT);
            change(&playback, &store)
        });
        cx.spawn(async move |this, cx| {
            let changed = changed.await;
            // Fails when the player is gone.
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = changed {
                    this.services.notify.error(problem, because(&error));
                }
                // Also after an error: the files may have been closed for it.
                this.look_again(cx);
            });
        })
        .detach();
    }

    // Drawing

    /// The button that saves a version, with the other ways in its menu.
    pub(super) fn render_save_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let offers = self.save_offers();
        let main = offers[0].clone();
        let act = main.act;
        let why = main.why_not.map_or_else(
            || {
                let press = match act {
                    SaveAct::Elsewhere => Press::SaveAs,
                    _ => Press::SaveVersion,
                };
                hint("Keeps the recording as it is", press, cx)
            },
            ToOwned::to_owned,
        );
        let save = Button::new("save-version")
            .primary()
            .small()
            .title(main.title)
            .disabled(main.why_not.is_some())
            .tooltip(why)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if !event.is_keyboard() {
                    this.focus.focus(window, cx);
                }
                this.save_with(act, window, cx);
            }));
        let player = cx.weak_entity();
        let more = Button::new("save-menu")
            .outline()
            .small()
            .icon(icon("chevron-down", 14.0, cx.tokens().text_secondary))
            .tooltip("Other ways to save")
            .accessibility_label("Other ways to save")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                save_menu(menu, &player, cx)
            });
        div()
            .flex_none()
            .flex()
            .gap(u(2.0))
            .child(save)
            .child(more)
            .into_any_element()
    }

    /// How the saves of this recording go on, and changes that were left without being saved.
    pub(super) fn render_saves(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let exports = self.services.exports.list().into_iter();
        let own = exports.filter(|export| export.folder == self.folder());
        let mut notes: Vec<AnyElement> = own
            .filter_map(|export| self.render_save(&export, cx))
            .collect();
        if self.has_leftover() {
            let what = match self.edits.base {
                Some(base) => format!("Changes to {} are not saved yet.", self.title_of(base)),
                None => "Changes to the original are not saved yet.".to_owned(),
            };
            let base = self.edits.base;
            let actions = div()
                .flex()
                .gap(u(4.0))
                .child(
                    Button::new("discard-changes")
                        .ghost()
                        .small()
                        .title("Discard")
                        .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                )
                .child(
                    Button::new("go-on-editing")
                        .outline()
                        .small()
                        .title("Go on editing")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.focus.focus(window, cx);
                            this.begin_editing(base, cx);
                        })),
                );
            let actions = Some(actions.into_any_element());
            notes.push(slim_note(
                "unsaved-changes",
                Tone::Info,
                what,
                "",
                actions,
                cx,
            ));
        }
        notes
    }

    fn render_save(&self, export: &Export, cx: &Context<Self>) -> Option<AnyElement> {
        let words = progress_words(&export.state)?;
        let id = export.id;
        let title = &export.title;
        let button = |name: &'static str, title: &'static str| {
            Button::new((name, id.number()))
                .ghost()
                .small()
                .title(title)
        };
        let mut actions = Vec::new();
        let exports = &self.services.exports;
        let act = |act: fn(&crate::services::Exports, crate::services::ExportId)| {
            let exports = exports.clone();
            cx.listener(move |_, _: &ClickEvent, _, cx| {
                act(&exports, id);
                cx.emit(PlayerRequest::Changed);
                cx.notify();
            })
        };
        let (tone, fix) = match &export.state {
            ExportState::Failed(error) => {
                let again = button("try-again", "Try again");
                if !export.is_in_place {
                    actions.push(again.on_click(act(|all, id| all.try_again(id))));
                } else if self.is_editing() && self.edits.base.is_none() {
                    // Something may have been changed since then, which would be lost. So it is asked about again, and
                    // what is saved is what is seen.
                    actions.push(again.on_click(cx.listener(move |this, _, window, cx| {
                        this.services.exports.dismiss(id);
                        this.focus.focus(window, cx);
                        this.save_with(SaveAct::InPlace, window, cx);
                        cx.notify();
                    })));
                }
                actions.push(
                    button("dismiss-save", "Dismiss").on_click(act(|all, id| all.dismiss(id))),
                );
                (Tone::Problem, because(error))
            }
            ExportState::Stopping => (Tone::Info, String::new()),
            state => {
                if matches!(state, ExportState::Held) {
                    actions.push(
                        button("start-save", "Start now")
                            .on_click(act(|all, id| all.start_now(id))),
                    );
                }
                actions
                    .push(button("cancel-save", "Cancel").on_click(act(|all, id| all.cancel(id))));
                (Tone::Info, String::new())
            }
        };
        // What went wrong is what matters most then.
        let matter = match fix.is_empty() {
            true => format!("{title}. {words}"),
            false => format!("Not saved: {title}. {fix}"),
        };
        let actions = div()
            .flex()
            .gap(u(4.0))
            .children(actions)
            .into_any_element();
        let name = ("save", id.number());
        Some(slim_note(name, tone, matter, "", Some(actions), cx))
    }
}

/// The ways to save, for the menu of the button.
fn save_menu(menu: PopupMenu, player: &WeakEntity<RecordingPlayer>, cx: &App) -> PopupMenu {
    let Some(alive) = player.upgrade() else {
        return menu;
    };
    let offers = alive.read(cx).save_offers();
    offers.into_iter().fold(menu, |menu, offer| {
        let item: PopupMenuItem = keyed_item(offer.title, offer.key.and_then(|key| key.shown(cx)));
        let player = player.clone();
        menu.item(
            item.disabled(offer.why_not.is_some())
                .on_click(move |_, window, cx| {
                    // Fails when the player is gone.
                    let _ = player.update(cx, |player, cx| {
                        player.focus.focus(window, cx);
                        player.save_with(offer.act, window, cx);
                    });
                }),
        )
    })
}

/// The question where a copy goes.
struct SaveAs {
    name: Entity<InputState>,
    folder: PathBuf,
    /// How many files it will be.
    files: usize,
    problem: Option<SharedString>,
}

impl SaveAs {
    /// The folder and the name, if both are there.
    fn answer(&mut self, cx: &mut Context<Self>) -> Option<(PathBuf, String)> {
        let name = self.name.read(cx).value().trim().to_owned();
        let problem = if name.is_empty() {
            Some("Give it a name.")
        } else if !self.folder.is_dir() {
            Some("This folder is not there.")
        } else {
            None
        };
        self.problem = problem.map(Into::into);
        cx.notify();
        problem.is_none().then(|| (self.folder.clone(), name))
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Save here".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = match answer.await {
                Ok(Ok(Some(mut folders))) => folders.pop(),
                Ok(Err(error)) => {
                    let problem = format!("The folders cannot be shown: {error}");
                    // Fails when the question is gone.
                    let _ = this.update(cx, |this, cx| {
                        this.problem = Some(problem.into());
                        cx.notify();
                    });
                    None
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => None,
            };
            if let Some(folder) = chosen {
                let _ = this.update(cx, |this, cx| {
                    (this.folder, this.problem) = (folder, None);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Render for SaveAs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let folder = SharedString::from(self.folder.display().to_string());
        let about = match self.files {
            1 => "It becomes one file with this name.".to_owned(),
            n => format!("Its {n} files go into a new folder with this name."),
        };
        let small = |words: SharedString, color: Hsla| {
            div()
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(color)
                .child(words)
        };
        div()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .child(
                Input::new(&self.name)
                    .id("copy-name")
                    .aria_label("Name")
                    .text_size(u(text::BODY)),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(u(28.0))
                            .px(u(8.0))
                            .rounded(px(radius::CONTROL))
                            .bg(tokens.raised)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .text_size(u(text::BODY))
                            .line_height(u(28.0))
                            .child(folder.clone()),
                    )
                    .child(
                        Button::new("choose-folder")
                            .outline()
                            .small()
                            .title("Choose folder\u{2026}")
                            .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
                    ),
            )
            .child(small(about.into(), tokens.text_secondary))
            .children(
                self.problem
                    .clone()
                    .map(|problem| small(problem, tokens.danger)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn progress_is_said_in_a_few_words() {
        let running = |done, left: Option<u64>| {
            let left = left.map(Duration::from_secs);
            progress_words(&ExportState::Running(SaveProgress { done, left })).unwrap()
        };
        assert_eq!(running(0.42, None), "Saving: 42 %");
        assert_eq!(running(0.42, Some(20)), "Saving: 42 %, about 20 s left");
        assert_eq!(running(0.1, Some(150)), "Saving: 10 %, about 3 min left");
        assert_eq!(running(0.1, Some(3601)), "Saving: 10 %, about 2 h left");
        assert_eq!(progress_words(&ExportState::Cancelled), None);
    }
}
