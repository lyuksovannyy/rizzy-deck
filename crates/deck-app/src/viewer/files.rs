//! What the viewer does with the file that is shown, and the way back: into the trash, another name.
//!
//! Nothing of it asks, unless a file would be gone for good. What was done last is taken back first, for as long as the
//! window is open.

use super::{Files, LONG_NOTE, State, ViewerView};
use crate::services::viewer::Item;
use crate::services::{Known, RenameError, Services, Undo, sentence};
use crate::shell;
use crate::ui::{Removed, ask_name, confirm};
use deck_media::save::SaveError;
use deck_media::trash::{TrashError, Trashed};
use deck_media::{Source, folder, names};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a note stays that has a way back.
pub(super) const UNDO_NOTE: Duration = Removed::<()>::PATIENCE;

/// Why a file of a recording is left alone.
pub(super) const OF_RECORDING: &str = "This file belongs to a recording.";

/// Something that can be taken back.
#[derive(Clone)]
pub(super) enum WayBack {
    Deleted {
        item: Item,
        trashed: Trashed,
        /// Its place in a list that was given.
        at: usize,
    },
    /// Another picture has taken its place.
    Replaced {
        item: Item,
        undo: Box<Undo>,
        /// It was a file in the way of a copy, and not the one that was edited.
        is_beside: bool,
    },
}

impl WayBack {
    /// What it is called in the menu.
    pub fn title(&self) -> String {
        match self {
            Self::Deleted { item, .. } => {
                format!("Bring Back \u{201c}{}\u{201d}", item.source.name())
            }
            Self::Replaced { item, .. } => {
                format!("Bring Back the Old \u{201c}{}\u{201d}", item.source.name())
            }
        }
    }

    /// Whether it is about another file than the one that is edited.
    pub fn is_beside(&self) -> bool {
        matches!(
            self,
            Self::Replaced {
                is_beside: true,
                ..
            }
        )
    }
}

/// Why nothing became of deleting a file.
enum NotDeleted {
    OfRecording,
    Trash(TrashError),
}

impl From<TrashError> for NotDeleted {
    fn from(error: TrashError) -> Self {
        Self::Trash(error)
    }
}

impl ViewerView {
    // What is known

    /// Finds out what there is to know about the current file besides what is in it.
    pub(super) fn look_up(&mut self, cx: &mut Context<Self>) {
        let file = self.file().map(Path::to_owned);
        if self.known.as_ref().map(|(known, _)| known) != file.as_ref() {
            self.known = None;
        }
        if file.is_none() {
            self.versions.clear();
        }
        self.looking = file.map(|file| {
            let edits = Services::global(cx).edits.clone();
            let asked = file.clone();
            let look = cx.background_spawn(async move { edits.look_up(&asked) });
            cx.spawn(async move |this, cx| {
                let known = look.await;
                // Fails when the viewer is gone.
                let _ = this.update(cx, |this, cx| {
                    if this.file() == Some(&*file) {
                        this.versions.clone_from(&known.versions);
                        this.known = Some((file, known));
                        cx.notify();
                    }
                });
            })
        });
    }

    /// What is known about the current file, once somebody has looked.
    pub(super) fn known(&self) -> Option<&Known> {
        self.known.as_ref().map(|(_, known)| known)
    }

