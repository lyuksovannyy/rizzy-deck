//! The strip of one channel: its level, its two faders, and everything that belongs to it.

use super::level::{Fader, Scale, decibels};
use super::meter::MeterView;
use super::widgets::{IconToggle, ask_name, confirm, report};
use crate::services::{ChainTarget, ServiceError, Services};
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::icon;
use deck_audio::{
    AudioError, ChannelConfig, ChannelId, DeviceSelection, Direction, Endpoint, MixId, MixerHandle,
    SourceConfig, StreamState,
};
use deck_core::accent::Accent;
use deck_routing::RoutingConfig;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The least width of a strip, in design pixels.
pub const MIN_WIDTH: f32 = 87.0;
/// The most.
pub const MAX_WIDTH: f32 = 124.0;
/// The space between the edge of a strip and what is in it, in design pixels.
const INSET: f32 = 4.0;

/// Icons to choose from, with their names.
const ICONS: &[(&str, &str)] = &[
    ("mic", "Microphone"),
    ("headphones", "Headphones"),
    ("speaker", "Speaker"),
    ("music", "Music"),
    ("gamepad-2", "Game"),
    ("globe", "Browser"),
    ("messages-square", "Chat"),
    ("phone", "Call"),
    ("monitor", "Computer"),
    ("app-window", "Application"),
    ("guitar", "Instrument"),
    ("bot", "Assistant"),
    ("star", "Star"),
];

/// The icon of a mix.
pub const fn mix_icon(mix: MixId, muted: bool) -> &'static str {
    match (mix, muted) {
        (MixId::Monitor, false) => "headphones",
        (MixId::Monitor, true) => "headphone-off",
        (MixId::Stream, false) => "radio",
        (MixId::Stream, true) => "radio-off",
    }
}

/// What a mix is called.
pub const fn mix_name(mix: MixId) -> &'static str {
    match mix {
        MixId::Monitor => "Monitor",
        MixId::Stream => "Stream",
    }
}

/// What a strip asks of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripEvent {
    /// Show the effects of the channel.
    OpenEffects,
    /// Give the keyboard to the strip this many places further.
    FocusStep(isize),
    /// Read the mixer again: channels were moved or removed.
    Rearranged,
}

/// A strip that is dragged to another place.
#[derive(Clone)]
struct DraggedStrip {
    id: ChannelId,
    name: SharedString,
}

/// What a dragged strip looks like under the pointer.
struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .px(u(12.0))
            .py(u(6.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.separator)
            .bg(tokens.panel)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.0.clone())
    }
}

/// What a strip shows, apart from the level.
#[derive(Debug, Clone, PartialEq)]
pub struct StripState {
    /// The channel.
    pub config: ChannelConfig,
    /// Where it is among the channels.
    pub index: usize,
    /// How many channels there are.
    pub count: usize,
    /// The channel of the routing, if applications play into it.
    pub route: Option<String>,
    /// How many effects are active.
    pub effects: usize,
    /// What its device does.
    pub stream: StreamState,
    /// The name of its source.
    pub source: SharedString,
}

impl StripState {
    /// Whether the channel belongs to the soundpad, which would make it again.
    pub fn is_soundpad(&self) -> bool {
        matches!(&self.config.source, SourceConfig::Push { key } if key.starts_with("soundpad."))
    }

    /// Whether the user chooses the device.
    fn has_device(&self) -> bool {
        self.route.is_none() && !matches!(self.config.source, SourceConfig::Push { .. })
    }
}

/// One channel.
pub struct Strip {
    services: Services,
    state: StripState,
    meter: Entity<MeterView>,
    focus: FocusHandle,
    narrow: bool,
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl EventEmitter<StripEvent> for Strip {}

impl Focusable for Strip {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Strip {
    /// The strip of a channel.
    pub fn new(state: StripState, narrow: bool, cx: &mut Context<Self>) -> Self {
        Self {
            services: Services::global(cx).clone(),
            state,
            meter: cx.new(|_| MeterView::new(axis_of(narrow))),
            focus: cx.focus_handle(),
            narrow,
            renders: 0,
        }
    }

    /// The meter, to be fed.
    pub fn meter(&self) -> &Entity<MeterView> {
        &self.meter
    }

