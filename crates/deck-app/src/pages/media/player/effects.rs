//! What is changed about how single videos and sounds look and sound, whether they are saved at all, and how all of it
//! fades in and out.
//!
//! The effects themselves are in `deck_recorder::takes`, which the player and whoever saves use alike. Here is only
//! what the user can set ([`Control`]), and for what ([`Target`]). `effects_panel` has the widgets.

use super::RecordingPlayer;
use super::actions::{Act, Entry, Offer};
use super::effects_panel::EffectFields;
use super::tracks::decibels;
use crate::ui::percent;
use deck_recorder::Crop;
use deck_recorder::takes::{Edit, MAX_DB, PROGRAM, SILENT_DB, Sound, TrackEdit};
use gpui_kit::*;

/// What something is changed about, by its place in the take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Everything alike.
    Whole,
    Video(usize),
    Sound(usize),
}

/// What is shown below the videos while a recording is edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Tracks,
    Effects,
    Text,
}

impl Tab {
    pub const ALL: [Self; 3] = [Self::Tracks, Self::Effects, Self::Text];
}

/// One thing that can be set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    FadeIn,
    FadeOut,
    Brightness,
    Contrast,
    Saturation,
    Blur,
    Crop,
    Turn,
    Size,
    Volume,
    ReduceNoise,
    EvenVolume,
}

impl Control {
    const WHOLE: [Self; 2] = [Self::FadeIn, Self::FadeOut];
    const VIDEO: [Self; 6] = [
        Self::Brightness,
        Self::Contrast,
        Self::Saturation,
        Self::Blur,
        Self::Crop,
        Self::Turn,
    ];
    /// A GIF has no light between two pictures, and no more colors than it needs.
    const GIF: [Self; 3] = [Self::Crop, Self::Turn, Self::Size];
    const SOUND: [Self; 3] = [Self::Volume, Self::ReduceNoise, Self::EvenVolume];

