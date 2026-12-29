//! Editing a video, a sound or a GIF: the [player of the recordings](RecordingPlayer) has the timeline and everything that can
//! be changed. This begins and ends it, writes down what is not saved, and saves.
//!
//! A GIF is on the stage as a picture that moves until it is edited, and again after that.
//!
//! As with a picture, the changes count from the original, which is played while a version of it is edited.

use super::super::menu::{Act, Offer};
use super::super::{LONG_NOTE, ViewerView};
use super::save::{SaveAct, SaveOffer, lines};
use super::{Began, EditAct, Keeper, Pending};
use crate::bridge;
use crate::pages::media::{Press, RecordingPlayer, key_of as key_of_player, precise};
use crate::services::viewer::png_of_video;
use crate::services::{
    ClipEnd, ClipJob, ClipTo, Export, ExportId, ExportState, Level, NotSaved, Notice,
    PlaybackError, Services, ViewerSettings, sentence,
};
use crate::shell;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{Named as _, Segmented, confirm, percent};
use deck_media::kind::Kind;
use deck_media::save::{SaveError, save_elsewhere, write_beside};
use deck_media::write::SaveChoice;
use deck_media::{AnyPath, ContentId, FileEdit, Source, names};
use deck_recorder::RecorderError;
use deck_recorder::takes::{About, ClipFormat, Edit, FileLoss, SaveProgress};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::*;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const IS_SAVING: &str = "Wait until the last save is finished";
const NOTHING: &str = "Nothing is changed";

/// What is changed about a video or a sound.
pub(in super::super) struct ClipEditing {
    /// The file that is changed. It need not be the one that was shown: that may be a version of it.
    pub original: PathBuf,
    content: ContentId,
    /// The number of the next version, as far as that is known.
    next: u32,
    /// The version that the edit began with.
    base: Option<u32>,
    /// What the player had last.
    edit: Edit,
    /// What is in the file of that version, or nothing for the original.
    saved: Edit,
    keeper: Keeper,
    saving: Option<Saving>,
    /// The file that was saved last, which is shown afterwards.
    pub result: Option<PathBuf>,
    _exports: Task<()>,
}

struct Saving {
    id: ExportId,
    state: ExportState,
    /// Nothing can be changed, as the file that it counts from is about to be another.
    is_replacing: bool,
}

/// What was read to begin an edit.
pub(super) struct ClipBegun {
    pub original: PathBuf,
    pub content: ContentId,
    pub began: Began<Edit>,
}

pub(super) fn of_clip(edit: &FileEdit) -> Edit {
    match edit {
        FileEdit::Timed(edit) => edit.clone(),
        // The name was that of a picture before.
        FileEdit::Picture(_) => Edit::default(),
    }
}

/// "The new file has no subtitles or chapters."
fn lost_words(about: &About, format: ClipFormat) -> Vec<String> {
    let FileLoss {
        cover,
        subtitles,
        chapters,
        hdr,
    } = FileLoss::of(about, format);
    let mut words = Vec::new();
    let lost = match (subtitles, chapters) {
        (true, true) => Some("subtitles or chapters"),
        (true, false) => Some("subtitles"),
        (false, true) => Some("chapters"),
        (false, false) => None,
    };
    words.extend(lost.map(|lost| format!("The new file has no {lost}.")));
    if hdr {
        words.push("It is not HDR any more, and its colors may look pale.".to_owned());
    }
    if cover {
        words.push(format!(
            "The cover picture is not kept in {}.",
            format.name()
        ));
    }
    words
}

/// The name of the format of a file, for the user: "WEBM".
fn own_format(file: &Path) -> String {
    let ending = file.extension().unwrap_or_default().to_string_lossy();
    match ending.is_empty() {
        true => "This format".to_owned(),
        false => ending.to_uppercase(),
    }
}

/// "WEBM can't be written. Versions are MKV."
fn other_format(file: &Path, format: ClipFormat) -> Option<String> {
    (!format.is_of(file)).then(|| {
        let own = own_format(file);
        format!("{own} can't be written. Versions are {}.", format.name())
    })
}

/// The file with the ending of the format, if it has another one or none.
fn with_ending(file: PathBuf, format: ClipFormat) -> PathBuf {
    if format.is_of(&file) {
        return file;
    }
    if deck_media::kind::by_name(&file).is_some() {
        return file.with_extension(format.ending());
    }
    let mut name = file.into_os_string();
    name.push(".");
    name.push(format.ending());
    name.into()
}

impl ClipEditing {
    /// Whether something is changed that is not saved.
    fn is_changed(&self) -> bool {
        self.edit != self.saved
    }

    fn is_replacing(&self) -> bool {
        self.saving.as_ref().is_some_and(|it| it.is_replacing)
    }
}

