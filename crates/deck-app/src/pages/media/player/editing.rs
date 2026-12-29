//! Changing a recording: where it begins and ends, undoing that, and the way in and out. The [texts](super::texts) on
//! it have a file of their own.
//!
//! What is changed is an [`Edit`], which always counts from the files of the recording, also while a version is
//! edited. So those files are played here, and never a version. The edit is kept beside the recording as its draft
//! with every change; it becomes something of its own when it is [saved](super::saving).

use super::super::timeline::{Edge, Sound, Timeline, TimelineEvent, Times};
use super::effects::{Effects, Tab};
use super::keys::{Press, hint};
use super::texts::Texts;
use super::transport::precise;
use super::{PlayerRequest, Playing, RecordingPlayer, Status};
use crate::pages::recorder::text::{clock, sentence};
use crate::pages::recorder::widgets::{Titled as _, icon_button};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{DISABLED, History, Left, Unsaved, wheel};
use deck_recorder::takes::{Edit, Halt, Part, Seek};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many sounds are drawn below the pictures. More would leave no room for the videos.
const SOUNDS: usize = 6;

/// While the recording is edited.
pub(super) struct Editing {
    pub history: History<Edit>,
    pub timeline: Entity<Timeline>,
    pub texts: Texts,
    pub effects: Effects,
    /// What is shown below the videos.
    pub tab: Tab,
    /// The edge that is being moved. Meanwhile all of the recording can be seen.
    moved: Option<Edge>,
    /// Whether what is held or dragged now has a step in the history. Not every drag does: one that snaps to where it
    /// began has changed nothing yet.
    has_step: bool,
    /// Ends reading the sounds.
    halt: Halt,
    _sounds: Option<Task<()>>,
    _events: Subscription,
}

impl Drop for Editing {
    fn drop(&mut self) {
        self.halt.set();
    }
}

impl Editing {
    /// The pointer or the keyboard is gone, and with it what they held.
    pub fn let_go(&mut self) {
        self.moved = None;
        self.has_step = false;
        self.texts.let_go();
        self.effects.let_go();
    }

    /// A drag begins, which has no step yet.
    pub fn begin_drag(&mut self) {
        self.has_step = false;
    }

    /// The state before the drag that goes on, which is given up; `None` if it has changed nothing.
    pub fn give_up_drag(&mut self) -> Option<Edit> {
        let has_step = std::mem::take(&mut self.has_step);
        has_step.then(|| self.history.give_up()).flatten()
    }
}

/// What the user asked for before the recording was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Soon {
    /// Edit this version, or the recording.
    Edit(Option<u32>),
    SaveAs,
}

impl RecordingPlayer {
    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    /// The version that is played, or edited; `None` for the recording itself.
    pub fn version(&self) -> Option<u32> {
        match self.editing {
            Some(_) => self.edits.base,
            None => self.watched,
        }
    }

    /// The timeline while it is edited, for tests.
    pub fn timeline(&self) -> Option<Entity<Timeline>> {
        Some(self.editing.as_ref()?.timeline.clone())
    }

    /// What is changed so far.
    pub fn edit(&self) -> &Edit {
        &self.edit
    }

    /// What is changed in the version that is edited, or in nothing.
    pub(super) fn saved_edit(&self) -> Edit {
        let base = self.edits.base.and_then(|base| self.edits.version(base));
        base.and_then(|version| version.edit.clone())
            .unwrap_or_default()
    }

    /// Whether something is changed that no version has, and that is not being saved either.
    pub fn is_unsaved(&self) -> bool {
        let mut versions = self.edits.versions.iter();
        // Also once it is saved, until the file is read that says so. Whoever quits when it is saved would be asked
        // about it again.
        let is_on_its_way = self.on_its_way.as_ref() == Some(&self.edit);
        !is_on_its_way
            && self.edit != self.saved_edit()
            && !versions.any(|version| version.edit.as_ref() == Some(&self.edit))
    }

    /// The part of the recording that is played: what is kept of it while it is edited, or all of it.
    pub(super) fn kept(&self) -> Range<Duration> {
        let length = self.length();
        match self.editing {
            Some(_) => self.edit.range(length),
            None => Duration::ZERO..length,
        }
    }