    /// Everything that can be set about this.
    pub const fn of(target: Target, is_gif: bool) -> &'static [Self] {
        match target {
            Target::Video(_) if is_gif => &Self::GIF,
            Target::Whole => &Self::WHOLE,
            Target::Video(_) => &Self::VIDEO,
            Target::Sound(_) => &Self::SOUND,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::FadeIn => "Fade in",
            Self::FadeOut => "Fade out",
            Self::Brightness => "Brightness",
            Self::Contrast => "Contrast",
            Self::Saturation => "Saturation",
            Self::Blur => "Blur",
            Self::Crop => "Crop",
            Self::Turn => "Turn",
            Self::Size => "Size",
            Self::Volume => "Volume",
            Self::ReduceNoise => "Reduce noise",
            Self::EvenVolume => "Even out volume",
        }
    }

    /// The least and the most that a slider sets it to, and its steps. `None` for what is no number.
    pub const fn range(self) -> Option<(f32, f32, f32)> {
        match self {
            Self::FadeIn | Self::FadeOut => Some((0.0, 10.0, 0.1)),
            Self::Brightness | Self::Contrast | Self::Saturation => Some((-100.0, 100.0, 1.0)),
            Self::Blur => Some((0.0, 100.0, 1.0)),
            Self::Size => Some((10.0, 100.0, 5.0)),
            Self::Volume => Some((SILENT_DB, MAX_DB, 0.5)),
            Self::Crop | Self::Turn | Self::ReduceNoise | Self::EvenVolume => None,
        }
    }

    /// How far Ctrl and a notch of the wheel go: by 1 of what the slider shows. A fade shows tenths of a second.
    pub const fn notch(self) -> f64 {
        match self {
            Self::FadeIn | Self::FadeOut => 0.1,
            _ => 1.0,
        }
    }

    /// What it is set to if nothing is changed.
    pub const fn unchanged(self) -> f32 {
        match self {
            Self::Size => 100.0,
            _ => 0.0,
        }
    }

    /// What it is set to, as the slider counts. What is on is 1.
    pub fn value(self, edit: &Edit, id: &str) -> f32 {
        let track = edit.track(id);
        let is_on = |is_on: bool| if is_on { 1.0 } else { 0.0 };
        match self {
            Self::FadeIn => edit.fade_in_ms as f32 / 1000.0,
            Self::FadeOut => edit.fade_out_ms as f32 / 1000.0,
            Self::Brightness => track.look.brightness * 100.0,
            Self::Contrast => track.look.contrast * 100.0,
            Self::Saturation => track.look.saturation * 100.0,
            Self::Blur => track.look.blur * 100.0,
            Self::Size => track.percent() as f32,
            Self::Volume => track.sound.volume_db,
            Self::Crop => is_on(!track.crop.is_none()),
            Self::Turn => is_on(!track.is_upright()),
            Self::ReduceNoise => is_on(track.sound.reduce_noise),
            Self::EvenVolume => is_on(track.sound.even_volume),
        }
    }

    /// Sets it, counted likewise. A crop and a turn can only be taken back like this, with 0.
    pub fn set(self, edit: &mut Edit, id: &str, value: f32) {
        let millis = || (value.max(0.0) * 1000.0).round() as u32;
        let part = (value / 100.0).clamp(-1.0, 1.0);
        let is_on = value > 0.0;
        match self {
            Self::FadeIn => edit.fade_in_ms = millis(),
            Self::FadeOut => edit.fade_out_ms = millis(),
            Self::Brightness => edit.change_track(id, |track| track.look.brightness = part),
            Self::Contrast => edit.change_track(id, |track| track.look.contrast = part),
            Self::Saturation => edit.change_track(id, |track| track.look.saturation = part),
            Self::Blur => edit.change_track(id, |track| track.look.blur = part.max(0.0)),
            Self::Size => edit.change_track(id, |track| {
                track.set_percent(value.clamp(1.0, 100.0).round() as u16);
            }),
            Self::Volume => edit.change_track(id, |track| {
                track.sound.volume_db = value.clamp(SILENT_DB, MAX_DB);
            }),
            Self::Crop | Self::Turn if is_on => {}
            Self::Turn => edit.change_track(id, |track| {
                (track.turn, track.is_flipped) = (0, false);
            }),
            Self::Crop => edit.change_track(id, |track| track.crop = Crop::default()),
            Self::ReduceNoise => {
                edit.change_track(id, |track| track.sound.reduce_noise = is_on);
            }
            Self::EvenVolume => edit.change_track(id, |track| track.sound.even_volume = is_on),
        }
    }

    pub fn is_changed(self, edit: &Edit, id: &str) -> bool {
        self.value(edit, id) != self.unchanged()
    }

    /// A value as the user reads it.
    pub fn words(self, value: f32) -> String {
        match self {
            Self::FadeIn | Self::FadeOut if value <= 0.0 => "Off".to_owned(),
            Self::FadeIn | Self::FadeOut => format!("{value:.1} s"),
            Self::Volume => decibels(value),
            Self::Blur | Self::Size => percent(f64::from(value) / 100.0),
            _ => {
                let value = value.round() + 0.0;
                let sign = if value > 0.0 { "+" } else { "" };
                format!("{sign}{value}")
            }
        }
    }
}

/// How a value is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// At once.
    Click,
    /// In steps that may follow each other quickly, and are one step back then.
    Key,
    /// By the pointer, until that lets go. All of it is one step back.
    Drag,
}

/// The effects while a recording is edited.
pub(super) struct Effects {
    pub target: Option<Target>,
    /// It was chosen with a key, and may be out of view.
    pub has_moved: bool,
    /// The slider that the pointer holds, and for what. All of a drag is one step back.
    held: Option<(Control, String)>,
    pub fields: Option<EffectFields>,
    /// The first number of the crop gets the keyboard as soon as it is there.
    pub wants_crop: bool,
    pub list: FocusHandle,
}