impl ViewerView {
    /// The player of the video or the sound that is edited.
    fn clip_player(&self) -> Option<Entity<RecordingPlayer>> {
        self.clip_editing.as_ref()?;
        self.clip.as_ref().map(|clip| clip.player.clone())
    }

    pub(super) fn start_editing_clip(&mut self, begun: ClipBegun, cx: &mut Context<Self>) {
        let kind = match &self.clip {
            Some(clip) => clip.kind,
            None if self.playing.is_some() => Kind::Animation,
            None => return,
        };
        let ClipBegun {
            original,
            content,
            began,
        } = begun;
        let is_original =
            (self.file()).is_some_and(|file| deck_media::save::is_same_file(file, &original));
        // How it was turned while it was only looked at is the first change.
        let current = self.current.as_ref().map(|current| current.source.clone());
        let turn = current.as_ref().map(|source| self.turn_of(source));
        let quarters = turn.map_or(0, |turn| i32::from(u8::from(turn)));
        self.turns
            .retain(|(source, _)| Some(source) != current.as_ref());
        let old = self.clip.as_ref().filter(|_| is_original);
        let player = match old {
            Some(clip) => {
                let player = clip.player.clone();
                player.update(cx, |player, cx| {
                    player.set_turn(deck_media::Turn::NONE, cx);
                });
                player
            }
            None => {
                // The changes count from the original, which is another file than the one that was played.
                let clip = self.play_file(original.clone(), kind, deck_media::Turn::NONE, cx);
                self.clip.insert(clip).player.clone()
            }
        };
        // A GIF stands still until the player has it.
        if let Some(playing) = &mut self.playing {
            playing.hold();
        }
        let services = Services::global(cx).clone();
        let events = services.exports.events();
        let _exports = bridge::deliver(events, cx, |this: &mut Self, exports, cx| {
            for export in exports {
                this.follow_export(export, cx);
            }
        });
        let has_kept = began.kept.is_some();
        self.clip_editing = Some(ClipEditing {
            keeper: Keeper::new(
                services.edits.clone(),
                Some(original.clone()),
                content.clone(),
            ),
            original,
            content,
            next: began.next,
            base: began.base,
            edit: began.edit.clone(),
            saved: began.saved,
            saving: None,
            result: None,
            _exports,
        });
        self.has_list = false;
        player.update(cx, |player, cx| {
            player.edit_file(began.edit, began.kept, cx);
            if quarters != 0 && kind != Kind::Sound {
                player.turn_file(quarters, cx);
            }
        });
        if has_kept {
            let words = "Other changes were not saved. Undo brings them back.";
            self.say_for(words, LONG_NOTE, cx);
        }
        cx.notify();
    }

    /// Writes down what has changed in the player.
    pub(in super::super) fn follow_clip_edit(&mut self, cx: &mut Context<Self>) {
        let Some(player) = self.clip_player() else {
            return;
        };
        let player = player.read(cx);
        if !player.is_editing() {
            return;
        }
        let Some(editing) = &mut self.clip_editing else {
            return;
        };
        if editing.edit != *player.edit() {
            editing.edit = player.edit().clone();
            self.keep_clip_soon(cx);
        }
    }

    pub(super) fn keep_clip_soon(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(editing) = &mut self.clip_editing else {
            return;
        };
        let pending = Pending {
            turn: editing.keeper.edits.take_turn(),
            base: editing.base,
            edit: editing.edit.clone().into(),
        };
        editing.keeper.write_soon(pending, cx, |this| {
            this.clip_editing.as_mut().map(|it| &mut it.keeper)
        });
    }

    /// Goes back to playing the file, or what was saved last. What is not saved is kept.
    pub(super) fn stop_editing_clip(&mut self, cx: &mut Context<Self>) {
        self.follow_clip_edit(cx);
        let Some(mut editing) = self.clip_editing.take() else {
            return;
        };
        self.write_now(editing.keeper.take(), cx);
        let is_original = (self.file())
            .is_some_and(|file| deck_media::save::is_same_file(file, &editing.original));
        let result = editing.result.take();
        match (result, &self.clip) {
            (Some(file), _) => self.show_beside(Source::File(file).into(), cx),
            (None, Some(clip)) if is_original && clip.kind != Kind::Animation => {
                clip.player.update(cx, RecordingPlayer::stop_editing_file);
            }
            _ => {
                if let Some(current) = self.current.clone() {
                    self.go_to(current, cx);
                }
            }
        }
        self.look_again(cx);
    }

