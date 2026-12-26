//! The videos and sounds of a recording: which are shown and heard, how loud, and their files.

use super::super::studio::main_width;
use super::super::text::{bytes, sentence, track_kind};
use super::super::widgets::{PANEL_INSET, icon_button};
use super::{PlayerRequest, RecordingPlayer, Standing};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{icon, number};
use deck_recorder::takes::{MAX_DB, Part, ProblemWith, SILENT_DB, Sound, Tile, TrackView};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;

/// The height of a row, in design pixels.
const ROW: f32 = 32.0;
/// That of the title above what is off at first.
const HEADING: f32 = 32.0;
/// The space below the last row.
const BELOW: f32 = 4.0;
/// How much of the height the list may take, beside the list of recordings.
const SHARE: f32 = 0.38;
/// With less room than this the sizes of the files are left out.
const NARROW: f32 = 460.0;

/// A volume as the user reads it.
fn decibels(db: f32) -> String {
    if db <= SILENT_DB {
        return "Off".into();
    }
    let db = (db * 10.0).round() / 10.0;
    let sign = if db > 0.0 { "+" } else { "" };
    format!("{sign}{} dB", number(f64::from(db)))
}

/// What opens a video or sound with another program: its file, or the folder if there are more.
fn target(parts: &[Part]) -> Option<PathBuf> {
    match parts {
        [part] => Some(part.file.clone()),
        [part, ..] => part.file.parent().map(ToOwned::to_owned),
        [] => None,
    }
}

impl RecordingPlayer {
    /// The list, or nothing while nobody knows what is in the recording. It is not drawn again for a picture
    /// or a new time.
    pub(super) fn tracks_view(&self) -> Option<AnyElement> {
        let take = self.take.as_ref()?;
        let count = take.tiles.len() + take.sounds.len();
        let has_others = take.tiles.iter().any(|tile| !tile.is_on)
            || take.sounds.iter().any(|sound| !sound.is_on);
        let heading = if has_others { HEADING } else { 0.0 };
        let height = count as f32 * ROW + heading + BELOW;
        let mut style = StyleRefinement::default().w_full().flex_none().h(u(height));
        if self.standing == Standing::Beside {
            style = style.max_h(relative(SHARE));
        }
        Some(self.tracks.clone().cached(style).into_any_element())
    }