impl Effects {
    pub fn new(cx: &mut Context<RecordingPlayer>) -> Self {
        Self {
            target: None,
            has_moved: false,
            held: None,
            fields: None,
            wants_crop: false,
            list: cx.focus_handle().tab_index(0).tab_stop(true),
        }
    }

    pub fn let_go(&mut self) {
        self.held = None;
    }

    /// The fields may show what is no longer so.
    pub fn outdate(&mut self) {
        if let Some(fields) = &mut self.fields {
            fields.outdate();
        }
    }
}

impl RecordingPlayer {
    pub(super) fn effects(&self) -> Option<&Effects> {
        Some(&self.editing.as_ref()?.effects)
    }

    pub(super) fn effects_mut(&mut self) -> Option<&mut Effects> {
        Some(&mut self.editing.as_mut()?.effects)
    }

    /// Whether the list of what has effects has the keyboard.
    pub(super) fn is_on_effects(&self, window: &Window) -> bool {
        self.effects()
            .is_some_and(|effects| effects.list.is_focused(window))
    }

    /// Everything that something can be changed about, as it is listed.
    pub(super) fn targets(&self) -> Vec<Target> {
        let take = self.take.as_ref();
        let (videos, sounds) = take.map_or((0, 0), |take| (take.tiles.len(), take.sounds.len()));
        let videos = (0..videos).map(Target::Video);
        let sounds = (0..sounds).map(Target::Sound);
        // Its fades are those of a video and of sounds.
        let whole = (!self.is_gif()).then_some(Target::Whole);
        whole.into_iter().chain(videos).chain(sounds).collect()
    }

    /// What the controls are about: what was chosen, or else the video that is seen best.
    pub fn effect_target(&self) -> Option<Target> {
        let chosen = self.effects()?.target;
        chosen.or_else(|| {
            let video = self.solo.or_else(|| self.ranked(0)).map(Target::Video);
            video.or_else(|| self.targets().get(1).copied())
        })
    }

    /// What the edit calls it; empty for the whole.
    pub(super) fn target_id(&self, target: Target) -> String {
        let take = self.take.as_ref();
        let id = take.and_then(|take| match target {
            Target::Whole => None,
            Target::Video(at) => take.tiles.get(at).map(|tile| &tile.id),
            Target::Sound(at) => take.sounds.get(at).map(|sound| &sound.id),
        });
        id.cloned().unwrap_or_default()
    }

    pub(super) fn target_name(&self, target: Target) -> String {
        let take = self.take.as_ref();
        let name = take.and_then(|take| match target {
            Target::Whole => None,
            Target::Video(at) => take.tiles.get(at).map(|tile| &tile.label),
            Target::Sound(at) => take.sounds.get(at).map(|sound| &sound.label),
        });
        name.cloned().unwrap_or_else(|| {
            let whole = match self.session() {
                Some(_) => "Whole recording",
                None => "Whole file",
            };
            whole.to_owned()
        })
    }

    /// The tab that is open; `None` unless something is edited.
    pub(super) fn tab(&self) -> Option<Tab> {
        self.take.as_ref()?;
        Some(self.editing.as_ref()?.tab)
    }

