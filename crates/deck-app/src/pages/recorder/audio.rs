//! The sound of the recording: what is in the mix, what has a track of its own, and how loud.

use super::meters::Meter;
use super::sources::{is_voice, person_picture};
use super::text::{MAX_DB, MIN_DB, decibels, from_db, kind_icon, to_db};
use super::widgets::{Titled as _, hint, icon_button, line, meter};
use super::{RecorderPage, Tab, View};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{ListRow, ROW_INSET, SectionHeader, icon};
use deck_core::media::SourceId;
use deck_recorder::AudioTrackSpec;
use deck_sunbird::protocol::{SourceType, parse_source_id};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::*;
use std::collections::HashMap;
use std::time::Duration;

/// How often the meters move.
const PACE: Duration = Duration::from_millis(60);

/// The widgets of the panel that keep a state of their own.
#[derive(Default)]
pub struct AudioPanel {
    /// The list of things to add is open in place of the tracks.
    pub adding: bool,
    volumes: HashMap<SourceId, Entity<SliderState>>,
    meters: HashMap<SourceId, Meter>,
    _ticks: Option<Task<()>>,
}

impl RecorderPage {
    /// Listens to the tracks while they are on the screen.
    pub(super) fn follow_meters(&mut self, cx: &mut Context<Self>) {
        let is_seen = self.is_shown && self.view == View::Studio && self.tab == Tab::Audio;
        if !is_seen || self.recorder.is_err() {
            self.audio.meters.clear();
            self.audio._ticks = None;
            return;
        }
        let tracks: Vec<SourceId> = (self.setup.audio.iter())
            .map(|track| track.source_id.clone())
            .collect();
        self.audio.meters.retain(|id, _| tracks.contains(id));
        self.audio.volumes.retain(|id, _| tracks.contains(id));
        for id in tracks {
            if !self.audio.meters.contains_key(&id) {
                let meter = Meter::new(self.media(), &id);
                self.audio.meters.insert(id, meter);
            }
        }
        if self.audio._ticks.is_none() {
            self.audio._ticks = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(PACE).await;
                    let ticked = this.update(cx, |this, cx| {
                        let mut has_moved = false;
                        for meter in this.audio.meters.values_mut() {
                            has_moved |= meter.update();
                        }
                        if has_moved {
                            cx.notify();
                        }
                    });
                    if ticked.is_err() {
                        break;
                    }
                }
            }));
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

    pub(super) fn render_audio(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.audio.adding {
            return self.render_add_audio(cx);
        }
        let tracks = self.setup.audio.clone();
        let rows: Vec<AnyElement> = tracks
            .iter()
            .enumerate()
            .flat_map(|(index, track)| {
                let separator =
                    (index > 0).then(|| div().px(u(ROW_INSET)).child(line(cx)).into_any_element());
                separator
                    .into_iter()
                    .chain([self.render_track(track, window, cx)])
                    .collect::<Vec<_>>()
            })
            .collect();
        let is_empty = rows.is_empty();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(40.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl(u(ROW_INSET))
                    .pr(u(8.0))
                    .child(
                        div()
                            .text_color(cx.tokens().text_secondary)
                            .child("In the recording"),
                    )
                    .child(
                        Button::new("add-audio")
                            .outline()
                            .small()
                            .icon(icon("plus", 14.0, cx.tokens().text_secondary))
                            .title("Add audio")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.audio.adding = true;
                                this.list_sources(cx);
                            })),
                    ),
            )
            .children(rows)
            .children(is_empty.then(|| {
                hint(
                    "The recording has no sound. Add a mix, a channel of the mixer, or a voice \
                     of a call.",
                    cx,
                )
            }))
            .into_any_element()
    }

    fn render_track(
        &mut self,
        track: &AudioTrackSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slider = self.volume(track, window, cx);
        let tokens = cx.tokens();
        let source = self.audio.meters.get(&track.source_id);
        let level = source.map_or(0.0, |meter| meter.level(track.gain));
        let error = source.and_then(Meter::error);
        let (in_program, separate, remove) = (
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .pl(u(ROW_INSET))
                    .pr(u(8.0))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(
                        div()
                            .text_size(u(text::SMALL))
                            .text_color(tokens.text_secondary)
                            .child(decibels(track.gain)),
                    )
                    .child(
                        icon_button("remove-track", "x", format!("Remove {name}"), cx).on_click(
                            cx.listener(move |this, _, _, cx| {
                                let id = remove.clone();
                                this.edit_setup(
                                    |setup| setup.audio.retain(|track| track.source_id != id),
                                    cx,
                                );
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .px(u(ROW_INSET))
                    .child(Slider::new(&slider).accessibility_label(format!("Volume of {name}"))),
            )
            .child(div().px(u(ROW_INSET)).child(meter(level, cx)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(u(16.0))
                    .gap_y(u(4.0))
                    .px(u(ROW_INSET))
                    .pt(u(4.0))
                    .child(
                        Checkbox::new("in-program")
                            .text_size(u(text::BODY))
                            .label("In the mix")
                            .checked(track.in_program)
                            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                                this.edit_track(&in_program, |track| track.in_program = *on, cx);
                            })),
                    )
                    .child(
                        Checkbox::new("separate")
                            .text_size(u(text::BODY))
                            .label("Own track")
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
            .children(error.map(|error| {
                div()
                    .px(u(ROW_INSET))
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.danger)
                    .child(error)
            }))
            .into_any_element()
    }

    fn add_track(&mut self, id: SourceId, name: String, cx: &mut Context<Self>) {
        self.audio.adding = false;
        self.edit_setup(
            |setup| {
                if !setup.audio.iter().any(|track| track.source_id == id) {
                    setup.audio.push(AudioTrackSpec::new(id, name));
                }
            },
            cx,
        );
    }

    /// The mixes, channels and voices that are not in the recording yet.
    fn render_add_audio(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let has = |id: &SourceId| self.setup.audio.iter().any(|track| track.source_id == *id);
        let free: Vec<_> = (self.listed.iter())
            .filter(|source| source.audio && !has(&source.info.id))
            .cloned()
            .collect();
        let mut rows: Vec<AnyElement> = vec![SectionHeader::new("Mixer").into_any_element()];
        let mixer = rows.len();
        for source in &free {
            if parse_source_id(source.info.id.as_str()).is_some() {
                continue;
            }
            let info = source.info.clone();
            rows.push(
                ListRow::new(
                    SharedString::from(format!("add-{}", info.id)),
                    info.name.clone(),
                )
                .icon(kind_icon(info.kind))
                .subtitle(info.detail.clone())
                .height(32.0)
                .tab_stop()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.add_track(info.id.clone(), info.name.clone(), cx);
                }))
                .into_any_element(),
            );
        }
        if rows.len() == mixer {
            let text = "Every mix and channel of the mixer is in the recording.";
            rows.push(hint(text, cx).into_any_element());
        }
        rows.push(SectionHeader::new("Discord").into_any_element());
        if let Some(explanation) = self.render_discord_problem(cx) {
            rows.push(explanation);
        } else if self.call.is_none() {
            let text = "Join a voice call in Discord. Everybody\u{2019}s voice is listed here.";
            rows.push(hint(text, cx).into_any_element());
        } else {
            let mut any = false;
            for source in &free {
                let Some((user, kind)) = parse_source_id(source.info.id.as_str()) else {
                    continue;
                };
                let mut people = self.people.iter();
                let Some(person) = people.find(|person| person.user_id == user).cloned() else {
                    continue;
                };
                if kind == SourceType::Stream && !person.streaming {
                    continue;
                }
                any = true;
                let id = source.info.id.clone();
                let name = if is_voice(id.as_str()) {
                    person.name.clone()
                } else {
                    format!("{}\u{2019}s stream", person.name)
                };
                let title = name.clone();
                let picture = self.avatars.get(&person.avatar_url);
                rows.push(
                    div()
                        .id(SharedString::from(format!("add-{id}")))
                        .role(Role::Button)
                        .aria_label(name.clone())
                        .test_support()
                        .tab_index(0)
                        .h(u(32.0))
                        .flex()
                        .items_center()
                        .gap(u(8.0))
                        .px(u(ROW_INSET))
                        .rounded(px(crate::theme::radius::CONTROL))
                        .hover(|style| style.bg(cx.tokens().hovered))
                        .active(|style| style.bg(cx.tokens().pressed))
                        .focus_visible(|style| style.bg(cx.tokens().selected))
                        .child(person_picture(&person.name, picture))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .child(icon(
                            kind_icon(source.info.kind),
                            14.0,
                            cx.tokens().text_tertiary,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.add_track(id.clone(), title.clone(), cx);
                        }))
                        .into_any_element(),
                );
            }
            if !any {
                let text = "Every voice of the call is in the recording.";
                rows.push(hint(text, cx).into_any_element());
            }
        }
        div()
            .id("add-audio-list")
            .role(Role::Group)
            .aria_label("Add audio")
            .test_support()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.audio.adding = false;
                    this.focus.focus(window, cx);
                    cx.notify();
                }
            }))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(40.0))
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .px(u(8.0))
                    .child(
                        icon_button("audio-back", "arrow-left", "Back to the tracks", cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.audio.adding = false;
                                cx.notify();
                            }),
                        ),
                    )
                    .child("Add audio"),
            )
            .child(line(cx))
            .child(div().flex().flex_col().px(u(4.0)).pb(u(8.0)).children(rows))
            .into_any_element()
    }
}