    /// The player cannot have the GIF, which can still be looked at.
    pub(in super::super) fn gif_not_edited(&mut self, words: String, cx: &mut Context<Self>) {
        let Some(current) = self.current.clone() else {
            return;
        };
        // What was changed is kept when what is edited is dropped.
        self.go_to(current, cx);
        self.say_for(words, LONG_NOTE, cx);
    }

    /// What is changed about a video or a sound, for tests.
    pub fn clip_edit(&self) -> Option<&Edit> {
        self.clip_editing.as_ref().map(|editing| &editing.edit)
    }

    /// Does this to the video or the sound, if that is edited.
    pub(super) fn perform_clip_edit(
        &mut self,
        act: EditAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(player) = self.clip_player() else {
            return;
        };
        let press = match act {
            EditAct::Undo => Press::Undo,
            EditAct::Redo => Press::Redo,
            EditAct::Crop => return player.update(cx, |player, cx| player.show_crop(cx)),
            EditAct::Flip => return player.update(cx, |player, cx| player.flip_file(cx)),
            EditAct::Save(act) => return self.save_clip_with(act, window, cx),
            EditAct::StopSaving => return self.stop_saving_clip(cx),
            EditAct::AsFilm => return self.ask_how_clip(Some(ClipFormat::Mp4), window, cx),
            // These are about pictures.
            EditAct::Apply
            | EditAct::Cancel
            | EditAct::Tool(_)
            | EditAct::Mark(_)
            | EditAct::RemoveOriginal => return,
        };
        self.press_clip(press, false, window, cx);
    }

