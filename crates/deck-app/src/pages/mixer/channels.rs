//! All channels next to each other, and the two mixes at the end.

use super::master::{self, Master, MasterState, OpenEffects, stream_of};
use super::meter::MeterView;
use super::strip::{self, Strip, StripEvent, StripState, active_effects, source_name, sources};
use super::widgets::{ask_name, report, text_button};
use crate::bridge;
use crate::services::{ChainTarget, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EmptyState, icon};
use deck_audio::{ChannelConfig, ChannelId, Endpoint, Meters, MixId, MixerConfig, SourceConfig};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::*;
use std::sync::Arc;
use std::time::Instant;

/// The user wants to see the effects of a channel or a mix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShowEffects(pub ChainTarget);

/// The strips of the mixer.
pub struct Channels {
    services: Services,
    strips: Vec<Entity<Strip>>,
    masters: [Entity<Master>; 2],
    /// Which channel gets the keyboard once it exists.
    wanted_focus: Option<ChannelId>,
    narrow: bool,
    scroll: ScrollHandle,
    /// Reads the levels while somebody looks.
    levels: Option<Task<()>>,
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl EventEmitter<ShowEffects> for Channels {}

impl Channels {
    /// The strips of the mixer as it is now.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let masters = MixId::ALL.map(|mix| {
            let state = MasterState {
                config: Default::default(),
                effects: 0,
                stream: Default::default(),
                solo_scope: Default::default(),
            };
            let master = cx.new(|cx| Master::new(mix, state, false, cx));
            cx.subscribe(&master, move |_, _, OpenEffects, cx| {
                cx.emit(ShowEffects(ChainTarget::Mix(mix)));
            })
            .detach();
            master
        });
        let mut this = Self {
            services,
            strips: Vec::new(),
            masters,
            wanted_focus: None,
            narrow: false,
            scroll: ScrollHandle::new(),
            levels: None,
            renders: 0,
        };
        this.refresh(cx);
        this
    }

    /// The strips, in order.
    pub fn strips(&self) -> &[Entity<Strip>] {
        &self.strips
    }

    /// The meter of a mix.
    pub fn mix_meter(&self, mix: MixId, cx: &App) -> Entity<MeterView> {
        self.masters[mix as usize].read(cx).meter().clone()
    }

    /// Gives the keyboard to a channel or a mix.
    pub fn focus_on(&mut self, target: ChainTarget, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            ChainTarget::Channel(id) => self.wanted_focus = Some(id),
            ChainTarget::Mix(mix) => {
                let focus = self.masters[mix as usize].read(cx).effects_focus().clone();
                window.defer(cx, move |window, cx| focus.focus(window, cx));
            }
        }
        cx.notify();
    }

    /// Reads the levels from now on, or stops.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        if !live {
            self.levels = None;
        } else if self.levels.is_none() {
            let levels = self.services.audio.subscribe_meters();
            self.levels = Some(bridge::deliver(levels, cx, |this, batch, cx| {
                if let Some(levels) = batch.last() {
                    this.follow(levels, Instant::now(), cx);
                }
            }));
        }
    }

    /// Hands the levels to the meters. Only those that change are drawn again.
    pub fn follow(&self, levels: &Arc<Meters>, now: Instant, cx: &mut Context<Self>) {
        for strip in &self.strips {
            let strip = strip.read(cx);
            let (id, view) = (strip.id(), strip.meter().clone());
            let level = levels.channels.iter().find(|(channel, _)| *channel == id);
            let level = level.map(|(_, level)| *level).unwrap_or_default();
            view.update(cx, |view, cx| view.follow(level, now, cx));
        }
        for (mix, level) in [
            (MixId::Monitor, levels.monitor),
            (MixId::Stream, levels.stream),
        ] {
            let view = self.mix_meter(mix, cx);
            view.update(cx, |view, cx| view.follow(level, now, cx));
        }
    }

    /// Reads the mixer again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let config = self.services.audio.config().unwrap_or_default();
        self.refresh_strips(&config, cx);
        let mixer = self.services.audio.mixer().ok();
        for (mix, view) in MixId::ALL.into_iter().zip(&self.masters) {
            let state = MasterState {
                config: config.mix(mix).clone(),
                effects: active_effects(&self.services, ChainTarget::Mix(mix)),
                stream: stream_of(mixer.as_ref(), mix),
                solo_scope: config.solo_scope,
            };
            view.update(cx, |view, cx| view.set_state(state, cx));
        }
    }

    fn refresh_strips(&mut self, config: &MixerConfig, cx: &mut Context<Self>) {
        let mixer = self.services.audio.mixer().ok();
        let count = config.channels.len();
        let order: Vec<ChannelId> = self
            .strips
            .iter()
            .map(|strip| strip.read(cx).id())
            .collect();
        let mut strips = Vec::with_capacity(count);
        for (index, channel) in config.channels.iter().enumerate() {
            let route = self.services.audio.app_channel(channel.id);
            let stream = mixer
                .as_ref()
                .map(|mixer| mixer.stream_status(Endpoint::Channel(channel.id)).state);
            let state = StripState {
                source: source_name(channel, route.as_deref(), mixer.as_ref()),
                effects: active_effects(&self.services, ChainTarget::Channel(channel.id)),
                stream: stream.unwrap_or_default(),
                config: channel.clone(),
                index,
                count,
                route,
            };
            let known = order.iter().position(|id| *id == channel.id);
            strips.push(match known {
                Some(at) => {
                    let strip = self.strips[at].clone();
                    strip.update(cx, |strip, cx| strip.set_state(state, cx));
                    strip
                }
                None => {
                    let narrow = self.narrow;
                    let strip = cx.new(|cx| Strip::new(state, narrow, cx));
                    cx.subscribe(&strip, Self::on_strip).detach();
                    strip
                }
            });
        }
        let changed = order.len() != count
            || (order.iter().zip(&config.channels)).any(|(id, channel)| *id != channel.id);
        self.strips = strips;
        if changed {
            cx.notify();
        }
    }

    fn on_strip(&mut self, strip: Entity<Strip>, event: &StripEvent, cx: &mut Context<Self>) {
        match *event {
            StripEvent::OpenEffects => {
                let target = ChainTarget::Channel(strip.read(cx).id());
                cx.emit(ShowEffects(target));
            }
            StripEvent::Rearranged => self.refresh(cx),
            StripEvent::FocusStep(by) => {
                let Some(at) = self.strips.iter().position(|other| *other == strip) else {
                    return;
                };
                let to = at.saturating_add_signed(by).min(self.strips.len() - 1);
                self.wanted_focus = Some(self.strips[to].read(cx).id());
                cx.notify();
            }
        }
    }

    /// Whether the strips lie on their side.
    pub fn is_narrow(&self) -> bool {
        self.narrow
    }

    /// Lays the strips out for the width there is.
    pub fn set_narrow(&mut self, narrow: bool, cx: &mut Context<Self>) {
        if self.narrow == narrow {
            return;
        }
        self.narrow = narrow;
        for strip in &self.strips {
            strip.update(cx, |strip, cx| strip.set_narrow(narrow, cx));
        }
        for master in &self.masters {
            master.update(cx, |master, cx| master.set_narrow(narrow, cx));
        }
        cx.notify();
    }

    fn add_input(&mut self, name: &str, source: SourceConfig, cx: &mut Context<Self>) {
        let mut channel = ChannelConfig::new(name, source);
        channel.icon = Some("mic".into());
        let added = self
            .services
            .audio
            .mixer()
            .map_err(|error| error.to_string())
            .and_then(|mixer| {
                mixer
                    .add_channel(channel)
                    .map_err(|error| error.to_string())
            });
        if let Some(id) = report("The channel was not added", added, &self.services) {
            self.wanted_focus = Some(id);
        }
        self.refresh(cx);
    }

    /// The button that adds a channel.
    pub fn add_button(this: &Entity<Self>, compact: bool, cx: &App) -> impl IntoElement + use<> {
        let weak = this.downgrade();
        let button = match compact {
            true => Button::new("add-channel")
                .outline()
                .small()
                .icon(icon("plus", 14.0, cx.tokens().text_secondary))
                .tooltip("Add channel")
                .accessibility_label("Add channel"),
            false => text_button("add-channel", Some("plus"), "Add channel", cx),
        };
        button.dropdown_menu(move |menu, _, cx| match weak.upgrade() {
            Some(this) => Self::add_menu(&this, menu, cx),
            None => menu,
        })
    }

    fn add_menu(this: &Entity<Self>, menu: PopupMenu, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let services = this.read(cx).services.clone();
        let quiet = cx.tokens().text_secondary;
        let weak = this.downgrade();
        let mut menu = menu
            .max_h(px(400.0))
            .scrollable(true)
            .item(
                PopupMenuItem::new("For applications\u{2026}")
                    .icon(icon("app-window", 14.0, quiet))
                    .on_click(move |_, window, cx| {
                        let weak = weak.clone();
                        ask_name(
                            "New channel for applications",
                            "Adds an output with this name. What plays into it is in the channel.",
                            "Add channel",
                            "",
                            window,
                            cx,
                            move |name, _, cx| {
                                // Fails only while the window is being closed.
                                let _ = weak.update(cx, |this, _| {
                                    let added = this.services.audio.add_app_channel(&name);
                                    report("The channel was not added", added, &this.services);
                                });
                            },
                        );
                    }),
            )
            .separator()
            .label("Microphones and inputs");
        for (name, source) in sources(&services, &SourceConfig::None) {
            if source == SourceConfig::None {
                continue;
            }
            let weak = this.downgrade();
            let title = match &source {
                source if *source == SourceConfig::default_input() => "Microphone".into(),
                _ => name.to_string(),
            };
            menu = menu.item(
                PopupMenuItem::new(name)
                    .icon(icon("mic", 14.0, quiet))
                    .on_click(move |_, _, cx| {
                        // Fails only while the window is being closed.
                        let _ = weak.update(cx, |this, cx| {
                            this.add_input(&title, source.clone(), cx);
                        });
                    }),
            );
        }
        menu
    }

    /// Whether there is nothing but what the application makes by itself.
    fn is_bare(&self, cx: &App) -> bool {
        self.strips
            .iter()
            .all(|strip| strip.read(cx).state().is_soundpad())
    }

    fn render_bare(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex_1().min_w(u(240.0)).min_h(u(220.0)).child(
            EmptyState::new(
                "sliders-vertical",
                "No microphone and no app channels",
                "Add a channel for your microphone, or one that applications play into, to set \
                     what you hear and what your stream gets.",
            )
            .action(Self::add_button(&cx.entity(), false, cx)),
        )
    }

    /// The list in a box with a scroll bar.
    fn scroller(&self, list: Stateful<Div>) -> Div {
        let area = div().relative().flex_1().min_w_0().min_h_0().child(list);
        match self.narrow {
            true => area.vertical_scrollbar(&self.scroll),
            false => area.h_full().horizontal_scrollbar(&self.scroll),
        }
    }

    fn render_tall(&self, cx: &mut Context<Self>) -> Div {
        let line = cx.tokens().separator;
        let separator = move || div().w(px(1.0)).h_full().flex_none().bg(line);
        let bare = self
            .is_bare(cx)
            .then(|| self.render_bare(cx).into_any_element());
        div()
            .size_full()
            .flex()
            .child(
                self.scroller(
                    div()
                        .id("strips")
                        .size_full()
                        .flex()
                        .overflow_x_scroll()
                        .track_scroll(&self.scroll)
                        .children(self.strips.iter().map(|strip| {
                            div()
                                .flex()
                                .h_full()
                                .flex_grow_1()
                                .flex_shrink_0()
                                .w(u(strip::MIN_WIDTH))
                                .max_w(u(strip::MAX_WIDTH))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h_full()
                                        .px(px(1.0))
                                        .py(px(2.0))
                                        .child(strip.clone()),
                                )
                                .child(separator())
                        }))
                        .children(bare),
                ),
            )
            .children(self.masters.iter().map(|master| {
                div()
                    .flex()
                    .h_full()
                    .flex_none()
                    .w(u(master::WIDTH))
                    .child(separator())
                    .child(div().flex_1().min_w_0().h_full().child(master.clone()))
            }))
    }

    fn render_flat(&self, cx: &mut Context<Self>) -> Div {
        let line = cx.tokens().separator;
        let bare = self
            .is_bare(cx)
            .then(|| self.render_bare(cx).into_any_element());
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                self.scroller(
                    div()
                        .id("strips")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .children(self.strips.iter().map(|strip| {
                            div()
                                .p(px(2.0))
                                .border_b_1()
                                .border_color(line)
                                .child(strip.clone())
                        }))
                        .children(bare),
                ),
            )
            .children(self.masters.iter().map(|master| {
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(line)
                    .child(master.clone())
            }))
    }
}

impl Render for Channels {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        if let Some(id) = self.wanted_focus
            && let Some(at) = self
                .strips
                .iter()
                .position(|strip| strip.read(cx).id() == id)
        {
            self.wanted_focus = None;
            self.scroll.scroll_to_item(at);
            let focus = self.strips[at].read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
        div()
            .size_full()
            .text_size(u(text::BODY))
            .child(match self.narrow {
                true => self.render_flat(cx),
                false => self.render_tall(cx),
            })
    }
}