    /// The channel.
    pub fn id(&self) -> ChannelId {
        self.state.config.id
    }

    /// What it shows.
    pub fn state(&self) -> &StripState {
        &self.state
    }

    /// Shows another state of the same channel.
    pub fn set_state(&mut self, state: StripState, cx: &mut Context<Self>) {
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

    /// Changes the channel in the mixer and shows it at once.
    fn act(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&MixerHandle, ChannelId) -> Result<(), AudioError>,
    ) {
        let id = self.id();
        let result = self
            .services
            .audio
            .mixer()
            .map_err(|error: ServiceError| error.to_string())
            .and_then(|mixer| {
                change(&mixer, id).map_err(|error| error.to_string())?;
                Ok(mixer.channel(id))
            });
        let what = format!("{} was not changed", self.state.config.name);
        if let Some(Some(config)) = report(&what, result, &self.services) {
            self.state.config = config;
        }
        cx.notify();
    }

    fn set_fader(&mut self, mix: MixId, db: f32, cx: &mut Context<Self>) {
        self.act(cx, |mixer, id| mixer.set_fader(id, mix, db));
    }

    fn toggle_mute(&mut self, mix: MixId, cx: &mut Context<Self>) {
        let muted = !self.state.config.send(mix).muted;
        self.act(cx, |mixer, id| mixer.set_send_muted(id, mix, muted));
    }

    fn toggle_solo(&mut self, cx: &mut Context<Self>) {
        let solo = !self.state.config.solo;
        self.act(cx, |mixer, id| mixer.set_solo(id, solo));
    }

    fn toggle_link(&mut self, cx: &mut Context<Self>) {
        let linked = !self.state.config.linked;
        self.act(cx, |mixer, id| mixer.set_linked(id, linked));
    }

    fn move_by(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.state.count.saturating_sub(1);
        let index = self.state.index.saturating_add_signed(by).min(last);
        if index != self.state.index {
            self.act(cx, |mixer, id| mixer.move_channel(id, index));
            cx.emit(StripEvent::Rearranged);
        }
    }

    /// Asks for another name.
    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        ask_name(
            "Rename channel",
            match &self.state.route {
                Some(_) => "Other applications see the output under this name, too.",
                None => "The name is shown here and in the recorder.",
            },
            "Rename",
            self.state.config.name.clone(),
            window,
            cx,
            move |name, _, cx| {
                // Fails only when the channel is gone.
                let _ = this.update(cx, |this, cx| this.set_name(&name, cx));
            },
        );
    }

    fn set_name(&mut self, name: &str, cx: &mut Context<Self>) {
        self.act(cx, |mixer, id| mixer.set_name(id, name));
        if let Some(route) = self.state.route.clone() {
            let result = self.services.settings.update::<RoutingConfig>(|config| {
                if let Some(channel) = config.channels.iter_mut().find(|c| c.id == route) {
                    channel.name = name.to_owned();
                }
            });
            report("The output was not renamed", result, &self.services);
        }
    }