    /// Why the current file is not to be changed, if that is so.
    pub(super) fn why_not_touch(&self) -> Option<&'static str> {
        let known = self.known()?;
        known.recording.is_some().then_some(OF_RECORDING)
    }

    // Deleting

    pub(super) fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.current.clone() else {
            return;
        };
        let Some(file) = item.source.file().map(Path::to_owned) else {
            return;
        };
        if self.is_moving || self.is_gone() || self.editing.is_some() {
            return;
        }
        if let Some(why) = self.why_not_touch() {
            return self.say(why, cx);
        }
        self.is_moving = true;
        // A player has it open, which Windows minds.
        let was_clip = self.clip.is_some();
        if was_clip {
            self.leave();
            self.state = State::Loading { is_late: false };
        }
        let edits = Services::global(cx).edits.clone();
        let busy = edits.begin();
        let done = cx.background_spawn(async move {
            let _busy = busy;
            if edits.look_up(&file).recording.is_some() {
                return Err(NotDeleted::OfRecording);
            }
            Ok(edits.trash_file(&file)?)
        });
        let (view, window) = (cx.weak_entity(), window.window_handle());
        let work = async move |cx: &mut AsyncApp| {
            let done = done.await;
            // Both fail when the window is gone.
            let _ = window.update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.is_moving = false;
                    let error = match done {
                        Ok(trashed) => return view.deleted(item, Some(trashed), cx),
                        Err(error) => error,
                    };
                    if was_clip && view.current.as_ref() == Some(&item) {
                        view.go_to(item.clone(), cx);
                    }
                    match error {
                        NotDeleted::OfRecording => view.say(OF_RECORDING, cx),
                        NotDeleted::Trash(TrashError::NoTrash) => {
                            view.ask_to_delete(item, window, cx);
                        }
                        NotDeleted::Trash(error) => {
                            log::warn!("a file did not get into the trash: {error}");
                            let why = sentence(&error.to_string());
                            let words = format!("The file was not deleted. {why}");
                            view.say_for(words, LONG_NOTE, cx);
                        }
                    }
                });
            });
        };
        shell::spawn_unseen(work, cx);
    }

    /// Without a trash there is no way back, so this asks.
    fn ask_to_delete(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let name = item.source.name();
        let view = cx.weak_entity();
        confirm(
            format!("Delete \u{201c}{name}\u{201d} for good?"),
            "This drive has no trash, so the file can't be brought back.",
            "Delete for Good",
            window,
            cx,
            move |_, cx| {
                // Fails when the viewer is gone.
                let _ = view.update(cx, |view, cx| view.delete_for_good(item.clone(), cx));
            },
        );
    }

    fn delete_for_good(&mut self, item: Item, cx: &mut Context<Self>) {
        let Some(file) = item.source.file().map(Path::to_owned) else {
            return;
        };
        if self.current.as_ref() == Some(&item) && self.clip.is_some() {
            self.leave();
            self.state = State::Loading { is_late: false };
        }
        let busy = Services::global(cx).edits.begin();
        let done = cx.background_spawn(async move {
            let _busy = busy;
            std::fs::remove_file(file)
        });
        let view = cx.weak_entity();
        let work = async move |cx: &mut AsyncApp| {
            let done = done.await;
            // Fails when the viewer is gone.
            let _ = view.update(cx, |view, cx| match done {
                Ok(()) => view.deleted(item, None, cx),
                Err(error) => {
                    if view.current.as_ref() == Some(&item) {
                        view.go_to(item, cx);
                    }
                    let why = sentence(&error.to_string());
                    view.say_for(format!("The file was not deleted. {why}"), LONG_NOTE, cx);
                }
            });
        };
        shell::spawn_unseen(work, cx);
    }

    /// Goes on after a file has gone. It may not be the current one any more.
    fn deleted(&mut self, item: Item, trashed: Option<Trashed>, cx: &mut Context<Self>) {
        let is_current = self.current.as_ref() == Some(&item);
        let next = match is_current {
            true => self.neighbor(1).or_else(|| self.neighbor(-1)),
            false => None,
        };
        let mut at = 0;
        match &mut self.files {
            Files::Given(items) => {
                at = items.iter().position(|it| *it == item).unwrap_or(0);
                items.retain(|it| *it != item);
            }
            Files::Folder(Some(files)) => files.retain(|it| Some(&**it) != item.source.file()),
            Files::Folder(None) => {}
        }
        self.held.retain(|held| held.source != item.source);
        if let Some(file) = item.source.file() {
            Services::global(cx).recent.remove(file);
        }
        if is_current {
            match next {
                Some(next) => self.go_to(next, cx),
                None => {
                    self.leave();
                    self.current = None;
                    self.shown = None;
                    self.state = State::Empty;
                    self.look_up(cx);
                }
            }
        }
        let name = item.source.name();
        match trashed {
            Some(trashed) => {
                self.ways.push(WayBack::Deleted { item, trashed, at });
                self.say_with_undo(format!("Moved \u{201c}{name}\u{201d} to the trash"), cx);
            }
            None => self.say(format!("Deleted \u{201c}{name}\u{201d}"), cx),
        }
    }

    // Taking back

    /// Takes back what was done last to a file.
    pub(super) fn take_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_moving {
            return;
        }
        // While something is edited only what is not about it is taken back.
        let is_editing = self.editing.is_some();
        if is_editing && !self.ways.last().is_some_and(WayBack::is_beside) {
            return;
        }
        let Some(way) = self.ways.pop() else {
            return;
        };
        self.note = None;
        match way {
            WayBack::Deleted { item, trashed, at } => self.bring_back(item, trashed, at, cx),
            WayBack::Replaced {
                item,
                undo,
                is_beside,
            } => self.bring_old_back(item, undo, is_beside, false, window, cx),
        }
        cx.notify();
    }

    /// Puts the file back that was replaced. If somebody has changed the new one since, it asks first.
    fn bring_old_back(
        &mut self,
        item: Item,
        undo: Box<Undo>,
        is_beside: bool,
        is_agreed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_moving = true;
        let edits = Services::global(cx).edits.clone();
        let (busy, back) = (edits.begin(), undo.clone());
        let done = cx.background_spawn(async move {
            let _busy = busy;
            edits.undo_replaced(&back, is_agreed)
        });
        let (view, window) = (cx.weak_entity(), window.window_handle());
        let work = async move |cx: &mut AsyncApp| {
            let done = done.await;
            // Both fail when the window is gone.
            let _ = window.update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.is_moving = false;
                    let name = item.source.name();
                    let way = WayBack::Replaced {
                        item: item.clone(),
                        undo: undo.clone(),
                        is_beside,
                    };
                    let words = match done {
                        Ok(()) => {
                            view.held.retain(|held| held.source != item.source);
                            if !is_beside && view.editing.is_none() {
                                view.show_beside(item, cx);
                            }
                            let words = format!("The old \u{201c}{name}\u{201d} is back");
                            return view.say(words, cx);
                        }
                        Err(SaveError::Changed) => {
                            view.ways.push(way);
                            let title = format!("Bring back the old \u{201c}{name}\u{201d}?");
                            let text = "The new one was changed since. It goes to the trash.";
                            let view = cx.weak_entity();
                            return confirm(
                                title,
                                text,
                                "Bring Back",
                                window,
                                cx,
                                move |window, cx| {
                                    let (item, undo) = (item.clone(), undo.clone());
                                    // Fails when the viewer is gone.
                                    let _ = view.update(cx, |view, cx| {
                                        if view.is_moving {
                                            return;
                                        }
                                        view.ways.pop();
                                        view.bring_old_back(
                                            item, undo, is_beside, true, window, cx,
                                        );
                                    });
                                },
                            );
                        }
                        Err(error) => {
                            log::warn!("a replaced file did not come back: {error}");
                            // It may be possible later.
                            view.ways.push(way);
                            let why = sentence(&error.to_string());
                            format!("The old \u{201c}{name}\u{201d} is not back. {why}")
                        }
                    };
                    view.say_for(words, LONG_NOTE, cx);
                });
            });
        };
        shell::spawn_unseen(work, cx);
    }

    /// Shows a file that belongs beside the current one, also if that is not in the list that was given.
    pub(super) fn show_beside(&mut self, item: Item, cx: &mut Context<Self>) {
        self.add_file(&item, self.position().unwrap_or(0));
        self.go_to(item, cx);
    }

    fn bring_back(&mut self, item: Item, trashed: Trashed, at: usize, cx: &mut Context<Self>) {
        self.is_moving = true;
        let busy = Services::global(cx).edits.begin();
        let restore = trashed.clone();
        let done = cx.background_spawn(async move {
            let _busy = busy;
            restore.restore()
        });
        let view = cx.weak_entity();
        let work = async move |cx: &mut AsyncApp| {
            let done = done.await;
            // Fails when the viewer is gone.
            let _ = view.update(cx, |view, cx| {
                view.is_moving = false;
                let name = item.source.name();
                let words = match done {
                    Ok(()) => {
                        view.add_file(&item, at);
                        view.go_to(item, cx);
                        return view.say(format!("\u{201c}{name}\u{201d} is back"), cx);
                    }
                    Err(TrashError::NotInTrash) => {
                        format!("\u{201c}{name}\u{201d} is not in the trash any more")
                    }
                    Err(error) => {
                        log::warn!("a file did not come back from the trash: {error}");
                        // It is still there, so there is another try.
                        view.ways.push(WayBack::Deleted { item, trashed, at });
                        let why = sentence(&error.to_string());
                        format!("\u{201c}{name}\u{201d} is still in the trash. {why}")
                    }
                };
                view.say_for(words, LONG_NOTE, cx);
            });
        };
        shell::spawn_unseen(work, cx);
    }

    /// Has a file among those that are gone through.
    pub(super) fn add_file(&mut self, item: &Item, at: usize) {
        match &mut self.files {
            Files::Given(items) if !items.contains(item) => {
                items.insert(at.min(items.len()), item.clone());
            }
            Files::Folder(Some(files)) => {
                let Some(file) = item.source.file() else {
                    return;
                };
                // Another folder may be open by now.
                let is_here = files.iter().all(|other| other.parent() == file.parent());
                if is_here && !files.iter().any(|other| other == file) {
                    let at = files.partition_point(|other| folder::compare(other, file).is_lt());
                    files.insert(at, file.to_owned());
                }
            }
            _ => {}
        }
    }

    // Another name

    pub(super) fn ask_new_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.file().map(Path::to_owned) else {
            return;
        };
        if self.is_gone() || self.editing.is_some() {
            return;
        }
        if let Some(why) = self.why_not_touch() {
            return self.say(why, cx);
        }
        let view = cx.weak_entity();
        ask_name(
            "Rename",
            "The type stays the same if you leave out its ending.",
            "Rename",
            names::shown(&file),
            window,
            cx,
            move |name, _, cx| {
                // Fails when the viewer is gone.
                let _ = view.update(cx, |view, cx| view.rename(file.clone(), name, cx));
            },
        );
    }

    fn rename(&mut self, file: PathBuf, name: String, cx: &mut Context<Self>) {
        // Its name in the field may not be the whole truth, if it is not Unicode.
        if self.is_moving || name == names::shown(&file) {
            return;
        }
        self.is_moving = true;
        let edits = Services::global(cx).edits.clone();
        let busy = edits.begin();
        let from = file.clone();
        let done = cx.background_spawn(async move {
            let _busy = busy;
            match edits.look_up(&from).recording {
                Some(_) => Err(None),
                None => edits.rename(&from, &name).map_err(Some),
            }
        });
        let view = cx.weak_entity();
        let work = async move |cx: &mut AsyncApp| {
            let done = done.await;
            // Fails when the viewer is gone.
            let _ = view.update(cx, |view, cx| {
                view.is_moving = false;
                let words = match done {
                    Ok(to) => return view.renamed(&file, to, cx),
                    Err(None) => OF_RECORDING.to_owned(),
                    Err(Some(error)) => {
                        if let RenameError::Io(error) = &error {
                            log::warn!("a file was not renamed: {error}");
                        }
                        let why = sentence(&error.to_string());
                        format!("The file was not renamed. {why}")
                    }
                };
                view.say_for(words, LONG_NOTE, cx);
            });
        };
        shell::spawn_unseen(work, cx);
    }

    /// Goes on with the new name of a file. Nothing is read again, and what plays goes on.
    fn renamed(&mut self, from: &Path, to: PathBuf, cx: &mut Context<Self>) {
        let (old, new) = (Source::File(from.to_owned()), Source::File(to.clone()));
        let change = |source: &mut Source| {
            if *source == old {
                *source = new.clone();
            }
        };
        match &mut self.files {
            Files::Given(items) => items.iter_mut().for_each(|item| change(&mut item.source)),
            Files::Folder(Some(files)) => {
                files.retain(|file| file != from);
                self.add_file(&Item::from(new.clone()), 0);
            }
            Files::Folder(None) => {}
        }
        for held in &mut self.held {
            change(&mut held.source);
        }
        for (source, _) in &mut self.turns {
            change(source);
        }
        if let Some(current) = &mut self.current {
            change(&mut current.source);
        }
        let recent = &Services::global(cx).recent;
        let known = recent.list().into_iter().find(|it| it.path == from);
        if let Some(known) = known {
            recent.remove(from);
            recent.add(to, known.kind);
        }
        // What is still being read, or played, has the old name.
        let is_open = self.clip.is_some() || self.is_opening();
        match self
            .current
            .clone()
            .filter(|it| is_open && it.source == new)
        {
            Some(current) => self.go_to(current, cx),
            None => {
                self.look_up(cx);
                self.read_more(cx);
            }
        }
        cx.notify();
    }
}
