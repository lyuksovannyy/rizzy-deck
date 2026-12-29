//! The videos and sounds of a recording: which are shown and heard, how loud, and their files.

use super::actions::{Entry, Offer, opening, own};
use super::effects::{Control, Tab, Target};
use super::{RecordingPlayer, Standing};
use crate::pages::recorder::studio::main_width;
use crate::pages::recorder::text::{bytes, sentence, track_kind};
use crate::pages::recorder::widgets::{PANEL_INSET, icon_button};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{SteadyTooltip as _, icon, number};
use deck_recorder::takes::{MAX_DB, Part, ProblemWith, SILENT_DB, Sound, Tile, TrackView};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The height of a row, in design pixels.
const ROW: f32 = 32.0;
/// That of the title above what is off at first.
const HEADING: f32 = 32.0;
/// The space below the last row.
const BELOW: f32 = 4.0;
/// How much of the height the list may take, beside the list of recordings.
const SHARE: f32 = 0.38;
/// The same while the timeline is there, or little would be left of the videos.
const SHARE_EDITING: f32 = 0.2;
/// With the effects or the texts, whose fields are more.
const SHARE_PANEL: f32 = 0.32;
/// The height of the choice between this list, the effects and the texts, and of the last two.
const TABS: f32 = 36.0;
const PANEL: f32 = 224.0;
/// With less room than this the sizes of the files are left out.
const NARROW: f32 = 460.0;

/// What is said about something that is left out.
const NOT_SAVED: &str = "Not saved";

/// A volume as the user reads it.
pub(super) fn decibels(db: f32) -> String {
    if db <= SILENT_DB {
        return "Off".into();
    }
    let db = (db * 10.0).round() / 10.0;
    let sign = if db > 0.0 { "+" } else { "" };
    format!("{sign}{} dB", number(f64::from(db)))
}

impl RecordingPlayer {
    /// The list, or nothing while nobody knows what is in the recording. It is not drawn again for a picture
    /// or a new time.
    pub(super) fn tracks_view(&self) -> Option<AnyElement> {
        let take = self.take.as_ref()?;
        let count = take.tiles.len() + take.sounds.len();
        // The other languages of a film are saved as well.
        let has_others = take.tiles.iter().any(|tile| !tile.is_on)
            || take.sounds.iter().any(|sound| !sound.is_on);
        let heading = if has_others { HEADING } else { 0.0 };
        let height = count as f32 * ROW + heading + BELOW;
        let tab = self.tab();
        let height = match tab {
            Some(Tab::Tracks) => TABS + height,
            Some(_) => TABS + PANEL,
            None => height,
        };
        let mut style = StyleRefinement::default().w_full().flex_none().h(u(height));
        if self.standing == Standing::Beside {
            style = style.max_h(relative(match tab {
                Some(Tab::Tracks) => SHARE_EDITING,
                Some(_) => SHARE_PANEL,
                None => SHARE,
            }));
        }
        Some(self.tracks.clone().cached(style).into_any_element())
    }

