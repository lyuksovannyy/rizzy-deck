//! The sound of the recording: what is in the mix, what has a track of its own, and how loud.

use super::heard_twice::Program;
use super::meters::{MeterView, VALUE};
use super::text::{MAX_DB, MIN_DB, decibels, from_db, to_db};
use super::widgets::{Titled as _, hint, icon_button, line, reveal};
use super::{RecorderPage, Tab, View};
use crate::services::DiscordChannels;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EntryMenu as _, ROW_INSET, does, icon};
use deck_core::media::SourceId;
use deck_recorder::AudioTrackSpec;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;

const IN_PROGRAM: &str = "Include in the video";
const SEPARATE: &str = "Also as a separate audio track";

/// What can be done with a sound of the recording, as in its row.
fn track_menu(menu: PopupMenu, page: &Entity<RecorderPage>, id: &SourceId, cx: &App) -> PopupMenu {
    let mut tracks = page.read(cx).setup.audio.iter();
    let Some(track) = tracks.find(|track| track.source_id == *id) else {
        return menu;
    };
    let toggle = |label: &'static str, is_on: bool, set: fn(&mut AudioTrackSpec, bool)| {
        let id = id.clone();
        let item = PopupMenuItem::new(label).checked(is_on);
        does(page, item, move |page, _, cx| {
            page.edit_track(&id, |track| set(track, !is_on), cx);
        })
    };
    let removed = id.clone();
    menu.item(toggle(IN_PROGRAM, track.in_program, |track, on| {
        track.in_program = on;
    }))
    .item(toggle(SEPARATE, track.record_separately, |track, on| {
        track.record_separately = on;
    }))
    .separator()
    .item(does(
        page,
        PopupMenuItem::new("Remove").danger(),
        move |page, _, cx| page.remove_track(&removed, cx),
    ))
}

/// The widgets of the panel that keep a state of their own.
#[derive(Default)]
pub struct AudioPanel {
    /// The list of things to add is open in place of the tracks.
    pub adding: bool,
    volumes: HashMap<SourceId, Entity<SliderState>>,
    meters: HashMap<SourceId, Entity<MeterView>>,
    /// The track that was added last has to come into view.
    must_show: bool,
    /// The track that was added last, which has the keyboard until it moves on.
    added: Option<(SourceId, FocusHandle)>,
}

impl RecorderPage {
    /// The sound of the recording that can be there: that of a call only while there can be calls.
    fn tracks(&self) -> Vec<AudioTrackSpec> {
        let is_offered = self.media().discord().is_offered();
        let mut tracks = self.setup.audio.clone();
        tracks.retain(|track| is_offered || !track.is_of_call());
        tracks
    }

    /// Listens to the tracks while they are on the screen.
    pub(super) fn follow_meters(&mut self, cx: &mut Context<Self>) {
        let is_seen = self.is_shown
            && self.view == View::Studio
            && self.tab == Tab::Audio
            && !self.is_split();
        if !is_seen || self.recorder.is_err() {
            self.audio.meters.clear();
            return;
        }
        let tracks = self.tracks();
        let is_there = |id: &SourceId| tracks.iter().any(|track| track.source_id == *id);
        self.audio.meters.retain(|id, _| is_there(id));
        self.audio.volumes.retain(|id, _| is_there(id));
        for track in tracks {
            if let Some(meter) = self.audio.meters.get(&track.source_id) {
                meter.update(cx, |meter, cx| meter.set_gain(track.gain, cx));
                continue;
            }
            let media = self.media().clone();
            let id = track.source_id.clone();
            let name = track.name.clone().into();
            let meter = cx.new(|cx| MeterView::new(&media, &id, name, track.gain, cx));
            self.audio.meters.insert(id, meter);
        }
    }

    fn edit_track(
        &mut self,
        id: &SourceId,
        change: impl FnOnce(&mut AudioTrackSpec),
        cx: &mut Context<Self>,
    ) {
        self.edit_setup(
            |setup| {
                let mut tracks = setup.audio.iter_mut();
                if let Some(track) = tracks.find(|track| track.source_id == *id) {
                    change(track);
                }
            },
            cx,
        );
    }