    pub(super) fn open_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if let Some(editing) = &mut self.editing {
            editing.tab = tab;
        }
        cx.notify();
    }

    pub(super) fn choose_target(&mut self, target: Target, cx: &mut Context<Self>) {
        self.is_used = true;
        if let Some(effects) = self.effects_mut() {
            effects.let_go();
            effects.target = Some(target);
        }
        // There is one selection, and the keys are about that.
        self.select_text(None, cx);
    }

    /// Chooses the next one in the list, or the one before.
    pub(super) fn step_target(&mut self, by: isize, cx: &mut Context<Self>) {
        let all = self.targets();
        let now = all
            .iter()
            .position(|target| Some(*target) == self.effect_target());
        // There is at least one.
        let to = now
            .unwrap_or(0)
            .saturating_add_signed(by)
            .min(all.len() - 1);
        self.choose_target(all[to], cx);
        if let Some(effects) = self.effects_mut() {
            effects.has_moved = true;
        }
    }

    // Changing them

    /// Sets something to a value.
    pub(super) fn set_control(
        &mut self,
        control: Control,
        id: &str,
        value: f32,
        by: By,
        cx: &mut Context<Self>,
    ) {
        // The smallest step of a slider is a hundredth: a fade that is turned with Shift.
        if (control.value(&self.edit, id) - value).abs() < 0.005 {
            return;
        }
        let mut edit = self.edit.clone();
        control.set(&mut edit, id, value);
        let held = (by == By::Drag).then(|| (control, id.to_owned()));
        let before = self
            .effects_mut()
            .and_then(|effects| std::mem::replace(&mut effects.held, held.clone()));
        let kind = match by {
            By::Key => format!("{} {id}", control.title()),
            By::Click | By::Drag => String::new(),
        };
        let goes_on = held.is_some() && before == held;
        self.change_on(edit, (&kind, goes_on), cx);
    }

    pub(super) fn reset_control(&mut self, control: Control, id: &str, cx: &mut Context<Self>) {
        let mut edit = self.edit.clone();
        control.set(&mut edit, id, control.unchanged());
        self.change_edit(edit, "", cx);
    }

    /// Changes how much is cut off at one side.
    pub(super) fn set_crop(&mut self, side: usize, percent: f64, cx: &mut Context<Self>) {
        let Some(target @ Target::Video(_)) = self.effect_target() else {
            return;
        };
        let id = self.target_id(target);
        let mut edit = self.edit.clone();
        edit.change_track(&id, |track| {
            let crop = &mut track.crop;
            let (one, other) = match side {
                0 => (&mut crop.left, crop.right),
                1 => (&mut crop.top, crop.bottom),
                2 => (&mut crop.right, crop.left),
                _ => (&mut crop.bottom, crop.top),
            };
            // At least a twentieth is left.
            *one = (percent as f32 / 100.0).clamp(0.0, (0.95 - other).max(0.0));
        });
        self.change_edit(edit, &format!("crop {side} {id}"), cx);
    }

    /// Turns a video as it is seen by so many quarters, clockwise.
    pub(super) fn turn_video(&mut self, id: &str, quarters: i32, cx: &mut Context<Self>) {
        let mut edit = self.edit.clone();
        edit.change_track(id, |track| track.turn_by(quarters));
        self.change_edit(edit, "", cx);
    }

    /// Lets left and right of it change places.
    pub(super) fn flip_video(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut edit = self.edit.clone();
        edit.change_track(id, TrackEdit::flip);
        self.change_edit(edit, "", cx);
    }

    /// Everything that can be set about it.
    pub(super) fn controls_of(&self, target: Target) -> &'static [Control] {
        Control::of(target, self.is_gif())
    }

    /// Whether anything but its presence is changed about it.
    pub(super) fn has_effects(&self, target: Target) -> bool {
        let id = self.target_id(target);
        let mut controls = self.controls_of(target).iter();
        controls.any(|control| control.is_changed(&self.edit, &id))
    }

    pub(super) fn has_any_effects(&self) -> bool {
        let mut all = self.targets().into_iter();
        all.any(|target| self.has_effects(target))
    }

    fn without_effects(&self, edit: &mut Edit, target: Target) {
        let id = self.target_id(target);
        for control in self.controls_of(target) {
            control.set(edit, &id, control.unchanged());
        }
    }

    pub(super) fn reset_effects(&mut self, target: Target, cx: &mut Context<Self>) {
        let mut edit = self.edit.clone();
        self.without_effects(&mut edit, target);
        self.change_edit(edit, "", cx);
    }

    pub(super) fn reset_all_effects(&mut self, cx: &mut Context<Self>) {
        let mut edit = self.edit.clone();
        for target in self.targets() {
            self.without_effects(&mut edit, target);
        }
        self.change_edit(edit, "", cx);
    }

    // What is saved

    /// Whether it is in what is saved.
    pub(super) fn is_kept(&self, target: Target) -> bool {
        let id = self.target_id(target);
        self.edit.is_kept(&id, self.video_of(target).as_deref())
    }

    /// The id of the video whose file a sound is in.
    fn video_of(&self, target: Target) -> Option<String> {
        match target {
            Target::Sound(at) => self.take.as_ref()?.sounds.get(at)?.in_tile.clone(),
            _ => None,
        }
    }

    /// Whether it is left out because the video is that it is a part of.
    pub(super) fn goes_with_video(&self, target: Target) -> bool {
        let video = self.video_of(target);
        video.is_some_and(|video| !self.edit.is_kept(&video, None))
    }

    /// Whether it can be left out of what is saved, or taken in again. A film is none without its video, and a song none
    /// without its sound.
    pub(super) fn can_leave_out(&self, target: Target) -> bool {
        let is_needed = self.session().is_none() && self.video_of(target).is_none();
        !is_needed && !self.is_locked() && !self.goes_with_video(target)
    }

    /// Whether anything is saved. A sound without its video is none.
    pub(super) fn keeps_something(&self) -> bool {
        let take = self.original.as_ref().or(self.take.as_ref());
        take.is_none_or(|take| {
            let videos = take.tiles.iter().map(|tile| &tile.id);
            let own = take.sounds.iter().filter(|sound| sound.in_tile.is_none());
            let mut all = videos.chain(own.map(|sound| &sound.id));
            all.any(|id| self.edit.is_kept(id, None))
        })
    }

    pub(super) fn keep_or_leave(&mut self, target: Target, cx: &mut Context<Self>) {
        let id = self.target_id(target);
        if id.is_empty() {
            return;
        }
        let mut edit = self.edit.clone();
        edit.change_track(&id, |track| track.is_left_out = !track.is_left_out);
        self.change_edit(edit, "", cx);
    }

    // What is offered

    /// Resetting everything there is about it.
    pub(super) fn reset_offer(&self, target: Target) -> Option<Offer> {
        let title = match target {
            Target::Whole => "Reset the fades",
            _ => "Reset effects",
        };
        (self.has_effects(target) && !self.is_locked())
            .then(|| Offer::new(title, Act::ResetEffects(target)))
    }

    pub(super) fn reset_all_offer(&self) -> Option<Offer> {
        (self.has_any_effects() && !self.is_locked())
            .then(|| Offer::new("Reset all effects", Act::ResetAllEffects))
    }

    /// What can be done with it while the recording is edited.
    pub(super) fn effect_offers(&self, target: Target) -> Vec<Vec<Offer>> {
        if !self.is_editing() || self.arranging.is_some() || self.has_failed() {
            return Vec::new();
        }
        let mut groups = Vec::new();
        let is_open = self.tab() == Some(Tab::Effects) && self.effect_target() == Some(target);
        let open = (!is_open).then(|| Offer::new("Change effects", Act::ShowEffects(target)));
        let reset = self.reset_offer(target);
        groups.push(open.into_iter().chain(reset).collect());
        if target == Target::Whole {
            groups.push(self.reset_all_offer().into_iter().collect());
        } else if self.can_leave_out(target) {
            let title = match self.is_kept(target) {
                true => "Leave out when saving",
                false => "Include when saving",
            };
            groups.push(vec![Offer::new(title, Act::KeepOrLeave(target))]);
        }
        groups
    }

    /// What there is to say about one of them that can neither be seen nor heard here.
    pub(super) fn effect_notes(&self, target: Target) -> Vec<&'static str> {
        let mut notes = Vec::new();
        let Some(take) = &self.take else {
            return notes;
        };
        let is_kept = self.is_kept(target);
        match target {
            Target::Whole if self.session().is_none() => {
                notes.push(match self.is_only_sound() {
                    true => "It comes up from silence, and goes again at the end.",
                    false => "It comes up from black and silence, and goes again at the end.",
                });
            }
            Target::Whole => notes.push(
                "Every video comes up from black and every sound from silence, and they go again at the end.",
            ),
            _ if self.goes_with_video(target) => {
                notes.push("Its video is left out, and this sound with it.");
            }
            _ if !is_kept && self.session().is_none() => {
                notes.push("It is not in what is saved.");
            }
            _ if !is_kept => notes.push(
                "It is not in what is saved. Overwriting the original deletes it there, too.",
            ),
            Target::Video(at) => {
                let tile = take.tiles.get(at);
                if tile.is_some_and(|tile| !self.view.is_shown(&tile.id, tile.is_on)) {
                    notes.push("It is hidden here, but it is saved.");
                }
            }
            Target::Sound(at) => {
                let Some(sound) = take.sounds.get(at) else {
                    return notes;
                };
                if !self.is_heard(sound) {
                    notes.push("It is muted here, but it is saved as it is set here.");
                }
                if sound.in_tile.as_deref() == Some(PROGRAM)
                    && take.sounds.iter().filter(|other| other.in_tile == sound.in_tile).count() > 1
                {
                    notes.push(
                        "The mix and the single sounds in this video are separate. A change to one is not in the others.",
                    );
                }
            }
        }
        notes
    }

    /// The changes to one of them in a few words, for the list.
    pub(super) fn effect_words(&self, target: Target) -> String {
        if !self.is_kept(target) {
            return "Not saved".to_owned();
        }
        let id = self.target_id(target);
        let changed = self.controls_of(target).iter();
        let changed = changed.filter(|control| control.is_changed(&self.edit, &id));
        let words: Vec<_> = changed.map(|control| control.title()).collect();
        words.join(", ")
    }

    /// How loud a sound is that the list of tracks shows: that of the edit, or else that of the view.
    pub(super) fn shown_volume(&self, sound: &Sound) -> f32 {
        match self.is_editing() {
            true => self.edit.track(&sound.id).sound.volume_db,
            false => self.view.track(&sound.id).volume_db,
        }
    }
}

