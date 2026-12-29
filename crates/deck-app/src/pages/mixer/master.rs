//! The strip of a mix: how loud it is, and where it goes.

use super::device_status::DeviceStatus;
use super::level::{Fader, Scale, decibels, marks, parse_level};
use super::meter::MeterView;
use super::strip::{mix_icon, mix_name, mute_icon};
use super::widgets::{IconToggle, Typing, picker, report, value_button};
use crate::services::{ServiceError, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::{EntryMenu as _, FieldMenu as _, does, icon};
use deck_audio::{
    AudioError, DeviceSelection, Direction, Endpoint, MixConfig, MixId, MixerHandle, SoloScope,
    StreamState,
};
use deck_routing::{DEFAULT_NAMESPACE, DeckDevice, RoutingConfig};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The width of a master strip, in design pixels.
pub const WIDTH: f32 = 112.0;
/// The width of a level with its unit, in design pixels.
const LEVEL: f32 = 56.0;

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
    status: Entity<DeviceStatus>,
    narrow: bool,
    /// The level that is being typed.
    typing: Option<Typing>,
    /// Everything in the strip. It is not a stop itself.
    focus: FocusHandle,
    /// The button that opens the effects.
    effects_focus: FocusHandle,
}

impl EventEmitter<OpenEffects> for Master {}