    /// Asks whether to remove the channel, and does.
    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.is_soundpad() {
            return;
        }
        let this = cx.weak_entity();
        let name = &self.state.config.name;
        let text = match &self.state.route {
            Some(_) => "Its effects are lost, and the output disappears for other applications.",
            None => "Its levels and effects are lost.",
        };
        confirm(
            format!("Remove {name}?"),
            text,
            "Remove",
            window,
            cx,
            move |_, cx| {
                // Fails only when the channel is gone.
                let _ = this.update(cx, |this, cx| {
                    let result = this.services.audio.remove_channel(this.id());
                    report("The channel was not removed", result, &this.services);
                    cx.emit(StripEvent::Rearranged);
                });
            },
        );
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.function {
            return;
        }
        match (stroke.key.as_str(), modifiers.alt, modifiers.shift) {
            ("m", false, false) => self.toggle_mute(MixId::Monitor, cx),
            ("m", false, true) => self.toggle_mute(MixId::Stream, cx),
            ("s", false, false) => self.toggle_solo(cx),
            ("l", false, false) => self.toggle_link(cx),
            ("e", false, false) => cx.emit(StripEvent::OpenEffects),
            ("f2", false, false) => self.rename(window, cx),
            ("delete", false, false) => self.remove(window, cx),
            ("left", true, false) => self.move_by(-1, cx),
            ("right", true, false) => self.move_by(1, cx),
            ("up", true, false) if self.narrow => self.move_by(-1, cx),
            ("down", true, false) if self.narrow => self.move_by(1, cx),
            ("left", false, false) if !self.narrow => cx.emit(StripEvent::FocusStep(-1)),
            ("right", false, false) if !self.narrow => cx.emit(StripEvent::FocusStep(1)),
            ("up", false, false) if self.narrow => cx.emit(StripEvent::FocusStep(-1)),
            ("down", false, false) if self.narrow => cx.emit(StripEvent::FocusStep(1)),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The color of the channel; the accent unless it has one of its own.
    fn color(&self, cx: &App) -> Hsla {
        (self.state.config.color).map_or(cx.tokens().accent_text, theme::color)
    }

    fn fader(&self, mix: MixId, axis: Axis, cx: &Context<Self>) -> Fader {
        let config = &self.state.config;
        let send = config.send(mix);
        let label = format!("{}, {} level", config.name, mix_name(mix));
        let text = format!("{} dB", decibels(send.gain_db));
        let this = cx.weak_entity();
        Fader::new(
            match mix {
                MixId::Monitor => "monitor-fader",
                MixId::Stream => "stream-fader",
            },
            label,
            send.gain_db,
            text,
            Scale::LEVEL,
            axis,
        )
        .dimmed(send.muted || config.muted)
        .on_change(move |db, _, cx| {
            // Fails only when the channel is gone.
            let _ = this.update(cx, |this, cx| this.set_fader(mix, db, cx));
        })
    }

    fn readout(&self, mix: MixId, cx: &App) -> Div {
        let config = &self.state.config;
        let send = config.send(mix);
        let tokens = cx.tokens();
        div()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(match send.muted || config.muted {
                true => tokens.text_tertiary,
                false => tokens.text_secondary,
            })
            .child(decibels(send.gain_db))
    }

    fn mute_button(&self, mix: MixId, cx: &Context<Self>) -> IconToggle {
        let muted = self.state.config.send(mix).muted;
        let (id, key) = match mix {
            MixId::Monitor => ("monitor-mute", "M"),
            MixId::Stream => ("stream-mute", "Shift M"),
        };
        let label = match (mix, muted) {
            (MixId::Monitor, false) => "Mute for you",
            (MixId::Monitor, true) => "Let yourself hear it",
            (MixId::Stream, false) => "Mute for the stream",
            (MixId::Stream, true) => "Let the stream hear it",
        };
        IconToggle::new(id, mix_icon(mix, muted), label)
            .key(key)
            .on(muted)
            .on_color(cx.tokens().danger)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_mute(mix, cx)))
    }

