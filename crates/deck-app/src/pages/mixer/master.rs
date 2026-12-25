//! The strip of a mix: how loud it is, and where it goes.

use super::level::{Fader, Scale, decibels};
use super::meter::MeterView;
use super::strip::{mix_icon, mix_name};
use super::widgets::{IconToggle, picker, report};
use crate::services::{ServiceError, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::icon;
use deck_audio::{
    AudioError, DeviceSelection, Direction, Endpoint, MixConfig, MixId, MixerHandle, SoloScope,
    StreamState,
};
use deck_routing::{DEFAULT_NAMESPACE, DeckDevice, RoutingConfig};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The width of a master strip, in design pixels.
pub const WIDTH: f32 = 92.0;

/// The user wants to see the effects of the mix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenEffects;

/// What the strip of a mix shows, apart from the level.
#[derive(Debug, Clone, PartialEq)]
pub struct MasterState {
    /// The mix.
    pub config: MixConfig,
    /// How many effects are active.
    pub effects: usize,
    /// What its device does.
    pub stream: StreamState,
    /// What solo does, for the menu.
    pub solo_scope: SoloScope,
}

/// A mix.
pub struct Master {
    services: Services,
    mix: MixId,
    state: MasterState,
    meter: Entity<MeterView>,
    narrow: bool,
    /// The button that opens the effects.
    effects_focus: FocusHandle,
}

impl EventEmitter<OpenEffects> for Master {}

impl Master {
    /// The strip of a mix.
    pub fn new(mix: MixId, state: MasterState, narrow: bool, cx: &mut Context<Self>) -> Self {
        Self {
            services: Services::global(cx).clone(),
            mix,
            state,
            meter: cx.new(|_| MeterView::new(axis_of(narrow))),
            narrow,
            effects_focus: cx.focus_handle(),
        }
    }

    /// The button that opens the effects, to come back to.
    pub fn effects_focus(&self) -> &FocusHandle {
        &self.effects_focus
    }

    /// The meter, to be fed.
    pub fn meter(&self) -> &Entity<MeterView> {
        &self.meter
    }

    /// Shows another state.
    pub fn set_state(&mut self, state: MasterState, cx: &mut Context<Self>) {
        if self.state != state {
            self.state = state;
            cx.notify();
        }
    }

    /// Lies down for a narrow page, or stands up.
    pub fn set_narrow(&mut self, narrow: bool, cx: &mut Context<Self>) {
        if self.narrow != narrow {
            self.narrow = narrow;
            let axis = axis_of(narrow);
            self.meter.update(cx, |meter, cx| meter.set_axis(axis, cx));
            cx.notify();
        }
    }

    fn act(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&MixerHandle, MixId) -> Result<(), AudioError>,
    ) {
        let mix = self.mix;
        let result = self
            .services
            .audio
            .mixer()
            .map_err(|error: ServiceError| error.to_string())
            .and_then(|mixer| {
                change(&mixer, mix).map_err(|error| error.to_string())?;
                Ok(mixer.config())
            });
        let what = format!("The {} mix was not changed", mix_name(mix).to_lowercase());
        if let Some(config) = report(&what, result, &self.services) {
            self.state.solo_scope = config.solo_scope;
            self.state.config = config.mix(mix).clone();
        }
        cx.notify();
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let muted = !self.state.config.muted;
        self.act(cx, |mixer, mix| mixer.set_mix_muted(mix, muted));
    }

    fn fader(&self, axis: Axis, cx: &Context<Self>) -> Fader {
        let this = cx.weak_entity();
        let db = self.state.config.gain_db;
        Fader::new(
            "fader",
            format!("{} mix level", mix_name(self.mix)),
            db,
            format!("{} dB", decibels(db)),
            Scale::LEVEL,
            axis,
        )
        .dimmed(self.state.config.muted)
        .on_change(move |db, _, cx| {
            // Fails only while the window is being closed.
            let _ = this.update(cx, |this, cx| {
                this.act(cx, |mixer, mix| mixer.set_mix_fader(mix, db));
            });
        })
    }

    fn mute_button(&self, cx: &Context<Self>) -> IconToggle {
        let muted = self.state.config.muted;
        let label = match (self.mix, muted) {
            (MixId::Monitor, false) => "Mute everything you hear",
            (MixId::Monitor, true) => "Hear the mix again",
            (MixId::Stream, false) => "Mute the whole stream mix",
            (MixId::Stream, true) => "Send the stream mix again",
        };
        IconToggle::new("mute", mix_icon(self.mix, muted), label)
            .on(muted)
            .on_color(cx.tokens().danger)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx)))
    }

    fn effects_button(&self, cx: &Context<Self>) -> IconToggle {
        IconToggle::new("effects", "audio-waveform", "Effects on the whole mix")
            .count(self.state.effects)
            .track_focus(&self.effects_focus)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenEffects)))
    }

    fn readout(&self, cx: &App) -> Div {
        let tokens = cx.tokens();
        div()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(match self.state.config.muted {
                true => tokens.text_tertiary,
                false => tokens.text_secondary,
            })
            .child(decibels(self.state.config.gain_db))
    }

    /// The device the mix is played to, as a button that changes it.
    fn output(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let (name, detail, color) = match (&self.state.stream, &self.state.config.device) {
            (StreamState::Running { name, .. }, _) => {
                let name = SharedString::from(name.clone());
                (name.clone(), name, tokens.text)
            }
            (StreamState::Waiting(reason), _) => {
                ("Not connected".into(), reason.clone().into(), tokens.danger)
            }
            (StreamState::Idle, DeviceSelection::None) => {
                let detail = match self.mix {
                    MixId::Monitor => "You hear nothing. Choose where the mix is played.",
                    MixId::Stream => "The mix goes nowhere. Choose where it is played.",
                };
                ("No output".into(), detail.into(), tokens.text_tertiary)
            }
            (StreamState::Idle, _) => ("Opening\u{2026}".into(), "".into(), tokens.text_tertiary),
        };
        let this = cx.weak_entity();
        let label = SharedString::from(format!("Output of the {} mix", mix_name(self.mix)));
        let tooltip: SharedString = match detail.is_empty() {
            true => label.clone(),
            false => detail,
        };
        picker("output", label, name, None, color, cx)
            .tooltip(tooltip)
            .dropdown_menu(move |menu, _, cx| match this.upgrade() {
                Some(this) => Self::output_menu(&this, menu, cx),
                None => menu,
            })
    }

    fn output_menu(this: &Entity<Self>, menu: PopupMenu, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let (services, mix, current, scope) = {
            let this = this.read(cx);
            (
                this.services.clone(),
                this.mix,
                this.state.config.device.clone(),
                this.state.solo_scope,
            )
        };
        let mut menu = menu.max_h(px(400.0)).scrollable(true);
        for (name, choice) in outputs(&services, &current) {
            let this = this.downgrade();
            let checked = choice == current;
            menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(
                move |_, _, cx| {
                    let choice = choice.clone();
                    // Fails only while the window is being closed.
                    let _ = this.update(cx, |this, cx| {
                        this.act(cx, |mixer, mix| mixer.select_output(mix, choice));
                    });
                },
            ));
        }
        if mix == MixId::Monitor {
            let this = this.downgrade();
            let both = scope == SoloScope::Both;
            menu = menu.separator().item(
                PopupMenuItem::new("Solo silences the stream, too")
                    .checked(both)
                    .on_click(move |_, _, cx| {
                        let scope = match both {
                            true => SoloScope::Monitor,
                            false => SoloScope::Both,
                        };
                        // Fails only while the window is being closed.
                        let _ = this.update(cx, |this, cx| {
                            this.act(cx, |mixer, _| mixer.set_solo_scope(scope));
                        });
                    }),
            );
        }
        menu
    }

    fn title(&self, cx: &App) -> Stateful<Div> {
        let what = match self.mix {
            MixId::Monitor => "What you hear",
            MixId::Stream => "What your stream, calls and recordings get",
        };
        div()
            .id("title")
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.tokens().text)
            .tooltip(move |window, cx| Tooltip::new(what).build(window, cx))
            .child(mix_name(self.mix))
    }

    fn render_tall(&self, cx: &Context<Self>) -> Div {
        let tokens = cx.tokens();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(u(4.0))
                    .child(div().h(u(24.0)).flex().items_center().child(icon(
                        mix_icon(self.mix, false),
                        16.0,
                        tokens.text_secondary,
                    )))
                    .child(self.title(cx)),
            )
            .child(div().h(u(32.0)).pt(u(6.0)).child(self.output(cx)))
            .child(
                div()
                    .flex_1()
                    .min_h(u(96.0))
                    .pt(u(4.0))
                    .pb(u(8.0))
                    .flex()
                    .justify_center()
                    .gap(u(6.0))
                    .child(self.fader(Axis::Vertical, cx))
                    .child(div().h_full().py(u(6.0)).child(self.meter.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(u(4.0))
                    .child(self.readout(cx))
                    .child(self.mute_button(cx))
                    .child(div().mt(u(4.0)).child(self.effects_button(cx))),
            )
    }

    fn render_flat(&self, cx: &Context<Self>) -> Div {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(2.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(self.title(cx).w(u(56.0)).flex_none())
                    .child(div().flex_1().min_w_0().child(self.output(cx)))
                    .child(self.effects_button(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(self.mute_button(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.fader(Axis::Horizontal, cx))
                            .child(div().px(u(6.0)).child(self.meter.clone())),
                    )
                    .child(self.readout(cx).w(u(36.0)).text_right()),
            )
    }
}

const fn axis_of(narrow: bool) -> Axis {
    match narrow {
        true => Axis::Horizontal,
        false => Axis::Vertical,
    }
}

/// Where a mix can go. The outputs that applications play into are not offered, because the mix
/// would hear itself.
fn outputs(services: &Services, current: &DeviceSelection) -> Vec<(SharedString, DeviceSelection)> {
    let devices = services
        .audio
        .mixer()
        .map(|mixer| mixer.devices())
        .unwrap_or_default();
    let specs = services
        .settings
        .get::<RoutingConfig>()
        .device_specs(DEFAULT_NAMESPACE);
    let feeds_back = |name: &str| {
        specs.iter().any(|(device, spec)| {
            matches!(device, DeckDevice::Channel(_)) && spec.name.eq_ignore_ascii_case(name)
        })
    };
    let default = match devices.default_device(Direction::Output) {
        Some(device) => format!("System default ({})", device.name),
        None => "System default".into(),
    };
    let mut list: Vec<(SharedString, DeviceSelection)> = vec![
        ("No output".into(), DeviceSelection::None),
        (default.into(), DeviceSelection::Default),
    ];
    list.extend(
        devices
            .of(Direction::Output)
            .filter(|device| !feeds_back(device.id.name()))
            .map(|device| {
                let choice = DeviceSelection::Id(device.id.clone());
                (device.name.clone().into(), choice)
            }),
    );
    if let DeviceSelection::Id(id) = current
        && !list.iter().any(|(_, choice)| choice == current)
    {
        let name = format!("{} (not connected)", id.name());
        list.push((name.into(), current.clone()));
    }
    list
}

/// What a mix's device does.
pub fn stream_of(mixer: Option<&MixerHandle>, mix: MixId) -> StreamState {
    mixer
        .map(|mixer| mixer.stream_status(Endpoint::Mix(mix)).state)
        .unwrap_or_default()
}

impl Render for Master {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = self.narrow;
        div()
            .id(match self.mix {
                MixId::Monitor => "master-monitor",
                MixId::Stream => "master-stream",
            })
            .role(Role::Group)
            .aria_label(format!("{} mix", mix_name(self.mix)))
            .test_support()
            .rounded(px(radius::CONTROL))
            .map(|this| match narrow {
                true => this.w_full().px(u(12.0)).py(u(8.0)),
                false => this.size_full().px(u(6.0)).py(u(14.0)),
            })
            .child(match narrow {
                true => self.render_flat(cx),
                false => self.render_tall(cx),
            })
    }
}
