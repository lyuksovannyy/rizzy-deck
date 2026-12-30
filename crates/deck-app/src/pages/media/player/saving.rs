//! What is kept of a recording that is edited: the changes, as a draft beside it, and the versions of it that there are.
//! The recording itself is never changed. A film of it is made by an [export](super::exporting), and how that goes on is
//! shown here.

use super::super::library::Session;
use super::editing::because;
use super::{PlayerRequest, Playing, RecordingPlayer, Status};
use crate::pages::recorder::widgets::{Titled as _, Tone, slim_note};
use crate::services::{Export, ExportState};
use crate::theme::u;
use crate::ui::percent;
use deck_recorder::takes::{Edit, EditsFile, OpenedTake, SaveProgress, TakeStore, Version};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;
use std::path::PathBuf;
use std::time::Duration;

/// How long drafts may take to be written before the recording is read again.
const LIMIT: Duration = Duration::from_secs(10);

/// How an export is doing, in a few words: "Exporting: 42 %, about 20 s left". `None` once it is through.
pub(in super::super) fn progress_words(state: &ExportState) -> Option<String> {
    Some(match state {
        ExportState::Waiting => "Waiting to be exported".into(),
        ExportState::Held => "Starts when the recording stops".into(),
        ExportState::Running(SaveProgress { done, left }) => {
            let done = percent(f64::from(*done));
            match left {
                Some(left) => format!("Exporting: {done}, about {} left", rough(*left)),
                None => format!("Exporting: {done}"),
            }
        }
        ExportState::Stopping => "Stopping\u{2026}".into(),
        ExportState::Failed(_) => "Not exported".into(),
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
    /// Whether changes are kept with the recording, so that nothing is lost by leaving it.
    pub(super) fn keeps_changes(&self) -> bool {
        !self.is_foreign()
            && !self.is_read_only
            && (self.store.as_ref()).is_none_or(TakeStore::keeps_edits)
    }

    /// An export of this recording has changed.
    pub(super) fn on_export(&self, export: &Export, cx: &mut Context<Self>) {
        // Beside a file that is played there may be a recording.
        if self.session().is_some() && export.folder == self.folder() {
            cx.notify();
        }
    }

    /// Reads what is beside the recording after a version was changed. If files were closed for that, everything is opened
    /// again.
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
        let (base, was_unchanged) = (self.edits.base, !self.is_changed());
        self.edits = opened.edits;
        let is_gone = |edits: &EditsFile, number| edits.version(number).is_none();
        if self.unsaved.base && !is_replaced {
            // It was chosen after that was written.
            self.edits.base = base.filter(|base| !is_gone(&self.edits, *base));
        }
        self.store = Some(opened.store);
        if let Ok(session) = session {
            self.playing = Playing::Recording(Box::new(session));
        }
        if is_replaced {
            // The changes are in the files now.
            self.editing = None;
            self.watched = None;
            self.edit = self.edits.draft.clone();
            (self.unsaved.draft, self.unsaved.base) = (false, false);
        } else if was_unchanged && base.is_some_and(|base| is_gone(&self.edits, base)) {
            // The version was deleted, and nobody has changed anything about it since. So its changes are not some
            // for the recording.
            self.editing = None;
            self.edit = Edit::default();
            self.unsaved.draft = true;
            self.tell_edit();
            self.changed(cx);
        }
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

    /// How the exports of this recording go on, and changes that were left.
    pub(super) fn render_exports(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let exports = self.services.exports.list().into_iter();
        let own = exports.filter(|export| export.folder == self.folder());
        let mut notes: Vec<AnyElement> = own
            .filter_map(|export| self.render_export(&export, cx))
            .collect();
        if self.has_leftover() {
            let what = match self.edits.base {
                Some(base) => format!("Your changes to {} are kept.", self.title_of(base)),
                None => "Your changes are kept. The recording is as it was.".to_owned(),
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
            notes.push(slim_note("kept-changes", Tone::Info, what, "", actions, cx));
        }
        notes
    }

    fn render_export(&self, export: &Export, cx: &Context<Self>) -> Option<AnyElement> {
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
                actions.push(again.on_click(act(|all, id| all.try_again(id))));
                actions.push(
                    button("dismiss-export", "Dismiss").on_click(act(|all, id| all.dismiss(id))),
                );
                (Tone::Problem, because(error))
            }
            ExportState::Stopping => (Tone::Info, String::new()),
            state => {
                if matches!(state, ExportState::Held) {
                    actions.push(
                        button("start-export", "Start now")
                            .on_click(act(|all, id| all.start_now(id))),
                    );
                }
                actions.push(
                    button("cancel-export", "Cancel").on_click(act(|all, id| all.cancel(id))),
                );
                (Tone::Info, String::new())
            }
        };
        // What went wrong is what matters most then.
        let matter = match fix.is_empty() {
            true => format!("{title}. {words}"),
            false => format!("Not exported: {title}. {fix}"),
        };
        let actions = div()
            .flex()
            .gap(u(4.0))
            .children(actions)
            .into_any_element();
        let name = ("export", id.number());
        Some(slim_note(name, tone, matter, "", Some(actions), cx))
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
        assert_eq!(running(0.42, None), "Exporting: 42 %");
        assert_eq!(running(0.42, Some(20)), "Exporting: 42 %, about 20 s left");
        assert_eq!(running(0.1, Some(150)), "Exporting: 10 %, about 3 min left");
        assert_eq!(running(0.1, Some(3601)), "Exporting: 10 %, about 2 h left");
        assert_eq!(progress_words(&ExportState::Cancelled), None);
    }
}