impl From<Target> for Entry {
    fn from(target: Target) -> Self {
        match target {
            Target::Whole => Self::Whole,
            Target::Video(at) => Self::Video(at),
            Target::Sound(at) => Self::Sound(at),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn every_control_sets_what_it_shows_and_takes_it_back() {
        let targets = [Target::Whole, Target::Video(0), Target::Sound(0)];
        let all = targets.into_iter().flat_map(|it| Control::of(it, false));
        for control in all.chain(Control::of(Target::Video(0), true)) {
            let mut edit = Edit::default();
            assert!(!control.is_changed(&edit, "a"));
            let value = match control {
                Control::Size => 50.0,
                _ => control.range().map_or(1.0, |(_, most, _)| most),
            };
            if *control == Control::Crop {
                edit.change_track("a", |track| track.crop.left = 0.2);
            } else if *control == Control::Turn {
                edit.change_track("a", |track| track.turn_by(1));
            } else {
                control.set(&mut edit, "a", value);
            }
            assert_eq!(control.value(&edit, "a"), value, "{control:?}");
            assert!(control.is_changed(&edit, "a") && !edit.is_empty());
            control.set(&mut edit, "a", control.unchanged());
            assert!(edit.is_empty(), "{control:?}");
        }
    }

    #[test]
    fn values_are_written_short() {
        assert_eq!(Control::Brightness.words(20.0), "+20");
        assert_eq!(Control::Contrast.words(-0.2), "0");
        assert_eq!(Control::Contrast.words(-7.0), "-7");
        assert_eq!(Control::Blur.words(35.0), "35 %");
        assert_eq!(Control::FadeIn.words(0.0), "Off");
        assert_eq!(Control::FadeOut.words(1.5), "1.5 s");
        assert_eq!(Control::Volume.words(-3.5), "-3.5 dB");
    }
}