    fn link_button(&self, cx: &Context<Self>) -> IconToggle {
        let linked = self.state.config.linked;
        let (icon, label) = match linked {
            true => ("link", "Move the faders separately"),
            false => ("unlink", "Move both faders together"),
        };
        IconToggle::new("link", icon, label)
            .key("L")
            .on(linked)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_link(cx)))
    }

    fn solo_button(&self, cx: &Context<Self>) -> IconToggle {
        let solo = self.state.config.solo;
        let label = match solo {
            true => "Hear the other channels again",
            false => "Solo: hear only this",
        };
        IconToggle::new("solo", "ear", label)
            .key("S")
            .on(solo)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_solo(cx)))
    }

    fn effects_button(&self, cx: &Context<Self>) -> IconToggle {
        IconToggle::new("effects", "audio-waveform", "Effects")
            .key("E")
            .count(self.state.effects)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(StripEvent::OpenEffects)))
    }

    fn menu_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        Button::new("channel-menu")
            .ghost()
            .xsmall()
            .icon(icon("ellipsis", 14.0, cx.tokens().text_secondary))
            .tooltip("More")
            .accessibility_label(format!("More for {}", self.state.config.name))
            .dropdown_menu(move |menu, window, cx| match this.upgrade() {
                Some(this) => Self::menu(&this, menu, window, cx),
                None => menu,
            })
    }

    fn menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        // An entry that does something to the strip.
        fn does(
            this: &Entity<Strip>,
            item: PopupMenuItem,
            action: impl Fn(&mut Strip, &mut Window, &mut Context<Strip>) + 'static,
        ) -> PopupMenuItem {
            let this = this.downgrade();
            item.on_click(move |_, window, cx| {
                // Fails only when the channel is gone.
                let _ = this.update(cx, |this, cx| action(this, window, cx));
            })
        }
        let state = this.read(cx).state.clone();
        let narrow = this.read(cx).narrow;
        let config = state.config.clone();
        let quiet = cx.tokens().text_secondary;
        let (source, looks, colors) = (this.clone(), this.clone(), this.clone());
        let (before, after) = match narrow {
            true => ("Move up", "Move down"),
            false => ("Move left", "Move right"),
        };
        menu.item(does(
            this,
            PopupMenuItem::new("Rename\u{2026}").icon(icon("pencil", 14.0, quiet)),
            |this, window, cx| this.rename(window, cx),
        ))
        .when(state.has_device(), |menu| {
            let wanted = config.source.clone();
            menu.submenu_with_icon(
                Some(icon("cable", 14.0, quiet)),
                "Source",
                window,
                cx,
                move |menu, _, cx| {
                    let services = source.read(cx).services.clone();
                    let mut menu = menu.max_h(px(360.0)).scrollable(true);
                    for (name, choice) in sources(&services, &wanted) {
                        let checked = choice == wanted;
                        let item = PopupMenuItem::new(name).checked(checked);
                        menu = menu.item(does(&source, item, move |this, _, cx| {
                            let choice = choice.clone();
                            this.act(cx, |mixer, id| mixer.set_source(id, choice));
                            cx.emit(StripEvent::Rearranged);
                        }));
                    }
                    menu
                },
            )
        })
        .submenu_with_icon(
            Some(icon("star", 14.0, quiet)),
            "Icon",
            window,
            cx,
            move |menu, _, cx| {
                let current = looks.read(cx).state.config.icon.clone();
                let color = cx.tokens().text_secondary;
                ICONS.iter().fold(
                    menu.max_h(px(360.0)).scrollable(true),
                    |menu, (name, title)| {
                        let item = PopupMenuItem::new(*title)
                            .icon(icon(name, 14.0, color))
                            .checked(current.as_deref() == Some(*name));
                        menu.item(does(&looks, item, move |this, _, cx| {
                            this.act(cx, |mixer, id| mixer.set_icon(id, Some((*name).into())));
                        }))
                    },
                )
            },
        )
        .submenu_with_icon(
            Some(icon("palette", 14.0, quiet)),
            "Color",
            window,
            cx,
            move |menu, _, cx| {
                let current = colors.read(cx).state.config.color;
                let tokens = cx.tokens();
                let own = PopupMenuItem::new("Accent color")
                    .icon(icon("circle", 14.0, tokens.accent))
                    .checked(current.is_none());
                let menu = menu.item(does(&colors, own, |this, _, cx| {
                    this.act(cx, |mixer, id| mixer.set_color(id, None));
                }));
                Accent::presets().iter().fold(menu, |menu, accent| {
                    let rgb = accent.color(tokens.dark);
                    let item = PopupMenuItem::new(accent.title())
                        .icon(icon("circle", 14.0, theme::color(rgb)))
                        .checked(current == Some(rgb));
                    menu.item(does(&colors, item, move |this, _, cx| {
                        this.act(cx, |mixer, id| mixer.set_color(id, Some(rgb)));
                    }))
                })
            },
        )
        .separator()
        .item(does(
            this,
            PopupMenuItem::new("Mute everywhere").checked(config.muted),
            |this, _, cx| {
                let muted = !this.state.config.muted;
                this.act(cx, |mixer, id| mixer.set_muted(id, muted));
            },
        ))
        .item(does(
            this,
            PopupMenuItem::new(before).disabled(state.index == 0),
            |this, _, cx| this.move_by(-1, cx),
        ))
        .item(does(
            this,
            PopupMenuItem::new(after).disabled(state.index + 1 >= state.count),
            |this, _, cx| this.move_by(1, cx),
        ))
        .separator()
        .map(|menu| match state.is_soundpad() {
            true => menu.label("Belongs to the soundpad"),
            false => menu.item(does(
                this,
                PopupMenuItem::new("Remove\u{2026}").danger(),
                |this, window, cx| this.remove(window, cx),
            )),
        })
    }

    /// The icon and the name, by which the strip is dragged.
    fn header(&self, cx: &Context<Self>) -> Stateful<Div> {
        let config = &self.state.config;
        let dragged = DraggedStrip {
            id: config.id,
            name: config.name.clone().into(),
        };
        let name = SharedString::from(config.name.clone());
        div()
            .id("header")
            .cursor(CursorStyle::OpenHand)
            .on_drag(dragged, |dragged, _, _, cx| {
                cx.new(|_| DragLabel(dragged.name.clone()))
            })
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.rename(window, cx);
                }
            }))
            .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
    }

    fn title(&self, cx: &App) -> Div {
        div()
            .min_w_0()
            .overflow_hidden()
            .text_size(u(text::BODY))
            .text_color(match self.state.config.muted {
                true => cx.tokens().text_tertiary,
                false => cx.tokens().text,
            })
            .child(SharedString::from(self.state.config.name.clone()))
    }

    /// Where the sound comes from, or what is wrong with that.
    fn source_line(&self, cx: &App) -> impl Styled + IntoElement + use<> {
        let tokens = cx.tokens();
        let (text, detail, color) = if self.state.config.muted {
            ("Muted".into(), "Muted everywhere".into(), tokens.danger)
        } else if let StreamState::Waiting(reason) = &self.state.stream {
            let reason = SharedString::from(reason.clone());
            ("No signal".into(), reason, tokens.danger)
        } else {
            let source = self.state.source.clone();
            (source.clone(), source, tokens.text_tertiary)
        };
        div()
            .id("source")
            .test_support()
            .min_w_0()
            .truncate()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(color)
            .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            .child(text)
    }

    /// Standing next to the others, with vertical faders.
    fn render_tall(&self, cx: &Context<Self>) -> Div {
        let config = &self.state.config;
        let channel_icon = config.icon.clone().unwrap_or_else(|| "audio-lines".into());
        let column = |mix| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .gap(u(4.0))
                .child(self.readout(mix, cx))
                .child(self.mute_button(mix, cx))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                self.header(cx)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(u(24.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(icon(&channel_icon, 16.0, self.color(cx)))
                            .child(self.menu_button(cx)),
                    )
                    .child(
                        // Room for two lines, so that the faders of all channels start together.
                        div()
                            .h(u(36.0))
                            .child(self.title(cx).line_height(u(18.0)).line_clamp(2)),
                    )
                    .child(self.source_line(cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(u(96.0))
                    .py(u(8.0))
                    .flex()
                    .justify_center()
                    .gap(u(4.0))
                    .child(self.fader(MixId::Monitor, Axis::Vertical, cx))
                    .child(div().h_full().py(u(6.0)).child(self.meter.clone()))
                    .child(self.fader(MixId::Stream, Axis::Vertical, cx)),
            )
            .child(
                div()
                    .flex()
                    .child(column(MixId::Monitor))
                    .child(column(MixId::Stream)),
            )
            .child(
                div()
                    .mt(u(8.0))
                    .flex()
                    .justify_center()
                    .child(self.link_button(cx))
                    .child(self.solo_button(cx))
                    .child(self.effects_button(cx)),
            )
    }

    /// Lying above the others, with horizontal faders, for a narrow page.
    fn render_flat(&self, cx: &Context<Self>) -> Div {
        let config = &self.state.config;
        let channel_icon = config.icon.clone().unwrap_or_else(|| "audio-lines".into());
        let row = |mix| {
            div()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(self.mute_button(mix, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.fader(mix, Axis::Horizontal, cx)),
                )
                .child(self.readout(mix, cx).w(u(36.0)).text_right())
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(2.0))
                    .child(
                        self.header(cx)
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .child(
                                div()
                                    .w(u(IconToggle::SIZE))
                                    .flex()
                                    .justify_center()
                                    .child(icon(&channel_icon, 16.0, self.color(cx))),
                            )
                            .child(self.title(cx).truncate().flex_none().max_w(relative(0.6)))
                            .child(self.source_line(cx).flex_1()),
                    )
                    .child(self.link_button(cx))
                    .child(self.solo_button(cx))
                    .child(self.effects_button(cx))
                    .child(self.menu_button(cx)),
            )
            .child(row(MixId::Monitor))
            .child(
                div()
                    .pl(u(IconToggle::SIZE + 14.0))
                    .pr(u(50.0))
                    .child(self.meter.clone()),
            )
            .child(row(MixId::Stream))
    }
}

