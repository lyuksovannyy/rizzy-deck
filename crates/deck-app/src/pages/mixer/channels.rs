//! The mixes, and beside them all channels, which scroll while the mixes stay.

use super::device_status::cable_ends;
use super::discord;
use super::master::{self, Master, MasterState, OpenEffects, stream_of};
use super::meter::MeterView;
use super::router_strip::RouterStrip;
use super::strip::{self, Strip, StripState, active_effects, input_icon, source_name, sources};
use super::strip_parts::{OfChannel as _, Place, StripEvent};
use super::widgets::report;
use crate::bridge;
use crate::pages::recorder::heard_twice;
use crate::services::{ChainTarget, Request, Services};
use crate::theme::{ActiveTokens as _, text, to_px, u};
use crate::ui::{EmptyState, Weight, ask_name, icon, page_action};
use deck_audio::{
    ChannelConfig, ChannelId, DeviceSelection, Endpoint, Meter, Meters, MixId, MixerConfig,
    MixerHandle, SoloScope, SourceConfig,
};
use deck_soundboard::SoundboardSettings;
use deck_sunbird::DiscordSource;
use deck_sunbird::protocol::TapState;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The height that the mixes and the channels have together, in design pixels, below which the mixes
/// scroll with the channels where they lie above them. In a higher one a whole channel fits below them, and
/// a part of the next.
const LOW_BELOW: f32 = 400.0;
/// The space between the mixes and the channels, in design pixels, with a line on either side of it. Both
/// may have a "Microphone", and these are next to each other.
const GAP: f32 = 4.0;
/// How often the devices are asked how they are doing.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// The user wants to see the effects of a channel or a mix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShowEffects(pub ChainTarget);

/// One of the strips that stand beside each other.
#[derive(Clone)]
enum AnyStrip {
    /// A channel in the mixes.
    Channel(Entity<Strip>),
    /// That of the routes.
    Router(Entity<RouterStrip>),
}

impl AnyStrip {
    fn id(&self, cx: &App) -> ChannelId {
        match self {
            Self::Channel(strip) => strip.read(cx).id(),
            Self::Router(strip) => strip.read(cx).id(),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Channel(strip) => strip.focus_handle(cx),
            Self::Router(strip) => strip.focus_handle(cx),
        }
    }

    fn element(self) -> AnyElement {
        match self {
            Self::Channel(strip) => strip.into_any_element(),
            Self::Router(strip) => strip.into_any_element(),
        }
    }
}