    /// What can be done while it is changed.
    pub(in super::super) fn offers_of_clip_editor(&self, cx: &App) -> Vec<Vec<Offer>> {
        let Some(player) = self.clip_player() else {
            return Vec::new();
        };
        let player = player.read(cx);
        let has_video = !player.is_only_sound();
        let of_player = |title: &'static str, press| Offer {
            key: key_of_player(press),
            ..Offer::new(title, Act::Clip(press))
        };
        let of_editor = |title: &'static str, act| Offer::new(title, Act::Editor(act));
        let (can_undo, can_redo) = player.can_undo();
        let nothing = |can: bool| (!can).then_some("There is nothing");
        let play = if player.is_playing() { "Pause" } else { "Play" };
        let back = Offer {
            key: super::super::keys::key_of(Act::Back).filter(|_| !self.is_full),
            ..Offer::new("Back to the File", Act::StopEditing)
        };
        let keyed = |press, act| Offer {
            key: key_of_player(press),
            ..act
        };
        let mut groups = vec![
            vec![
                keyed(Press::Undo, of_editor("Undo", EditAct::Undo)).unless(nothing(can_undo)),
                keyed(Press::Redo, of_editor("Redo", EditAct::Redo)).unless(nothing(can_redo)),
            ],
            vec![
                of_player("Start Here", Press::SetStart),
                of_player("End Here", Press::SetEnd),
                of_player("Keep All of It", Press::ClearTrim),
            ],
        ];
        if has_video {
            groups.push(vec![
                of_player("Add Text", Press::AddText),
                of_editor("Crop", EditAct::Crop),
                Offer::new("Turn Left", Act::Turn(-1)),
                Offer::new("Turn Right", Act::Turn(1)),
                of_editor("Flip", EditAct::Flip),
            ]);
        }
        let mut plays = vec![of_player(play, Press::Play)];
        if !player.is_gif() {
            plays.push(of_player("Mute", Press::Mute).on(player.is_muted()));
        }
        groups.push(plays);
        let mut about = Vec::new();
        if has_video {
            about.push(Offer::new("Copy", Act::Copy));
            about.push(Offer::new("Save This Picture\u{2026}", Act::SaveFrame));
        }
        about.push(Offer::new("Copy Path", Act::CopyPath));
        about.push(Offer::new("Show in Folder", Act::ShowInFolder));
        groups.push(about);
        groups.push(self.save_group());
        groups.push(vec![back]);
        groups
    }

    // Saving

    /// What the version will be.
    fn format_of_version(&self, cx: &App) -> Option<ClipFormat> {
        let editing = self.clip_editing.as_ref()?;
        let has_pictures = self.clip.as_ref()?.has_video(cx);
        Some(ClipFormat::nearest(&editing.original, has_pictures))
    }

    /// The file that saving in place replaces.
    fn replaced_clip(&self) -> Option<PathBuf> {
        let editing = self.clip_editing.as_ref()?;
        let Some(number) = editing.base else {
            return Some(editing.original.clone());
        };
        let doc = self.known()?.doc.as_ref()?;
        Some(doc.version(number)?.path.0.clone())
    }

    /// The ways to save, the main one first.
    pub(super) fn clip_save_offers(&self) -> Vec<SaveOffer> {
        let Some(editing) = &self.clip_editing else {
            return Vec::new();
        };
        let busy = editing.saving.is_some().then(|| IS_SAVING.to_owned());
        let unchanged = (!editing.is_changed()).then(|| NOTHING.to_owned());
        let changed_only = busy.clone().or(unchanged);
        let target = self.replaced_clip();
        let name = target.as_deref().map(names::shown);
        let name = name.unwrap_or_else(|| "the file".to_owned());
        let cannot = target.as_deref().and_then(|file| {
            let is_film = self.clip.as_ref()?.kind != Kind::Sound;
            let format = ClipFormat::nearest(file, is_film);
            (!format.is_of(file)).then(|| format!("{} can't be written.", own_format(file)))
        });
        vec![
            SaveOffer {
                title: format!("Save as v{}", editing.next),
                act: SaveAct::Version,
                why_not: changed_only.clone(),
            },
            SaveOffer {
                title: "Save as\u{2026}".to_owned(),
                act: SaveAct::Elsewhere,
                why_not: busy,
            },
            SaveOffer {
                title: format!("Replace \u{201c}{name}\u{201d}"),
                act: SaveAct::InPlace,
                why_not: cannot.or(changed_only),
            },
        ]
    }

    pub(in super::super) fn save_clip_with(
        &mut self,
        act: SaveAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_clip_edit(cx);
        let mut offers = self.clip_save_offers().into_iter();
        let Some(offer) = offers.find(|offer| offer.act == act) else {
            return;
        };
        if let Some(why) = offer.why_not {
            return self.say(why, cx);
        }
        let Some(format) = self.format_of_version(cx) else {
            return;
        };
        match act {
            SaveAct::Version => self.save_clip_to(ClipTo::Version, format, window, cx),
            SaveAct::Elsewhere => self.ask_how_clip(None, window, cx),
            SaveAct::InPlace => {
                let about = self.clip_player().map(|it| it.read(cx).about().clone());
                let lost = lost_words(&about.unwrap_or_default(), format);
                if lost.is_empty() {
                    return self.save_clip_to(ClipTo::InPlace, format, window, cx);
                }
                let view = cx.weak_entity();
                let title = format!("{}?", offer.title);
                confirm(
                    title,
                    lost.join(" "),
                    "Replace",
                    window,
                    cx,
                    move |window, cx| {
                        // Fails when the viewer is gone.
                        let _ = view.update(cx, |view, cx| {
                            view.save_clip_to(ClipTo::InPlace, format, window, cx);
                        });
                    },
                );
            }
        }
    }

    fn save_clip_to(
        &mut self,
        to: ClipTo,
        format: ClipFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editing) = &mut self.clip_editing else {
            return;
        };
        // The save writes it down itself.
        editing.keeper.pending = None;
        let job = ClipJob {
            original: editing.original.clone(),
            content: editing.content.clone(),
            edit: editing.edit.clone(),
            base: editing.base,
            to,
            format,
            turn: editing.keeper.edits.take_turn(),
            may_replace_changed: false,
            may_lose: false,
            made: Default::default(),
        };
        self.start_saving_clip(job, window, cx);
    }

    fn start_saving_clip(&mut self, job: ClipJob, window: &mut Window, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        if let Some(editing) = self.editing_of_clip(&job)
            && editing.saving.is_some()
        {
            return;
        }
        let title = format!("\u{201c}{}\u{201d}", names::shown(&job.original));
        let saving = services
            .playback
            .save_clip(&services.edits, title, job.clone());
        let (id, end) = (saving.id, saving.end);
        let is_replacing = job.to == ClipTo::InPlace;
        if let Some(editing) = self.editing_of_clip(&job) {
            editing.saving = Some(Saving {
                id,
                state: ExportState::Waiting,
                is_replacing,
            });
            if is_replacing && let Some(player) = self.clip_player() {
                player.update(cx, |player, cx| player.lock(true, cx));
            }
        }
        let (view, window) = (cx.weak_entity(), window.window_handle());
        let work = async move |cx: &mut AsyncApp| {
            // Closed without a word if it was given up before it began.
            let end = end.recv_async().await.unwrap_or(ClipEnd::Cancelled);
            let end = Arc::new(end);
            // Both fail when the window is gone.
            let told = window.update(cx, |_, window, cx| {
                let end = end.clone();
                view.update(cx, |view, cx| view.clip_saved(&job, &end, window, cx))
            });
            if matches!(told, Ok(Ok(()))) {
                return;
            }
            cx.update(|cx| {
                let notify = &Services::global(cx).notify;
                match &*end {
                    ClipEnd::Saved(saved) => {
                        let (title, name) = ("Saved", names::shown(&saved.file));
                        let level = match saved.damage {
                            Some(_) => Level::Warning,
                            None => Level::Success,
                        };
                        let name = match saved.damage {
                            Some(_) => format!("{name}. {DAMAGED}"),
                            None => name,
                        };
                        // The log has no names of files.
                        notify.show(Notice::private(level, "a film or a sound", title, name));
                    }
                    ClipEnd::Refused(error) => {
                        notify.error("The file is not saved", sentence(&error.to_string()));
                    }
                    ClipEnd::Cancelled => {}
                }
            });
        };
        shell::spawn_unseen(work, cx);
        cx.notify();
    }

    fn editing_of_clip(&mut self, job: &ClipJob) -> Option<&mut ClipEditing> {
        let editing = self.clip_editing.as_mut()?;
        (editing.original == job.original).then_some(editing)
    }

    fn follow_export(&mut self, export: Export, cx: &mut Context<Self>) {
        let saving = self.clip_editing.as_mut().and_then(|it| it.saving.as_mut());
        if let Some(saving) = saving.filter(|saving| saving.id == export.id) {
            saving.state = export.state;
            cx.notify();
        }
    }

    fn stop_saving_clip(&mut self, cx: &mut Context<Self>) {
        let editing = self.clip_editing.as_ref();
        if let Some(saving) = editing.and_then(|editing| editing.saving.as_ref()) {
            Services::global(cx).exports.cancel(saving.id);
        }
    }

    /// How a save goes on, for the button: "Saving 42 %". `None` if nothing is saved.
    pub(super) fn clip_saving_words(&self) -> Option<String> {
        let saving = self.clip_editing.as_ref()?.saving.as_ref()?;
        Some(match &saving.state {
            ExportState::Running(SaveProgress { done, .. }) => {
                format!("Saving {}", percent(f64::from(*done)))
            }
            ExportState::Held => "Waits for the recording".to_owned(),
            ExportState::Stopping => "Stopping\u{2026}".to_owned(),
            _ => "Saving\u{2026}".to_owned(),
        })
    }

    fn clip_saved(
        &mut self,
        job: &ClipJob,
        end: &ClipEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editing) = self.editing_of_clip(job) {
            editing.saving = None;
        }
        let is_shown = self.editing_of_clip(job).is_some();
        cx.notify();
        let saved = match end {
            ClipEnd::Saved(saved) => saved,
            end => {
                if is_shown {
                    if let Some(player) = self.clip_player() {
                        player.update(cx, |player, cx| {
                            player.lock(false, cx);
                            // It may have been closed to be replaced.
                            player.open_again(cx);
                        });
                    }
                    // It was given to the save, which may not have got that far.
                    self.keep_clip_soon(cx);
                }
                return match end {
                    ClipEnd::Refused(error) => self.clip_not_saved(job, error, window, cx),
                    _ => self.say("Nothing was saved", cx),
                };
            }
        };
        let changed_format = other_format(&job.original, job.format)
            .filter(|_| job.to == ClipTo::Version)
            .map(|_| own_format(&job.original));
        let (item, words, has_way) = self.take_saved(saved, changed_format);
        let words = match (&saved.damage, saved.has_lost_cover) {
            (Some(_), _) => format!("{}. {DAMAGED}", words.trim_end_matches('.')),
            (None, true) => format!("{}. It has no cover picture.", words.trim_end_matches('.')),
            (None, false) => words,
        };
        if saved.is_in_place {
            self.held.retain(|held| held.source != item.source);
            self.turns.retain(|(source, _)| *source != item.source);
            if is_shown {
                if let Some(editing) = &mut self.clip_editing {
                    // What was changed is in the file now.
                    editing.keeper.pending = None;
                }
                self.clip_editing = None;
                self.show_beside(item, cx);
            } else {
                self.look_again(cx);
            }
        } else if let Some(number) = saved.number {
            self.add_file(&item, self.position().unwrap_or(0));
            let result = self.as_listed(&saved.file);
            let mut goes_on = false;
            if let Some(editing) = self.editing_of_clip(job) {
                editing.base = Some(number);
                editing.saved = job.edit.clone();
                editing.next = number + 1;
                editing.result = Some(result);
                // Something was changed while it was saved, which goes on from the version now.
                goes_on = editing.is_changed();
            }
            if goes_on {
                self.keep_clip_soon(cx);
            }
            self.look_up(cx);
        }
        match has_way {
            true => self.say_with_undo(words, cx),
            false => self.say_for(words, LONG_NOTE, cx),
        }
    }

    fn clip_not_saved(
        &mut self,
        job: &ClipJob,
        error: &NotSaved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = match &job.to {
            ClipTo::Elsewhere(file) => names::shown(file),
            _ => self
                .replaced_clip()
                .map_or_else(|| names::shown(&job.original), |file| names::shown(&file)),
        };
        let (title, text, job) = match error {
            NotSaved::Save(SaveError::Changed) => (
                format!("Replace \u{201c}{name}\u{201d} anyway?"),
                "It was changed by another program. The changed file goes to the trash.",
                ClipJob {
                    may_replace_changed: true,
                    ..job.clone()
                },
            ),
            NotSaved::Save(SaveError::NoTrash) => (
                format!("Replace \u{201c}{name}\u{201d}?"),
                "This drive has no trash, so the old file can't be brought back.",
                ClipJob {
                    may_lose: true,
                    ..job.clone()
                },
            ),
            NotSaved::Save(SaveError::ReadOnlyFolder) => {
                let act = Act::Editor(EditAct::Save(SaveAct::Elsewhere));
                return self.say_with("This folder is read-only.", ("Save as\u{2026}", act), cx);
            }
            error => {
                log::warn!("a film or a sound was not saved");
                let why = sentence(&error.to_string());
                return self.say_for(format!("Not saved. {why}"), LONG_NOTE, cx);
            }
        };
        let view = cx.weak_entity();
        confirm(title, text, "Replace", window, cx, move |window, cx| {
            // Fails when the viewer is gone.
            let _ = view.update(cx, |view, cx| {
                let job = ClipJob {
                    turn: Services::global(cx).edits.take_turn(),
                    ..job.clone()
                };
                view.start_saving_clip(job, window, cx);
            });
        });
    }

    // Somewhere else

    /// Asks for the format, beginning with `wanted`.
    fn ask_how_clip(
        &mut self,
        wanted: Option<ClipFormat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(format) = self.format_of_version(cx) else {
            return;
        };
        let Some(player) = self.clip_player() else {
            return;
        };
        let player = player.read(cx);
        let formats = match format {
            ClipFormat::Sound(_) => ClipFormat::SOUNDS.to_vec(),
            ClipFormat::Gif => ClipFormat::GIFS.to_vec(),
            _ => ClipFormat::FILMS.to_vec(),
        };
        // An Ogg file goes on as Opus, which is what is in it.
        let format = match formats.contains(&format) {
            true => format,
            false => formats[2.min(formats.len() - 1)],
        };
        let format = wanted.unwrap_or(format);
        let form = SaveClipAs {
            about: player.about().clone(),
            length: player.new_length(),
            formats,
            format,
        };
        let form = cx.new(|_| form);
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (view, asked) = (view.clone(), form.clone());
            dialog
                .title("Save as")
                .confirm()
                .ok_text("Choose Where\u{2026}")
                .cancel_text("Cancel")
                .child(form.clone())
                .on_ok(move |_, window, cx| {
                    let format = asked.read(cx).format;
                    // Fails when the viewer is gone, and then there is nothing to save.
                    let _ = view.update(cx, |view, cx| view.ask_where_clip(format, window, cx));
                    true
                })
        });
    }

    fn ask_where_clip(&mut self, format: ClipFormat, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &self.clip_editing else {
            return;
        };
        let original = editing.original.clone();
        let more = if editing.edit.is_empty() {
            ""
        } else {
            " edited"
        };
        let name = format!("{}{more}.{}", stem_of(&original), format.ending());
        let ending = move |file| with_ending(file, format);
        self.ask_for_place(&name, ending, window, cx, move |view, file, window, cx| {
            let is_it = |it: &ClipEditing| it.original == original;
            if view.clip_editing.as_ref().is_some_and(is_it) {
                view.save_clip_to(ClipTo::Elsewhere(file), format, window, cx);
            }
        });
    }

    /// Lets the user choose where a file goes, beginning in the folder of the last time. `ending` gives what was chosen the
    /// ending of its format.
    fn ask_for_place(
        &mut self,
        name: &str,
        ending: impl FnOnce(PathBuf) -> PathBuf + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let settings = Services::global(cx).settings.clone();
        let last = settings.get::<ViewerSettings>().save_as.folder;
        let folder = last.map(|folder| folder.0).filter(|folder| folder.is_dir());
        let own = self.file().and_then(Path::parent).map(Path::to_owned);
        let folder = folder.or(own).or_else(std::env::home_dir);
        let answer = cx.prompt_for_new_path(&folder.unwrap_or_default(), Some(name));
        let (view, window) = (cx.weak_entity(), window.window_handle());
        let work = async move |cx: &mut AsyncApp| {
            let file = match answer.await {
                Ok(Ok(Some(file))) => ending(file),
                Ok(Err(error)) => {
                    log::warn!("no file dialog: {error}");
                    // Fails when the viewer is gone.
                    let _ = view.update(cx, |view, cx| {
                        view.say_for("The file dialog could not be opened.", LONG_NOTE, cx);
                    });
                    return;
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return,
            };
            let folder = file.parent().map(|folder| AnyPath(folder.to_owned()));
            let kept = settings.update::<ViewerSettings>(|settings| {
                settings.save_as = SaveChoice {
                    folder,
                    ..settings.save_as.clone()
                };
            });
            if let Err(error) = kept {
                log::warn!("where a file was saved is not kept: {error}");
            }
            // Both fail when the window is gone.
            let _ = window.update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| then(view, file, window, cx));
            });
        };
        shell::spawn_unseen(work, cx);
    }

    /// Saves the picture of the video that is shown now, in full size and with the changes, as a file of its own.
    pub(in super::super) fn save_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let whole = self.clip.as_ref();
        let whole = whole.and_then(|clip| clip.player.read(cx).whole_picture());
        let (Some(whole), Some(file)) = (whole, self.file()) else {
            return;
        };
        let name = format!("{} picture.png", stem_of(file));
        let ending = |file: PathBuf| match file.extension() {
            Some(ending) if ending.eq_ignore_ascii_case("png") => file,
            _ => {
                let mut name = file.into_os_string();
                name.push(".png");
                name.into()
            }
        };
        self.ask_for_place(&name, ending, window, cx, move |_, file, _, cx| {
            let services = Services::global(cx).clone();
            let shown = names::shown(&file);
            let save = cx.background_spawn(async move {
                let _busy = services.edits.begin();
                let png = png_of_video(&whole).map_err(|error| error.to_string())?;
                let write = |file: &mut std::fs::File| file.write_all(&png);
                let new = write_beside(&file, write, |_| Ok(()));
                let new = new.map_err(|error| error.to_string())?;
                let trash = services.edits.trash();
                let saved = save_elsewhere(new, &file, None, &*trash, false);
                saved.map(drop).map_err(|error| error.to_string())
            });
            cx.spawn(async move |this, cx| {
                let words = match save.await {
                    Ok(()) => format!("Saved \u{201c}{shown}\u{201d}"),
                    Err(error) => format!("Not saved. {}", sentence(&error)),
                };
                // Fails when the viewer is gone.
                let _ = this.update(cx, |this, cx| this.say_for(words, LONG_NOTE, cx));
            })
            .detach();
        });
    }

    // Drawing

    /// The time with the ends of what is kept, and everything that is changed, below the video.
    pub(in super::super) fn render_clip_editor(
        &self,
        view: &Entity<Self>,
        cx: &App,
    ) -> Vec<AnyElement> {
        let Some(player) = self.clip_player() else {
            return Vec::new();
        };
        let player = player.read(cx);
        let tokens = cx.tokens();
        let mut advice = player.remarks();
        if let Some(format) = self.format_of_version(cx)
            && let Some(editing) = &self.clip_editing
        {
            advice.extend(other_format(&editing.original, format));
            advice.extend(lost_words(player.about(), format));
            if format == ClipFormat::Gif && player.about().is_see_through {
                advice.push(SEE_THROUGH.to_owned());
            }
        }
        let advice = (!advice.is_empty()).then(|| lines("clip-advice", &advice, cx));
        let is_long = player.is_gif() && player.new_length() > LONG_GIF;
        let film = is_long.then(|| {
            let view = view.clone();
            let button = Button::new("use-mp4")
                .ghost()
                .small()
                .named("Use MP4")
                .tooltip("Save it as an MP4 file")
                .on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| {
                        view.focus.focus(window, cx);
                        view.perform(Act::Editor(EditAct::AsFilm), window, cx);
                    });
                });
            let words = lines("long-gif", &[TOO_LONG.to_owned()], cx);
            div()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(words)
                .child(button)
        });
        let below = div()
            .flex_none()
            .w_full()
            .px(u(12.0))
            .py(u(8.0))
            .flex()
            .flex_col()
            .gap(u(4.0))
            .border_t_1()
            .border_color(tokens.separator)
            .child(player.transport_view())
            .children(advice)
            .children(film);
        // Its height is a part of that of the window, so nothing may be around it.
        let panel = player.panel_view();
        let below = below.into_any_element();
        [below].into_iter().chain(panel).collect()
    }

    /// What it is called, for the title, and how long it is with the changes.
    pub(super) fn clip_title(&self, cx: &App) -> Option<(String, String)> {
        let editing = self.clip_editing.as_ref()?;
        let name = names::shown(&editing.original);
        let name = match editing.base {
            Some(number) => format!("{name}, from v{number}"),
            None => name,
        };
        let player = self.clip_player()?;
        let player = player.read(cx);
        let length = precise(player.new_length());
        let about = match player.new_gif_size() {
            Some(size) => format!("{length}, {} \u{d7} {}", size.width, size.height),
            None => length,
        };
        Some((name, about))
    }

    /// Whether the file that is edited is being replaced, for tests.
    pub fn is_replacing_clip(&self) -> bool {
        let editing = self.clip_editing.as_ref();
        editing.is_some_and(ClipEditing::is_replacing)
    }
}