/// How the faders of a strip lie.
const fn axis_of(narrow: bool) -> Axis {
    match narrow {
        true => Axis::Horizontal,
        false => Axis::Vertical,
    }
}

/// What a channel can record: every input that is not the echo of an output, and what is chosen
/// now.
pub fn sources(services: &Services, current: &SourceConfig) -> Vec<(SharedString, SourceConfig)> {
    let devices = services
        .audio
        .mixer()
        .map(|mixer| mixer.devices())
        .unwrap_or_default();
    let default = match devices.default_device(Direction::Input) {
        Some(device) => format!("System default ({})", device.name),
        None => "System default".into(),
    };
    let mut list: Vec<(SharedString, SourceConfig)> = vec![
        ("Nothing".into(), SourceConfig::None),
        (default.into(), SourceConfig::default_input()),
    ];
    list.extend(
        devices
            .of(Direction::Input)
            .filter(|device| !device.is_loopback)
            .map(|device| {
                let device_id = DeviceSelection::Id(device.id.clone());
                let source = SourceConfig::Device { device: device_id };
                (device.name.clone().into(), source)
            }),
    );
    if !list.iter().any(|(_, source)| source == current)
        && let SourceConfig::Device {
            device: DeviceSelection::Id(id),
        } = current
    {
        let name = format!("{} (not connected)", id.name());
        list.push((name.into(), current.clone()));
    }
    list
}