/// The strips of the mixer.
pub struct Channels {
    services: Services,
    strips: Vec<Entity<Strip>>,
    /// The one of the routes, unless the user hides it.
    router: Option<Entity<RouterStrip>>,
    masters: [Entity<Master>; MixId::COUNT],
    /// Which channel gets the keyboard once it exists.
    wanted_focus: Option<ChannelId>,
    /// What had the keyboard when this was drawn last, as its place in what scrolls.
    focused: Option<usize>,
    narrow: bool,
    /// The width of the page, in design pixels.
    width: f32,
    /// Whether there was too little height for the mixes to stand still when this was drawn last. What the
    /// page opens above them counts, so only the layout knows it.
    is_low: bool,
    scroll: ScrollHandle,
    /// Whether somebody looks.
    live: bool,
    /// Reads the levels meanwhile.
    levels: Option<Task<()>>,
    /// Asks how the devices are doing while somebody looks.
    watch: Option<Task<()>>,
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
            router: None,
            masters,
            wanted_focus: None,
            focused: None,
            narrow: false,
            width: 0.0,
            is_low: false,
            scroll: ScrollHandle::new(),
            live: false,
            levels: None,
            watch: None,
            renders: 0,
        };
        this.refresh(cx);
        this
    }

    /// The strips of the channels that are in the mixes, in order.
    pub fn strips(&self) -> &[Entity<Strip>] {
        &self.strips
    }

    /// The strip of the routes, unless the user hides it.
    pub fn router(&self) -> Option<&Entity<RouterStrip>> {
        self.router.as_ref()
    }

    /// All strips, in order.
    fn list(&self, cx: &App) -> Vec<AnyStrip> {
        let strips = self.strips.iter().cloned();
        let mut list: Vec<AnyStrip> = strips.map(AnyStrip::Channel).collect();
        if let Some(router) = &self.router {
            let at = router.read(cx).place().index.min(list.len());
            list.insert(at, AnyStrip::Router(router.clone()));
        }
        list
    }

    /// The mixes, in the order of [`MixId::ALL`].
    pub fn masters(&self) -> &[Entity<Master>] {
        &self.masters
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
                if self.masters_scroll() {
                    self.scroll.scroll_to_item(mix as usize);
                }
                let focus = self.masters[mix as usize].read(cx).effects_focus().clone();
                window.defer(cx, move |window, cx| focus.focus(window, cx));
            }
        }
        cx.notify();
    }

    /// Gives the keyboard to the first channel or to the last one, if there is any.
    pub fn enter(&mut self, at_last: bool, cx: &mut Context<Self>) {
        let list = self.list(cx);
        let strip = match at_last {
            true => list.last(),
            false => list.first(),
        };
        if let Some(strip) = strip {
            self.wanted_focus = Some(strip.id(cx));
            cx.notify();
        }
    }

    /// Reads the levels from now on, or stops.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        self.live = live;
        if let Some(router) = &self.router {
            router.update(cx, |router, cx| router.set_live(live, cx));
        }
        if !live {
            self.watch = None;
        } else if self.watch.is_none() {
            self.watch = Some(cx.spawn(async move |this, cx| {
                // Until the page is gone.
                while this.update(cx, |this, cx| this.look_at_devices(cx)).is_ok() {
                    cx.background_executor().timer(LOOK_AGAIN).await;
                }
            }));
        }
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
            let others = strip.others_meter().cloned();
            let level_in = |levels: &[(ChannelId, Meter)]| {
                let level = levels.iter().find(|(channel, _)| *channel == id);
                level.map(|(_, level)| *level).unwrap_or_default()
            };
            let level = level_in(&levels.channels);
            view.update(cx, |view, cx| view.follow(level, now, cx));
            if let Some(view) = others {
                let level = level_in(&levels.others);
                view.update(cx, |view, cx| view.follow(level, now, cx));
            }
        }
        for (mix, level) in [
            (MixId::Monitor, levels.monitor),
            (MixId::Stream, levels.stream),
            (MixId::Microphone, levels.microphone),
        ] {
            let view = self.mix_meter(mix, cx);
            view.update(cx, |view, cx| view.follow(level, now, cx));
        }
    }

    /// Asks how the devices are doing. Only what looks different is drawn again.
    fn look_at_devices(&self, cx: &mut Context<Self>) {
        let mixer = self.services.audio.mixer().ok();
        let cables = cable_ends(&self.services);
        let strips = self.strips.iter().map(|strip| strip.read(cx).status());
        let masters = self.masters.iter().map(|master| master.read(cx).status());
        let all: Vec<_> = strips.chain(masters).cloned().collect();
        let now = Instant::now();
        for status in all {
            status.update(cx, |status, cx| {
                status.look(mixer.as_ref(), &cables, now, cx);
            });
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
        if self.live {
            self.look_at_devices(cx);
        }
    }

    fn refresh_strips(&mut self, config: &MixerConfig, cx: &mut Context<Self>) {
        let mixer = self.services.audio.mixer().ok();
        let shown = config.channels.iter().enumerate();
        let shown: Vec<_> = shown.filter(|(_, channel)| !channel.hidden).collect();
        let places = Place::of(&shown.iter().map(|(at, _)| *at).collect::<Vec<_>>());
        let ids = |this: &Self, cx: &App| -> Vec<ChannelId> {
            this.list(cx).iter().map(|strip| strip.id(cx)).collect()
        };
        let before = ids(self, cx);
        let order: Vec<ChannelId> = (self.strips.iter())
            .map(|strip| strip.read(cx).id())
            .collect();
        let soloed = config.channels.iter().any(|channel| channel.solo);
        let sounds: SoundboardSettings = self.services.settings.get();
        let volumes = [sounds.monitor_volume, sounds.microphone_volume];
        let volumes = volumes.map(|volume| volume * sounds.volume);
        let chosen_voice = SharedString::from(self.services.voice.chosen());
        let mut strips = Vec::with_capacity(shown.len());
        let mut router = None;
        for ((_, channel), place) in shown.into_iter().zip(places) {
            if channel.source.is_outside() {
                router = Some(self.router_strip(channel, place, cx));
                continue;
            }
            let route = self.services.audio.app_channel(channel.id);
            let stream = mixer
                .as_ref()
                .map(|mixer| mixer.stream_status(Endpoint::Channel(channel.id)).state);
            let silenced = soloed && !channel.solo;
            let state = StripState {
                silenced: MixId::ALL.map(|mix| {
                    silenced && (mix == MixId::Monitor || config.solo_scope == SoloScope::Both)
                }),
                solo_scope: config.solo_scope,
                volumes: channel.source.is_split().then_some(volumes),
                source: self.source_of(channel, route.as_deref(), mixer.as_ref()),
                effects: active_effects(&self.services, ChainTarget::Channel(channel.id)),
                voice: self.services.voice.voice_in(channel.id),
                chosen_voice: chosen_voice.clone(),
                stream: stream.unwrap_or_default(),
                config: channel.clone(),
                place,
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
                    cx.subscribe(&strip, |this, strip, event, cx| {
                        let id = strip.read(cx).id();
                        this.on_strip(id, *event, cx);
                    })
                    .detach();
                    strip
                }
            });
        }
        self.strips = strips;
        self.router = router;
        if ids(self, cx) != before {
            cx.notify();
        }
    }

    /// The strip of the routes with this channel: the one there is, or a new one.
    fn router_strip(
        &self,
        channel: &ChannelConfig,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Entity<RouterStrip> {
        let known = self.router.as_ref();
        if let Some(router) = known.filter(|router| router.read(cx).id() == channel.id) {
            let channel = channel.clone();
            router.update(cx, |router, cx| router.set_channel(channel, place, cx));
            return router.clone();
        }
        let (narrow, live) = (self.narrow, self.live);
        let router = cx.new(|cx| RouterStrip::new(channel.clone(), place, narrow, cx));
        router.update(cx, |router, cx| router.set_live(live, cx));
        cx.subscribe(&router, |this, router, event, cx| {
            let id = router.read(cx).id();
            this.on_strip(id, *event, cx);
        })
        .detach();
        router
    }

    fn source_of(
        &self,
        channel: &ChannelConfig,
        route: Option<&str>,
        mixer: Option<&MixerHandle>,
    ) -> SharedString {
        let SourceConfig::Push { key } = &channel.source else {
            return source_name(channel, route, mixer);
        };
        if !discord::is_channel_key(key) {
            return source_name(channel, route, mixer);
        }
        let discord = self.services.media.discord();
        if !discord.is_offered() {
            return "Not available".into();
        }
        let sources = discord.sources();
        let here = sources.iter().any(|source| source.info.id.as_str() == key);
        match here {
            true => "Discord".into(),
            false => "Not in the call".into(),
        }
    }

    fn on_strip(&mut self, id: ChannelId, event: StripEvent, cx: &mut Context<Self>) {
        match event {
            StripEvent::OpenEffects => {
                cx.emit(ShowEffects(ChainTarget::Channel(id)));
            }
            StripEvent::Rearranged => self.refresh(cx),
            StripEvent::FocusStep(by) => {
                let list = self.list(cx);
                let Some(at) = list.iter().position(|strip| strip.id(cx) == id) else {
                    return;
                };
                let to = at.saturating_add_signed(by).min(list.len() - 1);
                self.wanted_focus = Some(list[to].id(cx));
                cx.notify();
            }
        }
    }

    /// Whether the strips lie on their side.
    pub fn is_narrow(&self) -> bool {
        self.narrow
    }

    /// Whether the mixes are a part of the list instead of standing still.
    fn masters_scroll(&self) -> bool {
        self.narrow && self.is_low
    }

    /// Sees how much height there is, and draws again when that changes where the mixes are.
    fn measure(cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let is_low = bounds.size.height < to_px(u(LOW_BELOW), window);
                if this
                    .upgrade()
                    .is_none_or(|this| this.read(cx).is_low == is_low)
                {
                    return;
                }
                // A view cannot ask to be drawn again while it is drawn.
                window.defer(cx, move |_, cx| {
                    // Fails when the page is gone.
                    let _ = this.update(cx, |this, cx| {
                        this.is_low = is_low;
                        cx.notify();
                    });
                });
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Lays the strips out for the width of the page, in design pixels.
    pub fn set_layout(&mut self, narrow: bool, width: f32, cx: &mut Context<Self>) {
        if self.width != width {
            self.width = width;
            cx.notify();
        }
        if self.narrow == narrow {
            return;
        }
        self.narrow = narrow;
        for strip in &self.strips {
            strip.update(cx, |strip, cx| strip.set_narrow(narrow, cx));
        }
        if let Some(router) = &self.router {
            router.update(cx, |router, cx| router.set_narrow(narrow, cx));
        }
        for master in &self.masters {
            master.update(cx, |master, cx| master.set_narrow(narrow, cx));
        }
        cx.notify();
    }

    fn add_input(&mut self, name: &str, source: SourceConfig, cx: &mut Context<Self>) {
        self.add_input_channel(name, source, None, cx);
    }

    /// Adds a channel, and says why it is not in the stream mix if it is not.
    fn add_input_channel(
        &mut self,
        name: &str,
        source: SourceConfig,
        icon: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let has_desktop = self.services.audio.has_desktop_channel();
        let is_loopback = strip::is_loopback(&self.services, &source);
        let mut channel = strip::input_channel(name, source, is_loopback, has_desktop);
        if let Some(icon) = icon {
            channel.icon = Some(icon.into());
        }
        let is_silent = channel.monitor.muted && channel.stream.muted;
        if self.add_channel(channel, cx) && is_silent {
            self.services.notify.info(
                format!("{name} is in the mixer, muted"),
                "You hear it already, and the stream mix has it from the channel with the desktop. \
                 The recorder can record the channel as it is.",
            );
        }
    }

    /// Adds somebody of the Discord call.
    fn add_discord(&mut self, source: &DiscordSource, cx: &mut Context<Self>) {
        let key = source.info.id.as_str();
        let mut channel = ChannelConfig::new(source.info.name.clone(), SourceConfig::push(key));
        channel.icon = Some(discord::icon_of(source.kind).into());
        // Discord itself plays it already.
        channel.monitor.muted = true;
        if self.add_channel(channel, cx) {
            let recorder = self.services.recorder.handle();
            let is_twice = recorder.is_ok_and(|recorder| {
                heard_twice::Program::of(&recorder.setup().audio, &self.services)
                    .has_call_beside_stream()
            });
            let twice = match is_twice {
                true => {
                    " Recordings have the call from Discord as well, so there it is heard twice \
                     unless you mute the channel for the stream."
                }
                false => "",
            };
            self.services.notify.info(
                format!("{} is in the mixer", source.info.name),
                format!(
                    "You hear them from Discord already, so the channel is muted for you. The \
                     stream gets it, and the virtual microphone does not, or they would hear \
                     themselves.{twice}"
                ),
            );
        }
    }

    /// Adds a channel and gives it the keyboard; false if the mixer refused.
    fn add_channel(&mut self, channel: ChannelConfig, cx: &mut Context<Self>) -> bool {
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
        let added = report("The channel was not added", added, &self.services);
        if added.is_some() {
            self.wanted_focus = added;
        }
        self.refresh(cx);
        added.is_some()
    }

    /// What the channel of the routes is called, while it is hidden.
    fn hidden_router(&self) -> Option<String> {
        let id = self.services.audio.routes_channel()?;
        let channel = self.services.audio.mixer().ok()?.channel(id)?;
        channel.hidden.then_some(channel.name)
    }

    /// Shows the strip of the routes again, and gives it the keyboard.
    fn show_router(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.services.audio.routes_channel() else {
            return;
        };
        let mixer = self.services.audio.mixer();
        let result = mixer.map_err(|error| error.to_string()).and_then(|mixer| {
            let shown = mixer.set_hidden(id, false);
            shown.map_err(|error| error.to_string())
        });
        if report("The strip was not shown", result, &self.services).is_some() {
            self.wanted_focus = Some(id);
        }
        self.refresh(cx);
    }

    /// The button that adds a channel.
    pub fn add_button(
        this: &Entity<Self>,
        weight: Weight,
        compact: bool,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let weak = this.downgrade();
        let button = page_action(
            "add-channel",
            "Add channel",
            Some("plus"),
            weight,
            compact,
            cx,
        );
        button.dropdown_menu(move |menu, _, cx| match weak.upgrade() {
            Some(this) => Self::add_menu(&this, menu, cx),
            None => menu,
        })
    }

    /// The same for the header of the page, where it steps back while the empty page has it.
    pub fn header_button(this: &Entity<Self>, compact: bool, cx: &App) -> impl IntoElement + use<> {
        let weight = Weight::beside_empty(this.read(cx).is_bare(cx));
        Self::add_button(this, weight, compact, cx)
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
            .when_some(this.read(cx).hidden_router(), |menu, name| {
                let this = this.downgrade();
                menu.item(
                    PopupMenuItem::new(name)
                        .icon(icon("route", 14.0, quiet))
                        .on_click(move |_, _, cx| {
                            // Fails only while the window is being closed.
                            let _ = this.update(cx, |this, cx| this.show_router(cx));
                        }),
                )
            })
            .separator()
            .label(match cfg!(any(windows, target_os = "macos")) {
                true => "Microphones and what the computer plays",
                false => "Microphones and inputs",
            });
        for (name, source) in sources(&services, &SourceConfig::None) {
            if source == SourceConfig::None {
                continue;
            }
            let weak = this.downgrade();
            let is_loopback = strip::is_loopback(&services, &source);
            let title = match &source {
                source if *source == SourceConfig::default_input() => "Microphone".into(),
                _ => name.to_string(),
            };
            menu = menu.item(
                PopupMenuItem::new(name)
                    .icon(icon(input_icon(&source, is_loopback), 14.0, quiet))
                    .on_click(move |_, _, cx| {
                        // Fails only while the window is being closed.
                        let _ = weak.update(cx, |this, cx| {
                            this.add_input(&title, source.clone(), cx);
                        });
                    }),
            );
        }
        if !this.read(cx).services.media.discord().is_offered() {
            return menu;
        }
        Self::discord_entries(this, menu.separator().label("Discord"), cx)
    }

    /// Who is in the call, or why nobody can be added.
    fn discord_entries(
        this: &Entity<Self>,
        mut menu: PopupMenu,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let services = &this.read(cx).services;
        let link = services.media.discord().clone();
        let config = services.audio.config().unwrap_or_default();
        if link
            .tap()
            .is_ok_and(|tap| tap.state == TapState::Unsupported)
        {
            return Self::whole_call_entry(this, menu, cx);
        }
        let sources = discord::offered(link.sources());
        if sources.is_empty() {
            let why = discord::why_nobody(link.status().ok().as_ref(), link.call().is_some());
            menu = menu.item(PopupMenuItem::new(why).disabled(true));
            if matches!(link.status(), Ok(deck_sunbird::Status::Searching { .. })) {
                // The steps are there, with the other ways to use a call.
                menu = menu.item(
                    PopupMenuItem::new("Set up under Recorder, Add source\u{2026}").on_click(
                        |_, _, cx| {
                            Services::global(cx).request(Request::OpenPage("recorder".into()))
                        },
                    ),
                );
            }
            return menu;
        }
        let quiet = cx.tokens().text_secondary;
        for source in sources {
            let key = source.info.id.as_str().to_owned();
            let is_there = (config.channels.iter())
                .any(|channel| channel.source == SourceConfig::push(key.clone()));
            let weak = this.downgrade();
            menu = menu.item(
                PopupMenuItem::new(source.info.name.clone())
                    .icon(icon(discord::icon_of(source.kind), 14.0, quiet))
                    .checked(is_there)
                    .disabled(is_there)
                    .on_click(move |_, _, cx| {
                        // Fails only while the window is being closed.
                        let _ = weak.update(cx, |this, cx| this.add_discord(&source, cx));
                    }),
            );
        }
        menu
    }

    /// All of Discord as one channel, where the plugin cannot read single voices.
    fn whole_call_entry(
        this: &Entity<Self>,
        menu: PopupMenu,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let menu =
            menu.item(PopupMenuItem::new("Single voices cannot be read here").disabled(true));
        let mixer = this.read(cx).services.audio.mixer();
        let devices = mixer.map(|mixer| mixer.devices()).unwrap_or_default();
        let Some(device) = discord::whole_call(&devices) else {
            return match cfg!(windows) {
                true => menu.item(
                    PopupMenuItem::new("The whole call can be added once Discord plays a sound")
                        .disabled(true),
                ),
                false => menu,
            };
        };
        let source = SourceConfig::Device {
            device: DeviceSelection::Id(device.id.clone()),
        };
        let quiet = cx.tokens().text_secondary;
        let weak = this.downgrade();
        menu.item(
            PopupMenuItem::new("The whole call")
                .icon(icon("messages-square", 14.0, quiet))
                .on_click(move |_, _, cx| {
                    // Fails only while the window is being closed.
                    let _ = weak.update(cx, |this, cx| {
                        let icon = Some("messages-square");
                        this.add_input_channel("Discord", source.clone(), icon, cx);
                    });
                }),
        )
    }

    /// Whether there is nothing but what the application makes by itself.
    fn is_bare(&self, cx: &App) -> bool {
        self.strips
            .iter()
            .all(|strip| strip.read(cx).state().is_soundboard())
    }

    fn render_bare(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex_1().min_w(u(240.0)).min_h(u(220.0)).child(
            EmptyState::new(
                "sliders-vertical",
                "No microphone and no app channels",
                "Add a channel for your microphone, or one that applications play into, to set \
                     what you hear and what your stream gets.",
            )
            .action(Self::add_button(&cx.entity(), Weight::Main, false, cx)),
        )
    }

    /// The list in a box with a scroll bar.
    fn scroller(&self, list: Stateful<Div>, overflows: bool) -> Div {
        let bar = match self.narrow {
            true => Scrollbar::vertical(&self.scroll),
            false => Scrollbar::horizontal(&self.scroll),
        };
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(!self.narrow, |this| this.h_full())
            .child(list.test_support())
            .child(
                div().absolute().inset_0().child(
                    // Always there when there is more to the side, which nobody would look for.
                    bar.id("strips-scrollbar")
                        .viewport_from_layout()
                        .when(overflows, |bar| bar.mode(ScrollbarMode::Always)),
                ),
            )
    }

    fn render_tall(&self, cx: &mut Context<Self>) -> Div {
        let line = cx.tokens().separator;
        let separator = move || div().w(px(1.0)).h_full().flex_none().bg(line);
        let bare = self
            .is_bare(cx)
            .then(|| self.render_bare(cx).into_any_element());
        let room = self.width - MixId::COUNT as f32 * master::WIDTH - GAP;
        let list = self.list(cx);
        let cut = cut_width(list.len(), room);
        div()
            .size_full()
            .flex()
            .children(self.masters.iter().map(|master| {
                div()
                    .flex()
                    .h_full()
                    .flex_none()
                    .w(u(master::WIDTH))
                    .child(div().flex_1().min_w_0().h_full().child(master.clone()))
                    .child(separator())
            }))
            .child(
                (div().w(u(GAP)).h_full().flex_none())
                    .border_r_1()
                    .border_color(line),
            )
            .child(
                self.scroller(
                    div()
                        .id("strips")
                        .size_full()
                        .flex()
                        .overflow_x_scroll()
                        .track_scroll(&self.scroll)
                        .children(list.into_iter().map(|strip| {
                            div()
                                .flex()
                                .h_full()
                                .flex_shrink_0()
                                .map(|this| match cut {
                                    Some(width) => this.w(u(width)),
                                    None => this
                                        .flex_grow_1()
                                        .w(u(strip::MIN_WIDTH))
                                        .max_w(u(strip::MAX_WIDTH)),
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h_full()
                                        .px(px(1.0))
                                        .py(px(2.0))
                                        .child(strip.element()),
                                )
                                .child(separator())
                        }))
                        .children(bare),
                    cut.is_some(),
                ),
            )
    }

    /// The strips lying on each other. The mixes stand still above them, unless there is no room for
    /// that; then they are the first in the list.
    fn render_flat(&self, masters_scroll: bool, cx: &mut Context<Self>) -> Div {
        let line = cx.tokens().separator;
        let bare = self
            .is_bare(cx)
            .then(|| self.render_bare(cx).into_any_element());
        let last = self.masters.len() - 1;
        let masters = self.masters.iter().enumerate().map(|(at, master)| {
            let below = || div().border_b_1().border_color(line);
            div()
                .flex_none()
                .child(below().child(master.clone()))
                .children((at == last).then(|| below().h(u(GAP))))
        });
        let (above, inside) = match masters_scroll {
            true => (None, Some(masters)),
            false => (Some(masters), None),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(above.into_iter().flatten())
            .child(
                self.scroller(
                    div()
                        .id("strips")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .children(inside.into_iter().flatten())
                        .children(self.list(cx).into_iter().map(|strip| {
                            div()
                                .p(px(2.0))
                                .border_b_1()
                                .border_color(line)
                                .child(strip.element())
                        }))
                        .children(bare),
                    false,
                ),
            )
    }
}

/// The width of each strip when `count` of them do not fit into `room`, in design pixels. A third of
/// the last one in sight is cut off, so that it shows that there are more.
fn cut_width(count: usize, room: f32) -> Option<f32> {
    if room <= 0.0 || count as f32 * strip::MIN_WIDTH <= room {
        return None;
    }
    const SEEN: f32 = 2.0 / 3.0;
    let whole = (room / strip::MIN_WIDTH - SEEN).floor().max(1.0);
    Some((room / (whole + SEEN)).min(strip::MAX_WIDTH))
}

impl Render for Channels {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let masters_scroll = self.masters_scroll();
        let masters = match masters_scroll {
            true => &self.masters[..],
            false => &[],
        };
        let list = self.list(cx);
        if let Some(id) = self.wanted_focus
            && let Some(at) = list.iter().position(|strip| strip.id(cx) == id)
        {
            self.wanted_focus = None;
            self.scroll.scroll_to_item(masters.len() + at);
            let focus = list[at].focus_handle(cx);
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
        let masters = masters
            .iter()
            .map(|master| master.read(cx).focus_handle(cx));
        let focused = masters
            .chain(list.iter().map(|strip| strip.focus_handle(cx)))
            .position(|focus| focus.contains_focused(window, cx));
        if self.focused != focused {
            self.focused = focused;
            // Tab may have led to something that is out of sight.
            if let Some(at) = focused
                && window.last_input_was_keyboard()
            {
                self.scroll.scroll_to_item(at);
            }
        }
        div()
            .relative()
            .size_full()
            .tab_group()
            .text_size(u(text::BODY))
            .child(match self.narrow {
                true => self.render_flat(masters_scroll, cx),
                false => self.render_tall(cx),
            })
            .child(Self::measure(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn strips_that_do_not_fit_are_cut() {
        assert_eq!(cut_width(8, 768.0), None);
        for (count, room) in [
            (9, 768.0),
            (12, 768.0),
            (12, 304.0),
            (5, 304.0),
            (40, 1100.0),
        ] {
            let width = cut_width(count, room).unwrap();
            assert!(
                (strip::MIN_WIDTH..=strip::MAX_WIDTH).contains(&width),
                "{width}"
            );
            let part = (room / width).fract();
            assert!(
                (0.5..0.8).contains(&part),
                "{count} in {room}: {part} of the last"
            );
        }
    }
}