    /// The slider of a track, made when it is first needed.
    fn volume(
        &mut self,
        track: &AudioTrackSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SliderState> {
        let wanted = to_db(track.gain);
        if let Some(slider) = self.audio.volumes.get(&track.source_id) {
            let slider = slider.clone();
            if (slider.read(cx).value().start() - wanted).abs() > 0.3 {
                slider.update(cx, |slider, cx| slider.set_value(wanted, window, cx));
            }
            return slider;
        }
        let slider = cx.new(|_| {
            SliderState::new()
                .min(MIN_DB)
                .max(MAX_DB)
                .step(0.5)
                .default_value(wanted)
        });
        let id = track.source_id.clone();
        cx.subscribe(&slider, move |this, _, event, cx| {
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            let db = value.start();
            let mut tracks = this.setup.audio.iter();
            let is_new = tracks
                .find(|track| track.source_id == id)
                .is_some_and(|track| (to_db(track.gain) - db).abs() > 0.05);
            if is_new {
                this.edit_track(&id, |track| track.gain = from_db(db), cx);
            }
        })
        .detach();
        self.audio
            .volumes
            .insert(track.source_id.clone(), slider.clone());
        slider
    }

    /// The title of the panel, and the tracks.
    pub(super) fn render_audio(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Vec<AnyElement>) {
        if self.audio.adding {
            return self.render_adder(window, cx);
        }
        let tracks = self.tracks();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, track) in tracks.iter().enumerate() {
            if index > 0 {
                let line = div().px(u(ROW_INSET)).child(line(cx));
                rows.push(line.into_any_element());
            }
            rows.push(self.render_track(track, window, cx));
        }
        if rows.is_empty() {
            rows.push(hint(
                if self.has_calls() {
                    "The recording has no sound. Add the sound of the desktop, a channel of the \
                     mixer, or a voice of a call."
                } else {
                    "The recording has no sound. Add the sound of the desktop or a channel of the \
                     mixer."
                },
                cx,
            ));
        }
        let program = Program::of(&tracks, &self.services);
        rows.extend(
            program
                .warnings()
                .into_iter()
                .enumerate()
                .map(|(index, warning)| {
                    let id = SharedString::from(format!("heard-twice-{index}"));
                    let label = SharedString::from(warning);
                    div()
                        .id(id)
                        .role(Role::Note)
                        .aria_label(label.clone())
                        .test_support()
                        .child(hint(label, cx))
                        .into_any_element()
                }),
        );
        let head = div()
            .h(u(40.0))
            .flex()
            .items_center()
            .justify_between()
            .pl(u(ROW_INSET))
            .child(
                div()
                    .text_color(cx.tokens().text_secondary)
                    .child("In the recording"),
            )
            .child(
                Button::new("add-audio")
                    .outline()
                    .small()
                    .track_focus(&self.adder.audio_button)
                    .icon(icon("plus", 14.0, cx.tokens().text_secondary))
                    .title("Add audio")
                    .on_click(cx.listener(|this, _, _, cx| this.open_add_audio(cx))),
            );
        (Some(head.into_any_element()), rows)
    }

    fn render_track(
        &mut self,
        track: &AudioTrackSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slider = self.volume(track, window, cx);
        let tokens = cx.tokens();
        let meter = self.audio.meters.get(&track.source_id).cloned();
        let added = (self.audio.added.as_ref())
            .filter(|(id, _)| *id == track.source_id)
            .map(|(_, focus)| focus.clone());
        let scroll = self.panel_scroll();
        let is_new = added.is_some() && std::mem::take(&mut self.audio.must_show);
        let (in_program, separate, remove, of) = (
            track.source_id.clone(),
            track.source_id.clone(),
            track.source_id.clone(),
            track.source_id.clone(),
        );
        let name = track.name.clone();
        div()
            .id(SharedString::from(format!("track-{}", track.source_id)))
            .role(Role::Group)
            .aria_label(name.clone())
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .py(u(8.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .when_some(added, |this, focus| this.track_focus(&focus))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .pl(u(ROW_INSET))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(
                        icon_button("remove-track", "x", format!("Remove {name}"), cx).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.remove_track(&remove, cx);
                            }),
                        ),
                    ),
            )
            .children(meter)
            .child(
                div()
                    .px(u(ROW_INSET))
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(div().flex_1().min_w_0().child(crate::ui::wheel_slider(
                        &slider,
                        1.0,
                        Slider::new(&slider).accessibility_label(format!("Volume of {name}")),
                        cx,
                    )))
                    .child(
                        div()
                            .w(u(VALUE))
                            .flex_none()
                            .text_right()
                            .text_size(u(text::SMALL))
                            .text_color(tokens.text_secondary)
                            .child(decibels(track.gain)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .flex_col()
                    .gap(u(4.0))
                    .px(u(ROW_INSET))
                    .pt(u(4.0))
                    .child(
                        Checkbox::new("in-program")
                            .text_size(u(text::BODY))
                            .label(IN_PROGRAM)
                            .checked(track.in_program)
                            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                                this.edit_track(&in_program, |track| track.in_program = *on, cx);
                            })),
                    )
                    .child(
                        Checkbox::new("separate")
                            .text_size(u(text::BODY))
                            .label(SEPARATE)
                            .checked(track.record_separately)
                            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                                this.edit_track(
                                    &separate,
                                    |track| track.record_separately = *on,
                                    cx,
                                );
                            })),
                    ),
            )
            .map(|track| {
                if is_new {
                    reveal(track, &scroll)
                } else {
                    track
                }
            })
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |page, menu, _, cx| track_menu(menu, page, &of, cx),
            )
            .into_any_element()
    }

    fn remove_track(&mut self, id: &SourceId, cx: &mut Context<Self>) {
        self.edit_setup(
            |setup| setup.audio.retain(|track| track.source_id != *id),
            cx,
        );
    }

    pub(super) fn add_track(&mut self, id: SourceId, name: String, cx: &mut Context<Self>) {
        self.audio.adding = false;
        let focus = cx.focus_handle();
        self.audio.added = Some((id.clone(), focus.clone()));
        self.audio.must_show = true;
        // Discord plays everybody, so the video would have them twice.
        let is_heard = DiscordChannels::is_played(id.as_str())
            && Program::of(&self.setup.audio, &self.services).has_call();
        self.edit_setup(
            |setup| {
                if !setup.audio.iter().any(|track| track.source_id == id) {
                    let mut track = AudioTrackSpec::new(id, name);
                    if is_heard {
                        track.in_program = false;
                        track.record_separately = true;
                    }
                    setup.audio.push(track);
                }
            },
            cx,
        );
        self.focus_on(&focus, cx);
    }
}