/// What is said about a file of which something could not be read.
const DAMAGED: &str = "The original is damaged, so a part of it is missing.";

/// Why a GIF cannot be edited, although it is seen.
pub(in super::super) fn no_gif(error: &PlaybackError) -> String {
    match error {
        PlaybackError::Recorder(RecorderError::FfmpegMissing { hint }) => {
            format!("Editing a GIF needs ffmpeg. {hint}")
        }
        error => format!("The GIF can't be edited. {}", sentence(&error.to_string())),
    }
}

/// What is said about a GIF that is transparent somewhere, below the player and before a film is made of it.
const SEE_THROUGH: &str = "What is transparent looks white here. It stays transparent in the file.";
const NOT_SEE_THROUGH: &str = "What is transparent becomes white.";
/// A longer GIF is better a film.
const LONG_GIF: Duration = Duration::from_secs(15);
const TOO_LONG: &str = "A GIF this long gets very large. MP4 is much smaller.";

fn stem_of(file: &Path) -> String {
    let stem = file.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

/// The question in which format a copy is saved.
struct SaveClipAs {
    about: About,
    length: Duration,
    formats: Vec<ClipFormat>,
    format: ClipFormat,
}

impl Render for SaveClipAs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.tokens().text_secondary;
        let row = |name: &'static str, control: AnyElement| {
            let name = div().w(u(64.0)).flex_none().text_color(color).child(name);
            let row = div().flex().items_center().gap(u(8.0));
            row.child(name).child(control)
        };
        let titles = self.formats.iter().map(|format| format.name().into());
        let at = self.formats.iter().position(|it| *it == self.format);
        let format = Segmented::new("save-format", "Format", titles.collect(), at).on_change({
            let form = cx.weak_entity();
            move |at, _, cx| {
                // Fails when the question is gone.
                let _ = form.update(cx, |form, cx| {
                    form.format = form.formats[at];
                    cx.notify();
                });
            }
        });
        let mut advice = lost_words(&self.about, self.format);
        if self.about.is_gif {
            advice.extend(match self.format {
                ClipFormat::Gif => (self.length > LONG_GIF).then(|| TOO_LONG.to_owned()),
                _ => (self.about.is_see_through).then(|| NOT_SEE_THROUGH.to_owned()),
            });
        } else if !matches!(self.format, ClipFormat::Sound(_)) {
            advice.push("Where it was filmed is removed.".to_owned());
        }
        let advice = (!advice.is_empty()).then(|| lines("save-advice", &advice, cx));
        div()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .child(row("Format", format.into_any_element()))
            .child(row(
                "Length",
                div().child(precise(self.length)).into_any_element(),
            ))
            .children(advice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_recorder::AudioFileFormat;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn what_is_lost_is_said() {
        let mut about = About::default();
        assert!(lost_words(&about, ClipFormat::Mkv).is_empty());
        (about.has_subtitles, about.has_chapters) = (true, true);
        let words = lost_words(&about, ClipFormat::Mkv);
        assert_eq!(words, ["The new file has no subtitles or chapters."]);
        about.is_hdr = true;
        assert!(lost_words(&about, ClipFormat::Mkv)[1].contains("HDR"));
        let song = About {
            has_cover: true,
            ..About::default()
        };
        let ogg = ClipFormat::Sound(AudioFileFormat::Ogg);
        let words = lost_words(&song, ogg);
        assert_eq!(words, ["The cover picture is not kept in Ogg."]);
        assert!(lost_words(&song, ClipFormat::Sound(AudioFileFormat::Mp3)).is_empty());
        let words = other_format(Path::new("/a/film.webm"), ClipFormat::Mkv);
        assert_eq!(words.unwrap(), "WEBM can't be written. Versions are MKV.");
        assert_eq!(
            other_format(Path::new("/a/film.mkv"), ClipFormat::Mkv),
            None
        );
    }

    #[test]
    fn a_name_gets_the_ending_of_its_format() {
        let named = |name: &str, format| with_ending(name.into(), format);
        assert_eq!(named("/a/b.m4v", ClipFormat::Mp4), Path::new("/a/b.m4v"));
        assert_eq!(named("/a/b.mkv", ClipFormat::Mp4), Path::new("/a/b.mp4"));
        assert_eq!(named("/a/b.c", ClipFormat::Mp4), Path::new("/a/b.c.mp4"));
    }
}