    pub(super) fn render_tracks(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let below = match self.tab() {
            Some(Tab::Text) => self.render_text_panel(window, cx),
            Some(Tab::Effects) => self.render_effects_panel(window, cx),
            _ => self.render_list(window, cx),
        };
        match self.render_tabs(cx) {
            Some(tabs) => div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().h(u(TABS)).flex_none().px(u(PANEL_INSET)).child(tabs))
                .child(div().flex_1().min_h_0().child(below))
                .into_any_element(),
            None => below,
        }
    }

    fn render_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(take) = self.take.clone() else {
            return div().into_any_element();
        };
        let is_narrow = main_width(window) < NARROW;
        let mut index = 0;
        let mut groups: [Vec<AnyElement>; 2] = Default::default();
        for (at, tile) in take.tiles.iter().enumerate() {
            let row = self.render_video_row(index, (at, tile), is_narrow, cx);
            groups[usize::from(!tile.is_on)].push(row);
            index += 1;
        }
        for (at, sound) in take.sounds.iter().enumerate() {
            let row = self.render_sound_row(index, (at, sound), is_narrow, window, cx);
            groups[usize::from(!sound.is_on)].push(row);
            index += 1;
        }
        let [on, others] = groups;
        let heading = (!others.is_empty()).then(|| {
            div()
                .h(u(HEADING))
                .px(u(8.0))
                .flex()
                .items_end()
                .text_size(u(text::SMALL))
                .line_height(u(24.0))
                .text_color(cx.tokens().text_secondary)
                .child("Also recorded")
        });
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("tracks")
                    .role(Role::List)
                    .aria_label("Videos and sounds")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.tracks_scroll)
                    .px(u(PANEL_INSET))
                    .children(on)
                    .children(heading)
                    .children(others),
            )
            .vertical_scrollbar(&self.tracks_scroll)
            .into_any_element()
    }

    fn render_row(
        &self,
        (index, entry): (usize, Entry),
        switch: Option<AnyElement>,
        (sign, name, is_on): (&'static str, &str, bool),
        middle: AnyElement,
        parts: &[Part],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let color = match is_on {
            true => tokens.text_secondary,
            false => tokens.text_tertiary,
        };
        let label = SharedString::from(name.to_owned());
        let title = match parts.len() {
            1 => format!("Open the file of {name}"),
            n => format!("Open the folder with the {n} files of {name}"),
        };
        // The viewer has a button for its file.
        let open = opening(parts).filter(|_| self.session().is_some());
        let open = open.map(|offer| {
            icon_button(("file", index), "external-link", title, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.act(&offer.act, cx)))
        });
        let player = cx.weak_entity();
        div()
            .id(("track", index))
            .role(Role::ListItem)
            .aria_label(label.clone())
            .test_support()
            .h(u(ROW))
            .w_full()
            .flex()
            .items_center()
            .gap(u(8.0))
            .children(switch)
            .child(icon(sign, 14.0, color))
            .child(
                div()
                    .id(("track-name", index))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(!is_on, |this| this.text_color(tokens.text_tertiary))
                    .child(label),
            )
            .child(middle)
            // The rows without a file of their own keep the place of the button.
            .child(
                div()
                    .w(u(28.0))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .children(open),
            )
            .context_menu(move |menu, _, cx| Self::entry_menu(&player, entry, menu, cx))
            .into_any_element()
    }

    /// The button that turns a video or sound on and off.
    fn render_switch(
        &self,
        index: usize,
        sign: &'static str,
        name: &str,
        offer: Offer,
        cx: &mut Context<Self>,
    ) -> Button {
        let title = format!("{} {name}", offer.title);
        icon_button(("switch", index), sign, title, cx)
            .on_click(cx.listener(move |this, _, _, cx| this.act(&offer.act, cx)))
    }

    fn render_video_row(
        &self,
        index: usize,
        (at, tile): (usize, &Tile),
        is_narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_on = self.view.is_shown(&tile.id, tile.is_on);
        let sign = if is_on { "eye" } else { "eye-off" };
        let offer = self.video_switch(at, tile);
        let switch = self.render_switch(index, sign, &tile.label, offer, cx);
        let with = ProblemWith::Tile(tile.id.clone());
        let middle = match self.problem_with(&with) {
            Some(problem) => {
                self.render_problem(index, "Can\u{2019}t play this video", problem, cx)
            }
            None => {
                let size = tile.size().filter(|_| !is_narrow);
                let size = size.map(|(width, height)| format!("{width} \u{d7} {height}"));
                let is_kept = !self.is_editing() || self.is_kept(Target::Video(at));
                let last = if is_kept {
                    bytes(tile.bytes)
                } else {
                    NOT_SAVED.into()
                };
                let facts: Vec<_> = size.into_iter().chain([last]).collect();
                about(facts.join("  \u{b7}  "), cx).into_any_element()
            }
        };
        let (kind, _) = track_kind(tile.kind);
        // Where nothing can be played there is nothing to turn on.
        let has_failed = self.has_failed();
        let is_on = is_on || has_failed;
        let what = (kind, &*tile.label, is_on);
        let can_hide = !has_failed && self.session().is_some();
        self.render_row(
            (index, Entry::Video(at)),
            can_hide.then(|| switch.into_any_element()),
            what,
            middle,
            &tile.parts,
            cx,
        )
    }

    fn render_sound_row(
        &mut self,
        index: usize,
        (at, sound): (usize, &Sound),
        is_narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sign = match track_kind(sound.kind).0 {
            // The button beside it has the loudspeaker already.
            "volume-2" => "audio-lines",
            sign => sign,
        };
        if self.has_failed() {
            let size = about(bytes(sound.bytes), cx).into_any_element();
            let size = match sound.in_tile {
                Some(_) => div().into_any_element(),
                None => size,
            };
            return self.render_row(
                (index, Entry::Sound(at)),
                None,
                (sign, &sound.label, true),
                size,
                own(sound),
                cx,
            );
        }
        let volume = self.shown_volume(sound);
        let is_kept = !self.is_editing() || self.is_kept(Target::Sound(at));
        let is_heard = self.is_heard(sound);
        let name = sound.label.clone();
        let state = if is_heard { "volume-2" } else { "volume-x" };
        let offer = self.sound_switch(at, sound);
        let switch = self.render_switch(index, state, &name, offer, cx);
        let with = ProblemWith::Sound(sound.id.clone());
        let middle = if let Some(problem) = self.problem_with(&with) {
            self.render_problem(index, "Can\u{2019}t play this sound", problem, cx)
        } else {
            let slider = self.volume_of(sound, volume, window, cx);
            let is_locked = self.is_editing() && self.is_locked();
            let look = Slider::new(&slider)
                .disabled(is_locked)
                .accessibility_label(format!("Volume of {name}"));
            let slider = crate::ui::wheel_slider(&slider, (!is_locked).then_some(1.0), look, cx);
            let size = (!is_narrow || !is_kept).then(|| {
                let size = match sound.in_tile {
                    _ if !is_kept => NOT_SAVED.to_owned(),
                    Some(_) => String::new(),
                    None => bytes(sound.bytes),
                };
                about(size, cx).w(u(56.0)).text_right()
            });
            let width = if is_narrow { 64.0 } else { 104.0 };
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(div().w(u(width)).flex_none().child(slider))
                .child(about(decibels(volume), cx).w(u(56.0)).text_right())
                .children(size)
                .into_any_element()
        };
        let what = (sign, &*sound.label, is_heard);
        self.render_row(
            (index, Entry::Sound(at)),
            Some(switch.into_any_element()),
            what,
            middle,
            own(sound),
            cx,
        )
    }

    fn render_problem(
        &self,
        index: usize,
        title: &'static str,
        why: String,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let why = SharedString::from(sentence(&why));
        div()
            .id(("track-problem", index))
            .test_support()
            .flex_none()
            .text_size(u(text::SMALL))
            .text_color(tokens.danger)
            .child(title)
            .steady_tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx))
            .into_any_element()
    }

    /// Changes how a video or sound is watched.
    pub(super) fn change(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut TrackView),
    ) {
        self.view.change_track(id, change);
        self.unsaved.view = true;
        self.changed(cx);
    }

    fn volume_of(
        &mut self,
        sound: &Sound,
        db: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SliderState> {
        let wanted = db.clamp(SILENT_DB, MAX_DB);
        if let Some(slider) = self.volumes.get(&sound.id) {
            let slider = slider.clone();
            if (slider.read(cx).value().start() - wanted).abs() > 0.05 {
                slider.update(cx, |slider, cx| slider.set_value(wanted, window, cx));
            }
            return slider;
        }
        let slider = cx.new(|_| {
            SliderState::new()
                .min(SILENT_DB)
                .max(MAX_DB)
                .step(1.0)
                .default_value(wanted)
        });
        let id = sound.id.clone();
        cx.subscribe_in(&slider, window, move |this, _, event, window, cx| {
            if this.is_editing() {
                // There it is what is saved, and can be undone.
                this.on_slider(Control::Volume, &id, event, window, cx);
                return;
            }
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            let db = value.start();
            if (this.view.track(&id).volume_db - db).abs() > 0.05 {
                this.change(&id, cx, |track| track.volume_db = db);
            }
        })
        .detach();
        self.volumes.insert(sound.id.clone(), slider.clone());
        slider
    }
}

fn about(words: String, cx: &App) -> Div {
    div()
        .flex_none()
        .whitespace_nowrap()
        .text_size(u(text::SMALL))
        .text_color(cx.tokens().text_secondary)
        .child(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn volumes_are_written_short() {
        assert_eq!(decibels(0.0), "0 dB");
        assert_eq!(decibels(3.0), "+3 dB");
        assert_eq!(decibels(SILENT_DB), "Off");
    }
}