    /// Why what is played cannot be edited.
    pub fn why_not_edit(&self) -> Option<&'static str> {
        if self.has_failed() {
            return Some("It cannot be played");
        }
        if self.session().is_none() {
            return Some("Only recordings can be edited");
        }
        let watched = self.watched.and_then(|number| self.edits.version(number));
        let is_lost = watched.is_some_and(|version| version.edit.is_none());
        is_lost.then_some("The files it was made from were overwritten")
    }

    // In and out

    /// Edits a version, or the recording, as soon as it is read. If changes from another time are left that are for
    /// something else, it asks first what becomes of them: there is one draft for all.
    pub(super) fn ask_to_edit(
        &mut self,
        base: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let would_lose = !self.is_editing() && self.edits.base != base && self.is_unsaved();
        if self.store.is_none() || !would_lose {
            self.begin_editing(base, cx);
            return;
        }
        let player = cx.weak_entity();
        let question = self.question(cx);
        question.ask(window, cx, move |_: Left, window, cx| {
            // Fails when the player is gone.
            let _ = player.update(cx, |player, cx| {
                player.begin_editing(base, cx);
                player.focus.focus(window, cx);
            });
        });
    }

    /// The same without a question. What was changed before and is for something else is gone.
    pub(super) fn begin_editing(&mut self, base: Option<u32>, cx: &mut Context<Self>) {
        self.is_used = true;
        if self.store.is_none() {
            self.soon = Some(Soon::Edit(base));
            return;
        }
        if self.has_failed() {
            return;
        }
        let is_known = match base.and_then(|base| self.edits.version(base)) {
            Some(version) => version.edit.is_some(),
            None => base.is_none(),
        };
        if !is_known {
            // The files it was made of are gone. Its button and its menu say so.
            return;
        }
        if self.edits.base != base || !self.is_unsaved() {
            self.edits.base = base;
            self.edit = self.saved_edit();
            self.unsaved.base = true;
            self.unsaved.draft = true;
        }
        self.set_up_editing(History::default(), cx);
        self.follow_lock(cx);
        if self.watched.take().is_some() {
            // What was seen of the version is at another time of the recording.
            let start = self.edit.range(Duration::MAX).start;
            self.reopen(start, cx);
        } else {
            self.fill_timeline(cx);
            self.tell_edit();
        }
        cx.emit(PlayerRequest::Changed);
        self.changed(cx);
    }

    /// Makes everything that is there while something is edited.
    pub(super) fn set_up_editing(&mut self, history: History<Edit>, cx: &mut Context<Self>) {
        let has_video = (self.original.as_ref()).is_some_and(|take| !take.tiles.is_empty());
        let timeline = cx.new(|cx| Timeline::new(has_video, cx));
        let _events = cx.subscribe(&timeline, |this, _, event, cx| this.on_timeline(*event, cx));
        let menu = Self::bar_menu(cx);
        timeline.update(cx, |timeline, _| timeline.set_bar_menu(menu));
        self.arranging = None;
        self.editing = Some(Editing {
            history,
            timeline,
            texts: Texts::new(cx),
            effects: Effects::new(cx),
            tab: Tab::default(),
            moved: None,
            has_step: false,
            halt: Halt::default(),
            _sounds: None,
            _events,
        });
    }

    /// Goes back to watching what was edited.
    pub(super) fn end_editing(&mut self, cx: &mut Context<Self>) {
        if self.editing.take().is_none() {
            return;
        }
        let base = self.edits.base;
        if base.is_some() {
            self.watched = base;
            self.reopen(Duration::ZERO, cx);
        } else {
            self.tell_edit();
        }
        cx.emit(PlayerRequest::Changed);
        self.changed(cx);
    }

    /// The same after asking what becomes of the changes.
    pub fn leave_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(unsaved) = self.unsaved(cx) else {
            self.end_editing(cx);
            return;
        };
        let player = cx.weak_entity();
        unsaved.ask(window, cx, move |_: Left, window, cx| {
            // Fails when the player is gone.
            let _ = player.update(cx, |player, cx| {
                player.end_editing(cx);
                player.focus.focus(window, cx);
            });
        });
    }

    /// What would be lost if the player went now.
    pub fn unsaved(&self, cx: &mut Context<Self>) -> Option<Unsaved> {
        (self.is_editing() && self.is_unsaved()).then(|| self.question(cx))
    }

    /// What becomes of the changes.
    fn question(&self, cx: &mut Context<Self>) -> Unsaved {
        let title = self.title();
        let what = match self.edits.base {
            Some(base) => format!("{} of \u{201c}{title}\u{201d}", self.title_of(base)),
            None => format!("\u{201c}{title}\u{201d}"),
        };
        let keeps =
            !self.is_read_only && (self.store.as_ref()).is_some_and(|store| store.keeps_edits());
        let text = match keeps {
            true => format!("The changes to {what} are not saved yet."),
            false => format!(
                "The changes to {what} are not kept with it. Use \u{201c}Save as\u{2026}\u{201d} to save a copy."
            ),
        };
        let player = cx.weak_entity();
        let discarded = player.clone();
        let can_save = self.why_not_kept().or(self.why_not_now()).is_none();
        Unsaved {
            text: text.into(),
            save: can_save.then(|| {
                let title = SharedString::from(self.version_offer().title);
                let save: crate::ui::Act = std::rc::Rc::new(move |_, cx| {
                    // Fails when the player is gone, as below.
                    let _ = player.update(cx, |player, cx| player.save_version(cx));
                });
                (title, save)
            }),
            discard: std::rc::Rc::new(move |_, cx| {
                let _ = discarded.update(cx, |player, cx| player.discard(cx));
            }),
        }
    }

    /// Whether nothing can be changed now: the files that every change counts from are being overwritten, and what
    /// is changed meanwhile would be for files that are gone.
    pub(super) fn is_locked(&self) -> bool {
        // Beside a file there may be a recording. What becomes of the file the viewer knows.
        let is_overwritten =
            || self.session().is_some() && self.services.exports.is_overwriting(self.folder());
        self.is_locked || is_overwritten()
    }

    /// Locks or unlocks the timeline.
    pub(super) fn follow_lock(&mut self, cx: &mut Context<Self>) {
        self.is_locked = self.is_locked();
        let is_locked = self.is_locked;
        if let Some(editing) = &self.editing {
            let timeline = editing.timeline.clone();
            timeline.update(cx, |timeline, cx| timeline.set_fixed(is_locked, cx));
        }
    }

    /// Gives up what no version has.
    pub(super) fn discard(&mut self, cx: &mut Context<Self>) {
        self.edit = self.saved_edit();
        self.unsaved.draft = true;
        self.edited(cx);
    }

    // The timeline

    /// Shows in the timeline what is known of the recording.
    pub(super) fn fill_timeline(&mut self, cx: &mut Context<Self>) {
        let marks = self.marks();
        let sounds = self.drawn_sounds();
        let is_file = self.session().is_none();
        // One file is closed alone, and not with all others in its folder.
        let folder = match &self.playing {
            Playing::File(playing) => playing.file.clone(),
            Playing::Recording(_) => self.folder().to_owned(),
        };
        let (Some(editing), Some(take)) = (&mut self.editing, &self.take) else {
            return;
        };
        editing.timeline.update(cx, |timeline, cx| {
            timeline.set_rate(take.picture_rate());
            timeline.set_marks(marks, cx);
            let rows = sounds.iter().map(|(title, part, _)| Sound {
                title: title.clone(),
                from: part.file_start,
                waveform: None,
            });
            timeline.set_sounds(rows.collect(), cx);
        });
        let (playback, length) = (self.services.playback.clone(), take.length);
        let halt = editing.halt.clone();
        let timeline = editing.timeline.downgrade();
        editing._sounds = Some(cx.spawn(async move |_, cx| {
            let mut rows: Vec<Sound> = Vec::new();
            let all = sounds.iter().map(|(title, part, _)| Sound {
                title: title.clone(),
                from: part.file_start,
                waveform: None,
            });
            rows.extend(all);
            for (index, (_, part, is_own)) in sounds.into_iter().enumerate() {
                let (playback, folder, halt) = (playback.clone(), folder.clone(), halt.clone());
                let read = move || match is_own && !is_file {
                    true => playback.waveform(&folder, &part.file, &halt),
                    false => playback.waveform_in_video(&folder, &part, length, &halt),
                };
                let waveform = cx.background_spawn(async move { read() }).await;
                rows[index].waveform = waveform.map(Arc::new);
                let rows = rows.clone();
                if timeline
                    .update(cx, |timeline, cx| timeline.set_sounds(rows, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
        self.sync_timeline(cx);
    }

    /// The sounds that are drawn, and whether each has a file of its own: those that are heard, the ones with a file
    /// first, as the others take longer to read.
    fn drawn_sounds(&self) -> Vec<(SharedString, Part, bool)> {
        let sounds = self.take.iter().flat_map(|take| &take.sounds);
        let heard = sounds.filter(|sound| self.is_heard(sound));
        let drawn = heard.filter_map(|sound| match &sound.parts[..] {
            [part] => {
                let title = SharedString::from(sound.label.clone());
                Some((title, part.clone(), sound.in_tile.is_none()))
            }
            _ => None,
        });
        let mut drawn: Vec<_> = drawn.collect();
        drawn.sort_by_key(|(.., is_own)| !is_own);
        drawn.truncate(SOUNDS);
        drawn
    }

    /// Shows the present times and the pictures of the video that is watched.
    pub(super) fn sync_timeline(&self, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else { return };
        let tile = self.solo.or_else(|| self.ranked(0));
        let pictures = tile.and_then(|tile| self.player()?.key_pictures(tile));
        let times = Times {
            length: self.length(),
            kept: self.edit.range(self.length()),
            now: self.position,
        };
        let bars = self.text_bars();
        editing.timeline.update(cx, |timeline, cx| {
            timeline.set_times(times, cx);
            timeline.set_bars(bars, cx);
            if pictures.is_some() {
                timeline.set_pictures(pictures, cx);
            }
        });
    }

    fn on_timeline(&mut self, event: TimelineEvent, cx: &mut Context<Self>) {
        match event {
            TimelineEvent::Seek { at, is_held } => {
                self.is_seeking = is_held;
                let how = if is_held { Seek::Drag } else { Seek::Exact };
                self.seek(at, how, cx);
            }
            TimelineEvent::Trim { edge, at, is_held } => self.trim(edge, at, is_held, cx),
            TimelineEvent::Pick { bar } => self.pick_text(bar, cx),
            TimelineEvent::Bar {
                bar,
                from,
                to,
                is_held,
            } => self.move_bar(bar, from..to, is_held, cx),
            TimelineEvent::Released => {
                let moved = self.editing.as_mut().and_then(|editing| {
                    editing.history.end_step();
                    editing.texts.let_go();
                    editing.moved.take()
                });
                if let Some(edge) = moved {
                    self.is_seeking = false;
                    self.tell_edit();
                    self.show_edge(edge, cx);
                    self.changed(cx);
                }
                self.let_go(cx);
            }
        }
    }

    /// Moves an end of what is kept.
    fn trim(&mut self, edge: Edge, at: Duration, is_held: bool, cx: &mut Context<Self>) {
        if self.is_locked() {
            return;
        }
        let length = self.length();
        let mut edit = self.edit.clone();
        match edge {
            Edge::Start => edit.set_start(at, length),
            Edge::End => edit.set_end(at, length),
        }
        // All of a drag is one step back.
        let goes_on = is_held
            && self.editing.as_mut().is_some_and(|editing| {
                let goes_on = editing.moved.replace(edge) == Some(edge);
                if !goes_on && wheel::is_turning(cx) {
                    // The arrow keys just before are not part of a turn of the wheel.
                    editing.history.end_step();
                }
                goes_on
            });
        self.change_on(edit, (edge.title(), goes_on), cx);
        if is_held {
            self.is_seeking = true;
            // The end is where the first picture is that is cut off, and the one before is the last to be seen.
            let kept = self.edit.range(length);
            let last = kept.end.saturating_sub(self.picture_time());
            let shown = match edge {
                Edge::Start => kept.start,
                Edge::End => last,
            };
            self.seek(shown, Seek::Drag, cx);
        } else {
            self.show_edge(edge, cx);
        }
    }

    fn show_edge(&mut self, edge: Edge, cx: &mut Context<Self>) {
        let kept = self.edit.range(self.length());
        let at = match edge {
            Edge::Start => kept.start,
            Edge::End => kept.end,
        };
        self.seek(at, Seek::Exact, cx);
    }

    /// How long a picture is on.
    fn picture_time(&self) -> Duration {
        let rate = self.take.as_ref().and_then(|take| take.picture_rate());
        rate.map_or(Duration::from_millis(10), |rate| rate.interval())
    }

    /// Lets what is kept begin with the picture that is seen, or end with it.
    pub(super) fn trim_here(&mut self, edge: Edge, cx: &mut Context<Self>) {
        let rate = self.take.as_ref().and_then(|take| take.picture_rate());
        let kept = self.edit.range(self.length());
        // At the end the last picture is seen, which begins before it.
        let at = self
            .position
            .min(kept.end.saturating_sub(Duration::from_nanos(1)));
        let (begins, ends) = match rate {
            Some(rate) => {
                let index = rate.index_at(at);
                (rate.time_of(index), rate.time_of(index + 1))
            }
            None => (self.position, self.position),
        };
        let mut edit = self.edit.clone();
        match edge {
            Edge::Start => edit.set_start(begins, self.length()),
            Edge::End => edit.set_end(ends, self.length()),
        }
        self.change_edit(edit, "", cx);
    }

    pub(super) fn clear_trim(&mut self, cx: &mut Context<Self>) {
        let mut edit = self.edit.clone();
        edit.clear_trim();
        self.change_edit(edit, "", cx);
    }

    /// Changes the edit in a step that can be undone. `kind` is that of [`History::record`]. False if there was nothing
    /// to change, and so is no step.
    pub(super) fn change_edit(&mut self, edit: Edit, kind: &str, cx: &mut Context<Self>) -> bool {
        if self.is_locked() {
            return false;
        }
        let Some(editing) = &mut self.editing else {
            return false;
        };
        // If something is dragged meanwhile, that goes on with a step after this one.
        editing.has_step = false;
        if edit == self.edit {
            return false;
        }
        let before = std::mem::replace(&mut self.edit, edit);
        editing.history.record(before, kind, Instant::now());
        self.edited(cx);
        true
    }

    /// The same, unless it goes on with a drag that has a step. All of a drag is one.
    pub(super) fn change_on(
        &mut self,
        edit: Edit,
        (kind, goes_on): (&str, bool),
        cx: &mut Context<Self>,
    ) {
        let has_step = (self.editing.as_ref()).is_some_and(|editing| editing.has_step);
        if !(goes_on && has_step) {
            let has_step = self.change_edit(edit, kind, cx);
            if let Some(editing) = &mut self.editing {
                editing.has_step = has_step;
            }
        } else if edit != self.edit && !self.is_locked() {
            self.edit = edit;
            self.edited(cx);
        }
    }

    pub(super) fn undo(&mut self, is_redo: bool, cx: &mut Context<Self>) {
        if self.is_locked() {
            return;
        }
        let Some(editing) = &mut self.editing else {
            return;
        };
        // What is still held has no step any more: an edge, a bar or a slider begins a new one, and a text on the stage
        // is dropped.
        editing.let_go();
        // The fields show what is there now, also the one that is being typed into.
        editing.texts.outdate();
        editing.effects.outdate();
        let other = match is_redo {
            true => editing.history.redo(&self.edit),
            false => editing.history.undo(&self.edit),
        };
        if let Some(other) = other {
            self.edit = other;
            self.edited(cx);
        }
    }

    pub(super) fn edited(&mut self, cx: &mut Context<Self>) {
        self.unsaved.draft = true;
        self.tell_edit();
        self.sync_timeline(cx);
        self.changed(cx);
    }

    /// Tells the player what is kept. While an edge is moved that is everything, as the pictures around it are
    /// looked for.
    pub(super) fn tell_edit(&mut self) {
        let edit = match &self.editing {
            Some(editing) => {
                let mut edit = self.edit.clone();
                if editing.moved.is_some() {
                    edit.clear_trim();
                }
                edit
            }
            None => Edit::default(),
        };
        if let Some(open) = &mut self.open
            && open.edit != edit
        {
            open.player.set_edit(Arc::new(edit.clone()));
            open.edit = edit;
        }
    }

    // Drawing

    /// What is edited, undoing, saving, and the way out.
    pub(super) fn render_edit_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editing = self.editing.as_ref()?;
        let tokens = cx.tokens();
        let title = match self.edits.base {
            Some(base) => format!("Editing {}", self.title_of(base)),
            None => "Editing the original".to_owned(),
        };
        let is_locked = self.is_locked();
        let state = if is_locked {
            "Being saved. It cannot be changed until then"
        } else if self.is_unsaved() {
            "Not saved yet"
        } else if self.is_saving() {
            "Being saved"
        } else if self.edit == Edit::default() {
            "Nothing is changed"
        } else {
            "Saved"
        };
        let step = |id: &'static str, sign, title: &'static str, press: Press, can: bool| {
            icon_button(id, sign, title, cx)
                .tooltip(hint(title, press, cx))
                .disabled(!can)
                .when(!can, |this| this.opacity(DISABLED))
        };
        let undo = step(
            "undo",
            "undo-2",
            "Undo",
            Press::Undo,
            editing.history.can_undo() && !is_locked,
        );
        let redo = step(
            "redo",
            "redo-2",
            "Redo",
            Press::Redo,
            editing.history.can_redo() && !is_locked,
        );
        let bar = div()
            .id("edit-bar")
            .role(Role::Group)
            .aria_label(title.clone())
            .test_support()
            .flex_none()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(u(120.0))
                    .child(div().truncate().line_height(u(16.0)).child(title))
                    .child(
                        div()
                            .id("edit-state")
                            .role(Role::Status)
                            .aria_label(state)
                            .test_support()
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(tokens.text_secondary)
                            .child(state),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(u(2.0))
                    .child(undo.on_click(cx.listener(|this, _, _, cx| this.undo(false, cx))))
                    .child(redo.on_click(cx.listener(|this, _, _, cx| this.undo(true, cx)))),
            )
            .child(self.render_save_button(cx))
            .child(
                Button::new("end-editing")
                    .outline()
                    .small()
                    .title("Done")
                    .tooltip(hint("Stop editing", Press::Edit, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.leave_editing(window, cx);
                    })),
            );
        Some(bar.into_any_element())
    }

    /// The timeline with what sets its ends, in the place of the bar with the time.
    pub(super) fn render_trim(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editing = self.editing.as_ref()?;
        let tokens = cx.tokens();
        let kept = self.edit.range(self.length());
        let is_locked = self.is_locked();
        let is_trimmed = self.edit.is_trimmed(self.length()) && !is_locked;
        let facts = format!(
            "Start {}  \u{b7}  End {}  \u{b7}  Length {}",
            precise(kept.start),
            precise(kept.end),
            precise(kept.end - kept.start)
        );
        let button = |id: &'static str, title: &'static str, about: &'static str, press: Press| {
            Button::new(id)
                .ghost()
                .small()
                .title(title)
                .tooltip(hint(about, press, cx))
        };
        let act = |press: Press| {
            cx.listener(move |this, event: &ClickEvent, window, cx| {
                if !event.is_keyboard() {
                    this.focus.focus(window, cx);
                }
                this.press(press, false, window, cx);
            })
        };
        let start = button(
            "set-start",
            "Set start",
            "Begin with this picture",
            Press::SetStart,
        );
        let end = button(
            "set-end",
            "Set end",
            "End after this picture",
            Press::SetEnd,
        );
        let clear = button("clear-trim", "Clear", "Keep all of it", Press::ClearTrim);
        let zoom = |id: &'static str, sign, title: &'static str, press: Press| {
            icon_button(id, sign, title, cx)
                .tooltip(hint(title, press, cx))
                .on_click(act(press))
        };
        let row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(4.0))
            .child(start.disabled(is_locked).on_click(act(Press::SetStart)))
            .child(end.disabled(is_locked).on_click(act(Press::SetEnd)))
            .child(clear.disabled(!is_trimmed).on_click(act(Press::ClearTrim)))
            .child(
                div()
                    .id("trim-times")
                    .role(Role::Status)
                    .aria_label(facts.clone())
                    .test_support()
                    .flex_1()
                    .min_w(u(120.0))
                    .px(u(4.0))
                    .truncate()
                    .text_size(u(text::SMALL))
                    .text_color(tokens.text_secondary)
                    .child(facts),
            )
            .child(zoom("zoom-out", "zoom-out", "Zoom out", Press::Zoom(false)))
            .child(zoom("zoom-in", "zoom-in", "Zoom in", Press::Zoom(true)));
        let shown = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    // The keys go on working after a click on the time.
                    this.focus.focus(window, cx);
                }),
            )
            .child(editing.timeline.clone())
            .child(row);
        Some(shown.into_any_element())
    }

    /// The note about changes from another time that no version has.
    pub(super) fn has_leftover(&self) -> bool {
        !self.is_editing() && self.status == Status::Ready && self.is_unsaved() && !self.is_saving()
    }

    /// What a version is called.
    pub(super) fn title_of(&self, number: u32) -> String {
        let version = self.edits.version(number);
        version.map_or_else(|| format!("v{number}"), |version| version.title())
    }
}

/// What a version is and when it was made, for its row: "0:07", "5.1 MB".
pub(in super::super) fn length_of(duration_ms: u64) -> String {
    clock(Duration::from_millis(duration_ms))
}

/// A reason as a sentence.
pub(super) fn because(error: &impl std::fmt::Display) -> String {
    sentence(&error.to_string())
}