    pub(super) fn render_tracks(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(take) = self.take.clone() else {
            return div().into_any_element();
        };
        let is_narrow = main_width(window) < NARROW;
        let mut index = 0;
        let mut groups: [Vec<AnyElement>; 2] = Default::default();
        for tile in &take.tiles {
            let row = self.render_video_row(index, tile, is_narrow, cx);
            groups[usize::from(!tile.is_on)].push(row);
            index += 1;
        }
        for sound in &take.sounds {
            let row = self.render_sound_row(index, sound, is_narrow, window, cx);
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
        index: usize,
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
        let opened = target(parts);
        let title = match parts.len() {
            1 => format!("Open the file of {name}"),
            n => format!("Open the folder with the {n} files of {name}"),
        };
        let open = opened.map(|file| {
            icon_button(("file", index), "external-link", title, cx).on_click(cx.listener(
                move |_, _, _, cx| {
                    cx.emit(PlayerRequest::Open(file.clone()));
                },
            ))
        });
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
            .into_any_element()
    }

    fn render_video_row(
        &self,
        index: usize,
        tile: &Tile,
        is_narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_on = self.view.is_shown(&tile.id, tile.is_on);
        let name = tile.label.clone();
        let (sign, title) = match is_on {
            true => ("eye", format!("Hide {name}")),
            false => ("eye-off", format!("Show {name}")),
        };
        let (id, default) = (tile.id.clone(), tile.is_on);
        let switch = icon_button(("switch", index), sign, title, cx).on_click(cx.listener(
            move |this, _, _, cx| {
                let is_shown = !this.view.is_shown(&id, default);
                this.solo = None;
                this.change(&id, cx, |track| {
                    track.is_shown = (is_shown != default).then_some(is_shown);
                });
            },
        ));
        let with = ProblemWith::Tile(tile.id.clone());
        let middle = match self.problem_with(&with) {
            Some(problem) => {
                self.render_problem(index, "Can\u{2019}t play this video", problem, cx)
            }
            None => {
                let size = tile.size().filter(|_| !is_narrow);
                let size = size.map(|(width, height)| format!("{width} \u{d7} {height}"));
                let facts: Vec<_> = size.into_iter().chain([bytes(tile.bytes)]).collect();
                about(facts.join("  \u{b7}  "), cx).into_any_element()
            }
        };
        let (kind, _) = track_kind(tile.kind);
        // Where nothing can be played there is nothing to turn on.
        let has_failed = self.has_failed();
        let is_on = is_on || has_failed;
        let what = (kind, &*tile.label, is_on);
        self.render_row(
            index,
            (!has_failed).then(|| switch.into_any_element()),
            what,
            middle,
            &tile.parts,
            cx,
        )
    }

    fn render_sound_row(
        &mut self,
        index: usize,
        sound: &Sound,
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
                index,
                None,
                (sign, &sound.label, true),
                size,
                own(sound),
                cx,
            );
        }
        let track = self.view.track(&sound.id);
        let is_heard = self.view.is_shown(&sound.id, sound.is_on) && !track.is_muted;
        let name = sound.label.clone();
        let (state, title) = match is_heard {
            true => ("volume-2", format!("Mute {name}")),
            false => ("volume-x", format!("Unmute {name}")),
        };
        let (id, default) = (sound.id.clone(), sound.is_on);
        let switch = icon_button(("switch", index), state, title, cx).on_click(cx.listener(
            move |this, _, _, cx| {
                this.change(&id, cx, |track| hear(track, default, !is_heard));
            },
        ));
        let with = ProblemWith::Sound(sound.id.clone());
        let middle =
            if let Some(problem) = self.problem_with(&with) {
                self.render_problem(index, "Can\u{2019}t play this sound", problem, cx)
            } else {
                let slider = self.volume_of(sound, track.volume_db, window, cx);
                let size = (!is_narrow).then(|| {
                    let size = match sound.in_tile {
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
                    .child(div().w(u(width)).flex_none().child(
                        Slider::new(&slider).accessibility_label(format!("Volume of {name}")),
                    ))
                    .child(about(decibels(track.volume_db), cx).w(u(56.0)).text_right())
                    .children(size)
                    .into_any_element()
            };
        let what = (sign, &*sound.label, is_heard);
        self.render_row(
            index,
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
            .tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx))
            .into_any_element()
    }

    /// Changes how a video or sound is watched.
    fn change(&mut self, id: &str, cx: &mut Context<Self>, change: impl FnOnce(&mut TrackView)) {
        self.view.change_track(id, change);
        self.unsaved.0 = true;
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
            if (slider.read(cx).value().start() - wanted).abs() > 0.3 {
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
        cx.subscribe(&slider, move |this, _, event, cx| {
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

/// The files that are only for this sound.
fn own(sound: &Sound) -> &[Part] {
    match sound.in_tile {
        Some(_) => &[],
        None => &sound.parts,
    }
}

/// Makes a sound heard, or silent. One that is on by itself is only muted, so that it comes back at once;
/// one of the others is not read at all while it is off.
fn hear(track: &mut TrackView, is_on: bool, is_heard: bool) {
    track.is_muted = is_on && !is_heard;
    track.is_shown = (is_heard && !is_on).then_some(true);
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
    fn sounds_are_muted_or_left_out() {
        let mut track = TrackView::default();
        hear(&mut track, true, false);
        assert!(track.is_muted && track.is_shown.is_none());
        hear(&mut track, true, true);
        assert_eq!(track, TrackView::default());
        hear(&mut track, false, true);
        assert_eq!(track.is_shown, Some(true));
        hear(&mut track, false, false);
        assert_eq!(track, TrackView::default());
    }

    #[test]
    fn volumes_are_written_short() {
        assert_eq!(decibels(0.0), "0 dB");
        assert_eq!(decibels(3.0), "+3 dB");
        assert_eq!(decibels(SILENT_DB), "Off");
    }
}