impl Focusable for Master {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Master {
    /// The strip of a mix.
    pub fn new(mix: MixId, state: MasterState, narrow: bool, cx: &mut Context<Self>) -> Self {
        Self {
            services: Services::global(cx).clone(),
            mix,
            state,
            meter: cx.new(|_| MeterView::new(axis_of(narrow))),
            status: cx.new(|_| DeviceStatus::new(Endpoint::Mix(mix), true)),
            narrow,
            typing: None,
            focus: cx.focus_handle(),
            effects_focus: cx.focus_handle().tab_stop(true),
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

    /// How its device is doing, to be asked for.
    pub fn status(&self) -> &Entity<DeviceStatus> {
        &self.status
    }

    /// Shows another state.
    pub fn set_state(&mut self, state: MasterState, cx: &mut Context<Self>) {
        if self.state != state {
            self.state = state;
            self.dim_meter(cx);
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
            self.dim_meter(cx);
        }
        cx.notify();
    }

    fn dim_meter(&self, cx: &mut Context<Self>) {
        let muted = self.state.config.muted;
        (self.meter).update(cx, |meter, cx| meter.set_dimmed(muted, cx));
    }

    /// Lets the user type the level in place of its number.
    fn type_level(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typing = Some(Typing::open(
            decibels(self.state.config.gain_db),
            window,
            cx,
            |this: &Self| this.typing.as_ref(),
            |this, typed, enter, window, cx| {
                this.typing = None;
                if let Some(db) = typed.and_then(|typed| parse_level(&typed)) {
                    this.act(cx, |mixer, mix| mixer.set_mix_fader(mix, db));
                }
                if enter {
                    this.effects_focus.focus(window, cx);
                }
            },
        ));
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
            (MixId::Microphone, false) => "Mute the virtual microphone",
            (MixId::Microphone, true) => "Let others hear the virtual microphone again",
        };
        IconToggle::new("mute", mute_icon(muted), label)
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

    /// The level as a number, which opens a field.
    fn readout(&self, cx: &Context<Self>) -> Div {
        let tokens = cx.tokens();
        let label = format!("{} mix level", mix_name(self.mix));
        let content = match &self.typing {
            Some(typing) => div()
                .keeps_field_menu()
                .child(typing.field("level-input", label).text_size(u(text::SMALL)))
                .into_any_element(),
            None => value_button(
                "level",
                label,
                format!("{} dB", decibels(self.state.config.gain_db)),
                match self.state.config.muted {
                    true => tokens.text_tertiary,
                    false => tokens.text_secondary,
                },
                0,
                cx,
            )
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_center()
            .on_click(cx.listener(|this, _, window, cx| this.type_level(window, cx)))
            .test_support()
            .into_any_element(),
        };
        div().w(u(LEVEL)).flex_none().child(content)
    }

    /// What can be done with the mix, as with its buttons. For the monitor mix also whom a solo is for.
    fn menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let master = this.read(cx);
        let mute = PopupMenuItem::new("Mute").checked(master.state.config.muted);
        let menu = menu
            .item(does(this, PopupMenuItem::new("Effects"), |_, _, cx| {
                cx.emit(OpenEffects);
            }))
            .item(does(this, mute, |this, _, cx| this.toggle_mute(cx)))
            .item(DeviceStatus::menu_item(&master.status, cx));
        if master.mix != MixId::Monitor {
            return menu;
        }
        let both = master.state.solo_scope == SoloScope::Both;
        let item = PopupMenuItem::new("Solo silences the stream, too").checked(both);
        menu.separator().item(does(this, item, move |this, _, cx| {
            let scope = match both {
                true => SoloScope::Monitor,
                false => SoloScope::Both,
            };
            this.act(cx, |mixer, _| mixer.set_solo_scope(scope));
        }))
    }

    /// Only the monitor mix has something that is not a button already.
    fn menu_button(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.mix != MixId::Monitor {
            return None;
        }
        let this = cx.weak_entity();
        let button = Button::new("mix-menu")
            .ghost()
            .xsmall()
            .icon(icon("ellipsis", 14.0, cx.tokens().text_secondary))
            .tooltip("More")
            .accessibility_label("More for the Monitor mix");
        Some(
            button.dropdown_menu(move |menu, _, cx| match this.upgrade() {
                Some(this) => Self::menu(&this, menu, cx),
                None => menu,
            }),
        )
    }

    /// The device the mix is played to, as a button that changes it.
    fn output(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let (name, detail, color): (SharedString, SharedString, Hsla) =
            match (&self.state.stream, &self.state.config.device) {
                (StreamState::Running { name, .. }, _) => {
                    let prefix = self.services.settings.get::<RoutingConfig>().device_prefix;
                    let short = short_name(name, &prefix).to_owned();
                    (short.into(), name.clone().into(), tokens.text)
                }
                (StreamState::Waiting(reason), _) => {
                    ("Not connected".into(), reason.clone().into(), tokens.danger)
                }
                (StreamState::Idle, DeviceSelection::None) => {
                    let detail = match self.mix {
                        MixId::Monitor => "You hear nothing. Choose where the mix is played.",
                        MixId::Stream => "The mix goes nowhere. Choose where it is played.",
                        MixId::Microphone => {
                            "The virtual microphone is silent. Choose the output that feeds it."
                        }
                    };
                    ("No output".into(), detail.into(), tokens.text_tertiary)
                }
                (StreamState::Idle, _) => {
                    ("Opening\u{2026}".into(), "".into(), tokens.text_tertiary)
                }
            };
        let this = cx.weak_entity();
        let label = SharedString::from(format!("Output of the {} mix", mix_name(self.mix)));
        let tooltip: SharedString = match detail.is_empty() {
            true => label.clone(),
            false => detail,
        };
        let lines = match self.narrow {
            true => 1,
            false => 2,
        };
        picker("output", label, name, None, color, lines, cx)
            .tooltip(tooltip)
            .dropdown_menu(move |menu, _, cx| match this.upgrade() {
                Some(this) => Self::output_menu(&this, menu, cx),
                None => menu,
            })
    }

    fn output_menu(this: &Entity<Self>, menu: PopupMenu, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let (services, current) = {
            let this = this.read(cx);
            (this.services.clone(), this.state.config.device.clone())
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
        menu
    }

    fn title(&self, cx: &App) -> Stateful<Div> {
        let what = match self.mix {
            MixId::Monitor => "What you hear",
            MixId::Stream => "What your stream and recordings get",
            MixId::Microphone => {
                "What others hear through the virtual microphone, in a call or a game"
            }
        };
        div()
            .id("title")
            .text_size(u(text::BODY))
            .line_height(u(18.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.tokens().text)
            .steady_tooltip(move |window, cx| Tooltip::new(what).build(window, cx))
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
                    .child(
                        div()
                            .h(u(24.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(icon(mix_icon(self.mix), 16.0, tokens.text_secondary))
                            .child(self.status.clone()),
                    )
                    .child(self.title(cx)),
            )
            // As high as the head of a strip, so that all faders stand on one line.
            .child(div().h(u(50.0)).pt(u(4.0)).child(self.output(cx)))
            .child(
                div()
                    .flex_1()
                    .min_h(u(96.0))
                    .pt(u(4.0))
                    .pb(u(8.0))
                    .flex()
                    .justify_center()
                    .gap(u(6.0))
                    // Once is enough, as every fader has the same scale.
                    .children((self.mix == MixId::Monitor).then(|| marks(cx)))
                    .child(self.fader(Axis::Vertical, cx))
                    .child(div().h_full().py(u(6.0)).child(self.meter.clone()))
                    // Keeps the fader in the middle.
                    .children((self.mix == MixId::Monitor).then(|| div().w(u(10.0)))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(self.readout(cx).h(u(18.0)))
                    .child(div().mt(u(2.0)).child(self.mute_button(cx)))
                    .child(
                        div()
                            .mt(u(8.0))
                            .flex()
                            .child(self.effects_button(cx))
                            .children(self.menu_button(cx)),
                    ),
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
                    .child(self.title(cx).w(u(80.0)).flex_none())
                    .child(div().flex_1().min_w_0().child(self.output(cx)))
                    .child(self.status.clone())
                    .child(self.effects_button(cx))
                    .children(self.menu_button(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.fader(Axis::Horizontal, cx))
                            .child(div().px(u(6.0)).child(self.meter.clone())),
                    )
                    .child(self.readout(cx))
                    .child(self.mute_button(cx)),
            )
    }
}

const fn axis_of(narrow: bool) -> Axis {
    match narrow {
        true => Axis::Horizontal,
        false => Axis::Vertical,
    }
}

/// The name of an output without what all outputs of the deck start with: "Microphone Feed".
fn short_name<'a>(name: &'a str, prefix: &str) -> &'a str {
    let rest = name.strip_prefix(prefix.trim());
    let rest = rest.map(|rest| rest.trim_start_matches([':', ' ']));
    rest.filter(|rest| !rest.is_empty()).unwrap_or(name)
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
                MixId::Microphone => "master-microphone",
            })
            .role(Role::Group)
            .aria_label(format!("{} mix", mix_name(self.mix)))
            .test_support()
            .track_focus(&self.focus)
            // Before all channels, as it stands before them.
            .tab_group()
            .tab_index(self.mix as isize)
            // The group is not a stop itself.
            .tab_stop(false)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.typing.take().is_some() {
                    cx.stop_propagation();
                    this.effects_focus.focus(window, cx);
                    cx.notify();
                }
            }))
            .rounded(px(radius::CONTROL))
            .map(|this| match narrow {
                true => this.w_full().px(u(12.0)).py(u(8.0)),
                false => this.size_full().px(u(6.0)).py(u(14.0)),
            })
            .child(match narrow {
                true => self.render_flat(cx),
                false => self.render_tall(cx),
            })
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                |this, menu, _, cx| Self::menu(this, menu, cx),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_decks_own_outputs_have_short_names() {
        let short = |name| short_name(name, "Rizzy Deck");
        assert_eq!(short("Rizzy Deck Microphone Feed"), "Microphone Feed");
        assert_eq!(short("Rizzy Deck: Game"), "Game");
        assert_eq!(short("Headphones"), "Headphones");
        assert_eq!(short("Rizzy Deck"), "Rizzy Deck");
    }
}