/// What feeds a channel, in a few words.
pub fn source_name(
    config: &ChannelConfig,
    route: Option<&str>,
    mixer: Option<&MixerHandle>,
) -> SharedString {
    if route.is_some() {
        return "Applications".into();
    }
    match &config.source {
        SourceConfig::None => "No source".into(),
        SourceConfig::Push { key } if key.starts_with("soundpad.") => "Soundpad".into(),
        SourceConfig::Push { key } if key.starts_with("discord") => "Discord".into(),
        SourceConfig::Push { .. } => "Rizzy Deck".into(),
        SourceConfig::Tone { .. } => "Test tone".into(),
        SourceConfig::Device { device } => {
            let status = mixer.map(|mixer| mixer.stream_status(Endpoint::Channel(config.id)).state);
            match (status, device) {
                (Some(StreamState::Running { name, .. }), _) => name.into(),
                (_, DeviceSelection::Id(id)) => id.name().to_owned().into(),
                (_, DeviceSelection::Default) => "Default input".into(),
                (_, DeviceSelection::None) => "No source".into(),
            }
        }
    }
}

/// The effects of a channel or a mix that are not bypassed.
pub fn active_effects(services: &Services, target: ChainTarget) -> usize {
    let count = services
        .audio
        .with_chain(target, |chain| match chain.is_enabled() {
            true => chain.nodes().iter().filter(|node| !node.bypassed).count(),
            false => 0,
        });
    count.unwrap_or_default()
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let tokens = cx.tokens();
        let over = tokens.selected;
        let own = self.id();
        let narrow = self.narrow;
        div()
            .id(("strip", own.0))
            .role(Role::Group)
            .aria_label(self.state.config.name.clone())
            .test_support()
            .track_focus(&self.focus)
            .tab_index(0)
            .on_key_down(cx.listener(Self::on_key))
            .map(|this| match narrow {
                true => this.w_full().px(u(12.0)).py(u(12.0)),
                false => this.size_full().px(u(INSET - 1.0)).py(u(11.0)),
            })
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .can_drop(move |dragged, _, _| {
                (dragged.downcast_ref::<DraggedStrip>()).is_some_and(|dragged| dragged.id != own)
            })
            .drag_over::<DraggedStrip>(move |style, _, _, _| style.bg(over))
            .on_drop(cx.listener(|this, dragged: &DraggedStrip, _, cx| {
                let (from, to) = (dragged.id, this.state.index);
                this.act(cx, |mixer, _| mixer.move_channel(from, to));
                cx.emit(StripEvent::Rearranged);
            }))
            .child(match narrow {
                true => self.render_flat(cx),
                false => self.render_tall(cx),
            })
    }
}
