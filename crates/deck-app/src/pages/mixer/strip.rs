//! The strip of one channel: its level, its two faders, and everything that belongs to it.

use super::device_status::DeviceStatus;
use super::level::{Fader, Scale, THICKNESS, decibels, parse_level};
use super::meter::MeterView;
use super::strip_parts::{
    FLAT_LEVEL, HEAD, OfChannel, Place, StripEvent, axis_of, color_of, frame, header, look_items,
    move_items, tall_header, title,
};
use super::widgets::{IconToggle, Typing, note, report, value_button};
use crate::builtin_keys::{self, BuiltinKey};
use crate::pages::Page as _;
use crate::pages::voice_changer::VoiceChangerPage;
use crate::services::{Audio, ChainTarget, ChannelVoice, Request, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::{
    EntryMenu as _, FieldMenu as _, ask_name, confirm, does, icon, keyed_danger, keyed_item,
    percent,
};
use deck_audio::{
    AudioError, ChannelConfig, ChannelId, DeviceInfo, DeviceSelection, Direction, Endpoint, MixId,
    MixerHandle, SoloScope, SourceConfig, StreamState,
};
use deck_routing::RoutingConfig;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The least width of a strip, in design pixels.
pub const MIN_WIDTH: f32 = 96.0;
/// The most.
pub const MAX_WIDTH: f32 = 124.0;
/// The icon of a mix.
pub const fn mix_icon(mix: MixId) -> &'static str {
    match mix {
        MixId::Monitor => "headphones",
        MixId::Stream => "radio",
        MixId::Microphone => "mic",
    }
}

/// The icon of a button that mutes.
pub const fn mute_icon(muted: bool) -> &'static str {
    match muted {
        true => "volume-x",
        false => "volume-2",
    }
}

/// The icon of the button that sends a channel to calls.
const fn calls_icon(sent: bool) -> &'static str {
    match sent {
        true => "mic",
        false => "mic-off",
    }
}

/// Its tooltip: how it stands, and what a click does. The icon is about the switch alone, so this says
/// what else keeps the channel out of calls.
fn calls_tip(state: &StripState) -> &'static str {
    if state.is_muted(MixId::Microphone) {
        "Calls do not hear this channel. Click to let them"
    } else if state.silenced[MixId::Microphone as usize] {
        "On, but calls hear only the channel on solo. Click to keep this one out"
    } else if state.volumes.is_some_and(|[_, others]| others <= 0.0) {
        "On, but Others is at 0 % on the Soundboard page. Click to keep it out"
    } else {
        "Calls hear this channel. Click to keep it out"
    }
}

/// What the button of the voice changer says: how it stands, and what a click does.
fn voice_tip(voice: Option<&ChannelVoice>, chosen: &str) -> String {
    match voice {
        None => format!("Voice changer: turn on {chosen}"),
        Some(voice) if voice.is_kept => format!(
            "Voice changer: {}. No room for {chosen}: remove some effects",
            voice.name
        ),
        Some(voice) => format!("Voice changer: {}. Click to turn it off", voice.name),
    }
}

/// Every icon that the strips and masters name.
#[cfg(test)]
pub fn icon_names() -> impl Iterator<Item = &'static str> {
    let own = [
        "volume-2",
        "volume-x",
        "mic-off",
        "headphones",
        "radio",
        "audio-lines",
    ];
    super::strip_parts::icon_names().chain(own)
}

/// What a mix is called.
pub const fn mix_name(mix: MixId) -> &'static str {
    match mix {
        MixId::Monitor => "Monitor",
        MixId::Stream => "Stream",
        MixId::Microphone => "Microphone",
    }
}

/// What a strip shows, apart from the level.
#[derive(Debug, Clone, PartialEq)]
pub struct StripState {
    /// The channel.
    pub config: ChannelConfig,
    /// Where it stands.
    pub place: Place,
    /// The channel of the routing, if applications play into it.
    pub route: Option<String>,
    /// How many effects of the user are active, without those of the voice.
    pub effects: usize,
    /// The voice that is on.
    pub voice: Option<ChannelVoice>,
    /// The one that all channels would have.
    pub chosen_voice: SharedString,
    /// What its device does.
    pub stream: StreamState,
    /// The name of its source.
    pub source: SharedString,
    /// Whether the solo of another channel keeps it out of a mix, in the order of [`MixId::ALL`].
    pub silenced: [bool; MixId::COUNT],
    /// Which mixes a solo is about.
    pub solo_scope: SoloScope,
    /// Of the soundboard: the volumes on its page for the user and for the others, which come before
    /// this channel.
    pub volumes: Option<[f64; 2]>,
}

impl StripState {
    /// Whether the user keeps it out of this mix, or of all.
    fn is_muted(&self, mix: MixId) -> bool {
        self.config.muted || self.config.send(mix).muted
    }

    /// Whether the user keeps it out of every mix, in whatever way.
    pub fn is_muted_everywhere(&self) -> bool {
        MixId::ALL.into_iter().all(|mix| self.is_muted(mix))
    }

    /// Whether the end of its mute brings it back for the user and nobody else, see
    /// [`Audio::unmute_channel`].
    fn is_back_for_user_alone(&self) -> bool {
        let is_out = |mix| self.config.send(mix).muted;
        self.is_soundboard() && [MixId::Stream, MixId::Microphone].into_iter().all(is_out)
    }

    /// What a click on "Muted" does.
    fn unmute_label(&self) -> &'static str {
        match self.is_back_for_user_alone() {
            true => "Unmute for you. The stream and calls have their own buttons",
            false => "Unmute",
        }
    }

    /// Whether it is in this mix now.
    pub fn is_in(&self, mix: MixId) -> bool {
        !self.is_muted(mix) && !self.silenced[mix as usize]
    }

    /// Whether the channel belongs to the soundboard, which would make it again.
    pub fn is_soundboard(&self) -> bool {
        self.config.source.is_split()
    }

    /// What the volumes of the soundboard take away or add before the sound gets here. Both of them
    /// are in the order of the faders, as there is no room for their names.
    fn before(&self) -> Option<String> {
        let [me, others] = self.volumes?;
        match (me != 1.0, others != 1.0) {
            (false, false) => None,
            (true, false) => Some(format!("Me {}", percent(me))),
            (false, true) => Some(format!("Others {}", percent(others))),
            (true, true) => Some(format!("{} / {}", percent(me), percent(others))),
        }
    }

    /// Whether all there is to say about its source is what its name says already, as with
    /// "Soundboard".
    fn is_named_after_source(&self) -> bool {
        self.is_soundboard()
            && self.config.name.starts_with(self.source.as_str())
            && self.before().is_none()
            && !self.is_muted_everywhere()
            && !self.silenced[0]
            && !matches!(self.stream, StreamState::Waiting(_))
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
    /// What others get of the soundboard, which has a sound of its own for them.
    others_meter: Option<Entity<MeterView>>,
    status: Entity<DeviceStatus>,
    focus: FocusHandle,
    narrow: bool,
    /// A level that is being typed.
    typing: Option<(MixId, Typing)>,
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl EventEmitter<StripEvent> for Strip {}

impl Focusable for Strip {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl OfChannel for Strip {
    fn services(&self) -> &Services {
        &self.services
    }

    fn config(&self) -> &ChannelConfig {
        &self.state.config
    }

    fn place(&self) -> Place {
        self.state.place
    }

    fn is_narrow(&self) -> bool {
        self.narrow
    }

    fn show(&mut self, config: ChannelConfig, cx: &mut Context<Self>) {
        self.state.config = config;
        self.dim_meter(cx);
    }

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
}

impl Strip {
    /// The strip of a channel.
    pub fn new(state: StripState, narrow: bool, cx: &mut Context<Self>) -> Self {
        let this = Self {
            services: Services::global(cx).clone(),
            others_meter: (state.is_soundboard())
                .then(|| cx.new(|_| MeterView::new(axis_of(narrow)))),
            status: cx.new(|_| DeviceStatus::new(Endpoint::Channel(state.config.id), false)),
            state,
            meter: cx.new(|_| MeterView::new(axis_of(narrow))),
            focus: cx.focus_handle().tab_stop(true),
            narrow,
            typing: None,
            renders: 0,
        };
        this.dim_meter(cx);
        this
    }

    fn dim_meter(&self, cx: &mut Context<Self>) {
        let is_heard = |mixes: &[MixId]| mixes.iter().any(|mix| self.state.is_in(*mix));
        let own: &[MixId] = match &self.others_meter {
            Some(_) => &[MixId::Monitor],
            None => &MixId::ALL,
        };
        let dimmed = !is_heard(own);
        (self.meter).update(cx, |meter, cx| meter.set_dimmed(dimmed, cx));
        if let Some(meter) = &self.others_meter {
            let dimmed = !is_heard(&[MixId::Stream, MixId::Microphone]);
            meter.update(cx, |meter, cx| meter.set_dimmed(dimmed, cx));
        }
    }

    /// The meter, to be fed.
    pub fn meter(&self) -> &Entity<MeterView> {
        &self.meter
    }

    /// How its device is doing, to be asked for.
    pub fn status(&self) -> &Entity<DeviceStatus> {
        &self.status
    }

    /// The one for what others get, if that is another sound.
    pub fn others_meter(&self) -> Option<&Entity<MeterView>> {
        self.others_meter.as_ref()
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
            self.dim_meter(cx);
            cx.notify();
        }
    }

    /// Lies down for a narrow page, or stands up.
    pub fn set_narrow(&mut self, narrow: bool, cx: &mut Context<Self>) {
        if self.narrow != narrow {
            self.narrow = narrow;
            let axis = axis_of(narrow);
            for meter in std::iter::once(&self.meter).chain(&self.others_meter) {
                meter.update(cx, |meter, cx| meter.set_axis(axis, cx));
            }
            cx.notify();
        }
    }

    fn set_fader(&mut self, mix: MixId, db: f32, cx: &mut Context<Self>) {
        self.act(cx, |mixer, id| mixer.set_fader(id, mix, db));
    }

    fn toggle_mute(&mut self, mix: MixId, cx: &mut Context<Self>) {
        if self.state.config.muted {
            self.act(cx, |mixer, id| Audio::let_into(mixer, id, mix));
            return;
        }
        let muted = !self.state.config.send(mix).muted;
        self.act(cx, |mixer, id| mixer.set_send_muted(id, mix, muted));
    }

    /// Ends every mute of a channel that is in no mix.
    fn unmute(&mut self, cx: &mut Context<Self>) {
        self.act(cx, Audio::unmute_channel);
    }

    /// Lets the user type a level in place of its number.
    fn type_level(&mut self, mix: MixId, window: &mut Window, cx: &mut Context<Self>) {
        let typing = Typing::open(
            decibels(self.state.config.send(mix).gain_db),
            window,
            cx,
            |this: &Self| this.typing.as_ref().map(|(_, typing)| typing),
            move |this, typed, enter, window, cx| {
                this.typing = None;
                if let Some(db) = typed.and_then(|typed| parse_level(&typed)) {
                    this.set_fader(mix, db, cx);
                }
                if enter {
                    this.focus.focus(window, cx);
                }
            },
        );
        self.typing = Some((mix, typing));
        cx.notify();
    }

    fn toggle_solo(&mut self, cx: &mut Context<Self>) {
        let solo = !self.state.config.solo;
        self.act(cx, |mixer, id| mixer.set_solo(id, solo));
        // It changes what the others are in.
        cx.emit(StripEvent::Rearranged);
    }

    fn toggle_link(&mut self, cx: &mut Context<Self>) {
        let linked = !self.state.config.linked;
        self.act(cx, |mixer, id| mixer.set_linked(id, linked));
    }

    /// Turns the voice changer on or off in this channel.
    fn toggle_voice(&mut self, cx: &mut Context<Self>) {
        let voice = &self.services.voice;
        let result = voice.set_on(self.id(), self.state.voice.is_none());
        report("The voice was not changed", result, &self.services);
        // Its effects are among those of the channel.
        cx.emit(StripEvent::Rearranged);
    }

    /// Opens the page with the voices at this channel.
    fn choose_voice(&self) {
        self.services.request(Request::OpenAt {
            page: VoiceChangerPage::ID.into(),
            part: format!("channel/{}", self.id()),
        });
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
        if self.state.is_soundboard() {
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
        if self.typing.is_some() {
            // What is typed is for the field.
            if stroke.key == "escape" {
                self.typing = None;
                self.focus.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if modifiers.control || modifiers.platform || modifiers.function {
            return;
        }
        if self.on_strip_key(stroke, window, cx) {
            return cx.stop_propagation();
        }
        match stroke {
            _ if builtin_keys::MUTE_MONITOR.pressed(stroke) => {
                self.toggle_mute(MixId::Monitor, cx);
            }
            _ if builtin_keys::MUTE_STREAM.pressed(stroke) => self.toggle_mute(MixId::Stream, cx),
            _ if builtin_keys::TOGGLE_MICROPHONE.pressed(stroke) => {
                self.toggle_mute(MixId::Microphone, cx);
            }
            _ if builtin_keys::SOLO_CHANNEL.pressed(stroke) => self.toggle_solo(cx),
            _ if builtin_keys::LINK_FADERS.pressed(stroke) => self.toggle_link(cx),
            _ if builtin_keys::OPEN_EFFECTS.pressed(stroke) => cx.emit(StripEvent::OpenEffects),
            _ if builtin_keys::TOGGLE_VOICE.pressed(stroke) => {
                // Once, however long it is held: it makes the effects anew each time.
                if !event.is_held {
                    self.toggle_voice(cx);
                }
            }
            _ if builtin_keys::REMOVE_CHANNEL.pressed(stroke) => self.remove(window, cx),
            _ => return,
        }
        cx.stop_propagation();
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
                MixId::Stream | MixId::Microphone => "stream-fader",
            },
            label,
            send.gain_db,
            text,
            Scale::LEVEL,
            axis,
        )
        .dimmed(!self.state.is_in(mix))
        .tab_index(1)
        .on_change(move |db, _, cx| {
            // Fails only when the channel is gone.
            let _ = this.update(cx, |this, cx| this.set_fader(mix, db, cx));
        })
    }

    /// The level as a number, which opens a field; with its unit where there is room.
    fn readout(&self, mix: MixId, unit: bool, cx: &Context<Self>) -> Stateful<Div> {
        let config = &self.state.config;
        let tokens = cx.tokens();
        let level = decibels(config.send(mix).gain_db);
        let id = match mix {
            MixId::Monitor => "monitor-level",
            MixId::Stream | MixId::Microphone => "stream-level",
        };
        value_button(
            id,
            format!("{}, {} level", config.name, mix_name(mix)),
            match unit {
                true => format!("{level} dB"),
                false => level,
            },
            match self.state.is_in(mix) {
                true => tokens.text_secondary,
                false => tokens.text_tertiary,
            },
            2,
            cx,
        )
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.type_level(mix, window, cx);
        }))
    }

    /// The field in place of the number of this mix.
    fn level_field(&self, mix: MixId) -> Option<AnyElement> {
        let (typed, typing) = self.typing.as_ref()?;
        let label = format!("{}, {} level", self.state.config.name, mix_name(mix));
        (*typed == mix).then(|| {
            let field = typing.field("level-input", label);
            div()
                .flex_1()
                .min_w_0()
                .keeps_field_menu()
                .child(field.text_size(u(text::SMALL)))
                .into_any_element()
        })
    }

    /// For one of [`MixId::FADERS`]; the microphone has [`Self::microphone_button`].
    fn mute_button(&self, mix: MixId, cx: &Context<Self>) -> IconToggle {
        let muted = self.state.is_muted(mix);
        let (id, key): (_, &BuiltinKey) = match mix {
            MixId::Monitor => ("monitor-mute", &builtin_keys::MUTE_MONITOR),
            MixId::Stream | MixId::Microphone => ("stream-mute", &builtin_keys::MUTE_STREAM),
        };
        let label = match (mix, muted) {
            (MixId::Monitor, false) => "Mute for you",
            (MixId::Monitor, true) => "Let yourself hear it",
            (_, false) => "Mute for the stream",
            (_, true) => "Let the stream hear it",
        };
        IconToggle::new(id, mute_icon(muted), label)
            .builtin_key(key, cx)
            .on(muted)
            .on_color(cx.tokens().danger)
            .tab_index(3)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_mute(mix, cx)))
    }

    /// Whether others hear the channel through the deck's microphone.
    fn microphone_button(&self, cx: &Context<Self>) -> IconToggle {
        let sent = !self.state.is_muted(MixId::Microphone);
        IconToggle::new("to-microphone", calls_icon(sent), calls_tip(&self.state))
            .name(format!("{}, heard in calls", self.state.config.name))
            .builtin_key(&builtin_keys::TOGGLE_MICROPHONE, cx)
            .on(sent)
            .tab_index(5)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(MixId::Microphone, cx)))
    }

    fn link_button(&self, cx: &Context<Self>) -> IconToggle {
        let linked = self.state.config.linked;
        let (icon, label) = match linked {
            true => ("link", "Move the faders separately"),
            false => ("unlink", "Move both faders together"),
        };
        IconToggle::new("link", icon, label)
            .builtin_key(&builtin_keys::LINK_FADERS, cx)
            .on(linked)
            .tab_index(4)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_link(cx)))
    }

    fn solo_button(&self, cx: &Context<Self>) -> IconToggle {
        let solo = self.state.config.solo;
        let label = match (solo, self.state.solo_scope) {
            (true, SoloScope::Monitor) => "Solo is on. Hear the other channels again",
            (true, SoloScope::Both) => "Solo is on. Let the others in again, also on the stream",
            (false, SoloScope::Monitor) => "Solo: hear only this. The stream is not changed",
            (false, SoloScope::Both) => "Solo: only this, also on the stream",
        };
        IconToggle::new("solo", "ear", label)
            .builtin_key(&builtin_keys::SOLO_CHANNEL, cx)
            .on(solo)
            .tab_index(6)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_solo(cx)))
    }

    fn effects_button(&self, cx: &Context<Self>) -> IconToggle {
        IconToggle::new("effects", "audio-waveform", "Effects")
            .builtin_key(&builtin_keys::OPEN_EFFECTS, cx)
            .count(self.state.effects)
            .tab_index(match self.narrow {
                true => 8,
                false => 7,
            })
            .on_click(cx.listener(|_, _, _, cx| cx.emit(StripEvent::OpenEffects)))
    }

    /// It stands before the effects, or in the head of a strip that stands.
    fn voice_button(&self, cx: &Context<Self>) -> IconToggle {
        let StripState {
            voice,
            chosen_voice,
            config,
            ..
        } = &self.state;
        IconToggle::new("voice", "drama", voice_tip(voice.as_ref(), chosen_voice))
            .name(format!("{}, voice changer", config.name))
            .builtin_key(&builtin_keys::TOGGLE_VOICE, cx)
            .on(voice.is_some())
            .tab_index(match self.narrow {
                true => 7,
                false => 8,
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_voice(cx)))
    }

    fn menu_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        Button::new("channel-menu")
            .ghost()
            .xsmall()
            .tab_index(9)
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
        let state = this.read(cx).state.clone();
        let config = state.config.clone();
        let quiet = cx.tokens().text_secondary;
        let source = this.clone();
        let item = |title: &'static str, key: &BuiltinKey| keyed_item(title, key.shown(cx));
        let rename = item("Rename\u{2026}", &builtin_keys::RENAME_CHANNEL);
        let effects = item("Effects", &builtin_keys::OPEN_EFFECTS);
        let voice = item("Voice changer", &builtin_keys::TOGGLE_VOICE);
        let solo = item("Solo", &builtin_keys::SOLO_CHANNEL);
        let for_user = item("Mute for you", &builtin_keys::MUTE_MONITOR);
        let for_stream = item("Mute for the stream", &builtin_keys::MUTE_STREAM);
        let in_calls = item("Heard in calls", &builtin_keys::TOGGLE_MICROPHONE);
        let link = item("Move both faders together", &builtin_keys::LINK_FADERS);
        let remove = keyed_danger("Remove\u{2026}", builtin_keys::REMOVE_CHANNEL.shown(cx));
        let menu = menu
            .item(does(
                this,
                rename.icon(icon("pencil", 14.0, quiet)),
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
                                this.choose_source(choice.clone(), cx);
                            }));
                        }
                        menu
                    },
                )
            });
        let menu = menu.when(
            matches!(config.source, SourceConfig::Device { .. }),
            |menu| {
                let item = DeviceStatus::menu_item(&this.read(cx).status, cx);
                menu.item(item.icon(icon("info", 14.0, quiet)))
            },
        );
        let menu = look_items(this, None, menu, window, cx)
            .separator()
            .item(does(this, effects, |_, _, cx| {
                cx.emit(StripEvent::OpenEffects);
            }))
            .item(does(
                this,
                voice.checked(state.voice.is_some()),
                |this, _, cx| this.toggle_voice(cx),
            ))
            .item(does(
                this,
                PopupMenuItem::new("Choose a voice\u{2026}"),
                |this, _, _| this.choose_voice(),
            ))
            .item(does(this, solo.checked(config.solo), |this, _, cx| {
                this.toggle_solo(cx);
            }))
            .item(does(
                this,
                for_user.checked(state.is_muted(MixId::Monitor)),
                |this, _, cx| this.toggle_mute(MixId::Monitor, cx),
            ))
            .item(does(
                this,
                for_stream.checked(state.is_muted(MixId::Stream)),
                |this, _, cx| this.toggle_mute(MixId::Stream, cx),
            ))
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
                in_calls.checked(!state.is_muted(MixId::Microphone)),
                |this, _, cx| this.toggle_mute(MixId::Microphone, cx),
            ))
            .item(does(this, link.checked(config.linked), |this, _, cx| {
                this.toggle_link(cx);
            }))
            .separator();
        move_items(this, menu, cx)
            .separator()
            .map(|menu| match state.is_soundboard() {
                true => menu.label("Belongs to the soundboard"),
                false => menu.item(does(this, remove, |this, window, cx| {
                    this.remove(window, cx)
                })),
            })
    }

    /// Records something else in this channel, and says which mixes it left because of that.
    fn choose_source(&mut self, source: SourceConfig, cx: &mut Context<Self>) {
        if source == self.state.config.source {
            return;
        }
        let audio = self.services.audio.clone();
        let is_loopback = is_loopback(&self.services, &source);
        let has_desktop = audio.has_desktop_beside(Some(self.id()));
        let before = self.state.config.clone();
        self.act(cx, |mixer, id| {
            set_source(mixer, id, source, is_loopback, has_desktop)
        });
        let now = &self.state.config;
        let has_left = |mix| !before.send(mix).muted && now.send(mix).muted;
        if MixId::ALL.into_iter().any(has_left) {
            let stream = match (has_desktop, now.stream.muted) {
                (true, _) => " The stream mix has it from the channel with the desktop.",
                (false, false) => " The stream mix has it.",
                (false, true) => "",
            };
            self.services.notify.info(
                format!("{} has what the computer plays now", now.name),
                format!(
                    "You hear that already, so the channel is muted for you. The virtual \
                     microphone does not get it, or the people of a call would hear \
                     themselves.{stream}"
                ),
            );
        }
        cx.emit(StripEvent::Rearranged);
    }

    fn title(&self, cx: &App) -> Div {
        let is_quiet = self.state.is_muted_everywhere() || self.state.silenced[0];
        title(&self.state.config, is_quiet, cx)
    }

    /// Where the sound comes from, or why there is none. A mute can be ended here.
    fn source_line(&self, cx: &Context<Self>) -> impl Styled + IntoElement + use<> {
        let tokens = cx.tokens();
        let muted = self.state.is_muted_everywhere();
        let (text, detail, color) = if muted {
            let detail = SharedString::from(self.state.unmute_label());
            ("Muted".into(), detail, tokens.danger)
        } else if let StreamState::Waiting(reason) = &self.state.stream {
            let reason = SharedString::from(reason.clone());
            ("No signal".into(), reason, tokens.danger)
        } else if self.state.silenced[0] {
            let why = "Another channel is on solo".into();
            ("Not on solo".into(), why, tokens.text_tertiary)
        } else {
            let source = self.state.source.clone();
            let detail = match self.state.volumes {
                Some([me, others]) => format!(
                    "On the Soundboard page: me {}, others {}. The faders here come after that",
                    percent(me),
                    percent(others)
                )
                .into(),
                None => source.clone(),
            };
            let text = self.state.before().map_or(source, Into::into);
            (text, detail, tokens.text_tertiary)
        };
        let label = match self.state.is_back_for_user_alone() {
            true => format!("Unmute {} for you", self.state.config.name),
            false => format!("Unmute {}", self.state.config.name),
        };
        div()
            .id(match muted {
                true => "unmute",
                false => "source",
            })
            .when(muted, |this| {
                this.role(Role::Button)
                    .aria_label(label)
                    .tab_index(3)
                    .cursor_pointer()
                    .hover(|style| style.text_color(tokens.text))
                    .active(|style| style.text_color(tokens.text_secondary))
                    .focus_visible(|style| style.underline())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.unmute(cx);
                    }))
            })
            .test_support()
            .min_w_0()
            .truncate()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(color)
            .steady_tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            .child(text)
    }

    /// Standing next to the others, with vertical faders.
    fn render_tall(&self, cx: &Context<Self>) -> Div {
        let config = &self.state.config;
        let channel_icon = config.icon.clone().unwrap_or_else(|| "audio-lines".into());
        let half = || div().flex_1().min_w_0().flex().justify_center();
        let field = MixId::FADERS
            .into_iter()
            .find_map(|mix| self.level_field(mix));
        let levels = div().h(u(18.0)).flex().items_center();
        let levels = match field {
            Some(field) => levels.child(field),
            None => levels
                .child(half().child(self.readout(MixId::Monitor, false, cx).test_support()))
                .child(note("dB", cx).flex_none())
                .child(half().child(self.readout(MixId::Stream, false, cx).test_support())),
        };
        let head = |mix| {
            div().w(u(THICKNESS)).flex().justify_center().child(icon(
                mix_icon(mix),
                12.0,
                cx.tokens().text_tertiary,
            ))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(tall_header(
                header(self, cx),
                icon(&channel_icon, 16.0, color_of(config, cx)),
                div()
                    .flex()
                    .items_center()
                    .child(self.status.clone())
                    .child(self.voice_button(cx))
                    .child(self.menu_button(cx)),
                self.title(cx),
                self.source_line(cx),
            ))
            .child(
                // Which fader is for which mix, with the icons of the masters.
                div()
                    .h(u(HEAD))
                    .flex()
                    .items_end()
                    .justify_center()
                    .gap(u(4.0))
                    .child(head(MixId::Monitor))
                    .child(div().w(u(super::meter::THICKNESS)))
                    .children(
                        (self.others_meter.as_ref()).map(|_| div().w(u(super::meter::THICKNESS))),
                    )
                    .child(head(MixId::Stream)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(u(96.0))
                    .pt(u(4.0))
                    .pb(u(8.0))
                    .flex()
                    .justify_center()
                    .gap(u(4.0))
                    .child(self.fader(MixId::Monitor, Axis::Vertical, cx))
                    .child(div().h_full().py(u(6.0)).child(self.meter.clone()))
                    // Each next to its fader.
                    .children(
                        (self.others_meter.clone())
                            .map(|meter| div().h_full().py(u(6.0)).child(meter)),
                    )
                    .child(self.fader(MixId::Stream, Axis::Vertical, cx)),
            )
            .child(levels)
            .child(
                div()
                    .mt(u(2.0))
                    .flex()
                    .child(half().child(self.mute_button(MixId::Monitor, cx)))
                    .child(self.link_button(cx))
                    .child(half().child(self.mute_button(MixId::Stream, cx))),
            )
            .child(
                div()
                    .mt(u(8.0))
                    .flex()
                    .justify_center()
                    .child(self.microphone_button(cx))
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
                .child(
                    div()
                        .w(u(IconToggle::SIZE))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(icon(mix_icon(mix), 14.0, cx.tokens().text_tertiary)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.fader(mix, Axis::Horizontal, cx)),
                )
                .child(div().w(u(FLAT_LEVEL)).flex_none().child(
                    self.level_field(mix).unwrap_or_else(|| {
                        self.readout(mix, true, cx)
                            .text_right()
                            .test_support()
                            .into_any_element()
                    }),
                ))
                .child(self.mute_button(mix, cx))
        };
        let level = |meter: &Entity<MeterView>| {
            div()
                .pl(u(IconToggle::SIZE + 14.0))
                .pr(u(FLAT_LEVEL + IconToggle::SIZE + 22.0))
                .child(meter.clone())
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
                        header(self, cx)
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
                                    .child(icon(&channel_icon, 16.0, color_of(config, cx))),
                            )
                            .map(|this| match self.state.is_named_after_source() {
                                true => this.child(self.title(cx).truncate().flex_1()),
                                false => this
                                    .child(
                                        self.title(cx).truncate().flex_none().max_w(relative(0.6)),
                                    )
                                    .child(self.source_line(cx).flex_1()),
                            }),
                    )
                    .child(self.status.clone())
                    .child(self.link_button(cx))
                    .child(self.microphone_button(cx))
                    .child(self.solo_button(cx))
                    .child(self.voice_button(cx))
                    .child(self.effects_button(cx))
                    .child(self.menu_button(cx)),
            )
            .child(row(MixId::Monitor))
            .child(level(&self.meter))
            .children(self.others_meter.as_ref().map(level))
            .child(row(MixId::Stream))
    }
}

/// Whether an input is offered as the source of a channel. The monitors of PulseAudio are not: there
/// the routing puts applications on channels.
fn is_offered(device: &DeviceInfo) -> bool {
    !device.is_loopback || device.is_system_sound()
}

/// The icon of what an input records: a microphone, or something the computer plays.
pub fn input_icon(source: &SourceConfig, is_loopback: bool) -> &'static str {
    match Played::of(source, is_loopback) {
        Some(Played::Program) => "app-window",
        Some(Played::Everything) => "monitor",
        None => "mic",
    }
}

/// What an input records of the computer itself.
enum Played {
    /// One program.
    Program,
    /// The desktop, or all that plays on an output.
    Everything,
}

impl Played {
    /// `is_loopback` is what the list of devices says of it. The names tell it on Windows without the
    /// list, which may not have a program that is silent.
    fn of(source: &SourceConfig, is_loopback: bool) -> Option<Self> {
        let id = match source {
            SourceConfig::Device {
                device: DeviceSelection::Id(id),
            } => id.as_str(),
            _ => "",
        };
        if id.starts_with("wasapi-process:") {
            return Some(Self::Program);
        }
        let is_everything =
            is_loopback || id == deck_audio::DESKTOP_SOUND || id.starts_with("wasapi:{0.0.0.");
        is_everything.then_some(Self::Everything)
    }
}

/// Whether the list of devices says that this input is something the computer plays.
pub fn is_loopback(services: &Services, source: &SourceConfig) -> bool {
    let SourceConfig::Device { device } = source else {
        return false;
    };
    let devices = services.audio.foreign_devices();
    let input = devices.resolve(Direction::Input, device);
    input.is_some_and(|input| input.is_loopback)
}

/// The mixes that a channel with this source must not be in. `is_loopback` is what the list of
/// devices says of it, and `has_desktop` tells whether another channel brings everything that the
/// computer plays into the stream mix.
///
/// What the computer plays is not in the monitor mix, because the user hears it already, nor in the
/// microphone, because the people of a call would hear themselves. It is in the stream mix once.
fn unwanted_sends(source: &SourceConfig, is_loopback: bool, has_desktop: bool) -> &'static [MixId] {
    match (Played::of(source, is_loopback), has_desktop) {
        (None, _) => &[],
        (Some(_), false) => &[MixId::Microphone, MixId::Monitor],
        (Some(_), true) => &[MixId::Microphone, MixId::Monitor, MixId::Stream],
    }
}

/// Gives a channel another source, after it was taken out of the mixes that must not have it; see
/// [`unwanted_sends`]. Otherwise the mixes stay as the user set them.
fn set_source(
    mixer: &MixerHandle,
    id: ChannelId,
    source: SourceConfig,
    is_loopback: bool,
    has_desktop: bool,
) -> Result<(), AudioError> {
    for mix in unwanted_sends(&source, is_loopback, has_desktop) {
        mixer.set_send_muted(id, *mix, true)?;
    }
    mixer.set_source(id, source)
}

/// A new channel that records this input, in the mixes that may have it. For the other arguments see
/// [`unwanted_sends`].
pub fn input_channel(
    name: &str,
    source: SourceConfig,
    is_loopback: bool,
    has_desktop: bool,
) -> ChannelConfig {
    let mut channel = ChannelConfig::new(name, source);
    channel.icon = Some(input_icon(&channel.source, is_loopback).into());
    let unwanted = unwanted_sends(&channel.source, is_loopback, has_desktop);
    channel.monitor.muted = unwanted.contains(&MixId::Monitor);
    channel.stream.muted = unwanted.contains(&MixId::Stream);
    channel.to_microphone = !unwanted.contains(&MixId::Microphone);
    channel
}

/// What a channel can record: every input that is offered and not the deck's own, and what is chosen
/// now.
pub fn sources(services: &Services, current: &SourceConfig) -> Vec<(SharedString, SourceConfig)> {
    let devices = services.audio.foreign_devices();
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
            .filter(|device| is_offered(device))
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
        source if source.is_split() => "Soundboard".into(),
        SourceConfig::Push { key } if key.starts_with("discord") => "Discord".into(),
        SourceConfig::Push { .. } => "Rizzy Deck".into(),
        SourceConfig::Tone { .. } => "Test tone".into(),
        SourceConfig::Device { device } => {
            let status = mixer.map(|mixer| mixer.stream_status(Endpoint::Channel(config.id)).state);
            match (status, device) {
                (Some(StreamState::Running { name, .. }), _) => name.into(),
                (_, DeviceSelection::Id(id)) => id.name().to_owned().into(),
                (_, DeviceSelection::Default) => "Default input".into(),
                (_, DeviceSelection::DefaultLoopback) => "Default output".into(),
                (_, DeviceSelection::None) => "No source".into(),
            }
        }
    }
}

/// The effects of a channel or a mix that are not bypassed, without those of the voice changer.
pub fn active_effects(services: &Services, target: ChainTarget) -> usize {
    let voice = services.voice.nodes(target);
    let count = services
        .audio
        .with_chain(target, |chain| match chain.is_enabled() {
            true => {
                let own = chain.nodes().iter().filter(|node| !node.bypassed);
                own.filter(|node| !voice.contains(&node.id)).count()
            }
            false => 0,
        });
    count.unwrap_or_default()
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        frame(self, cx)
            .on_key_down(cx.listener(Self::on_key))
            .child(match self.narrow {
                true => self.render_flat(cx),
                false => self.render_tall(cx),
            })
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |this, window, cx| this.focus.focus(window, cx),
                Self::menu,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn state(name: &str, key: &str) -> StripState {
        let config = ChannelConfig::new(name, SourceConfig::push(key));
        StripState {
            source: source_name(&config, None, None),
            config,
            place: Place::default(),
            route: None,
            effects: 0,
            voice: None,
            chosen_voice: "Robot".into(),
            stream: StreamState::Idle,
            silenced: [false; MixId::COUNT],
            solo_scope: SoloScope::Monitor,
            volumes: None,
        }
    }

    /// The state is there without the color.
    #[test]
    fn the_microphone_shows_and_says_whether_calls_hear_the_channel() {
        assert_eq!([true, false].map(calls_icon), ["mic", "mic-off"]);
        let mut state = state("Soundboard", deck_audio::SPLIT_KEY);
        state.volumes = Some([0.0, 1.0]);
        state.config.to_microphone = true;
        assert!(calls_tip(&state).starts_with("Calls hear this channel."));
        // The switch is on, and there is something else.
        state.volumes = Some([1.0, 0.0]);
        assert!(calls_tip(&state).starts_with("On, but Others is at 0 %"));
        state.silenced = [true, false, false];
        assert!(calls_tip(&state).starts_with("On, but Others is at 0 %"));
        state.silenced = [true; MixId::COUNT];
        assert!(calls_tip(&state).starts_with("On, but calls hear only the channel on solo."));
        state.config.to_microphone = false;
        assert!(calls_tip(&state).starts_with("Calls do not hear this channel."));
    }

    #[test]
    fn the_button_says_which_voice_there_is() {
        let of = |name: &str, is_kept| {
            let name = name.to_owned();
            voice_tip(Some(&ChannelVoice { name, is_kept }), "Robot")
        };
        assert_eq!(voice_tip(None, "Robot"), "Voice changer: turn on Robot");
        assert_eq!(
            of("Robot", false),
            "Voice changer: Robot. Click to turn it off"
        );
        assert_eq!(
            of("Ghost", true),
            "Voice changer: Ghost. No room for Robot: remove some effects"
        );
    }

    #[test]
    fn unmute_says_for_whom() {
        let mut own = state("Soundboard", deck_audio::SPLIT_KEY);
        own.config.muted = true;
        own.config.to_microphone = true;
        assert_eq!(own.unmute_label(), "Unmute");
        own.config.to_microphone = false;
        assert_eq!(own.unmute_label(), "Unmute");
        own.config.stream.muted = true;
        assert!(own.unmute_label().starts_with("Unmute for you."));
        let mut other = state("Discord call", "discord.call");
        other.config.stream.muted = true;
        assert_eq!(other.unmute_label(), "Unmute");
    }

    #[test]
    fn what_the_computer_plays_is_offered_where_it_is_the_only_way() {
        let device = |id: &str, is_loopback| DeviceInfo {
            id: deck_audio::DeviceId::new(id),
            name: "a".into(),
            direction: Direction::Input,
            is_default: false,
            is_loopback,
            format: None,
        };
        assert!(is_offered(&device("pulseaudio:mic", false)));
        assert!(!is_offered(&device("pulseaudio:speakers.monitor", true)));
        assert!(is_offered(&device(deck_audio::DESKTOP_SOUND, true)));
        let icon = |id: &str| {
            let device = DeviceSelection::Id(deck_audio::DeviceId::new(id));
            input_icon(&SourceConfig::Device { device }, false)
        };
        assert_eq!(icon(deck_audio::DESKTOP_SOUND), "monitor");
        assert_eq!(icon("wasapi-process:game.exe"), "app-window");
        assert_eq!(icon("wasapi:{0.0.1.00000000}.{a}"), "mic");
        assert_eq!(input_icon(&SourceConfig::default_input(), false), "mic");
    }

    #[test]
    fn the_source_is_left_out_where_the_name_says_it() {
        let own = state("Soundboard", deck_audio::SPLIT_KEY);
        assert!(own.is_named_after_source());
        assert!(!state("Horns", deck_audio::SPLIT_KEY).is_named_after_source());
        assert!(!state("Discord call", "discord.call").is_named_after_source());
        // So is what the page of the soundboard does before it.
        let mut other = own.clone();
        other.volumes = Some([1.0, 1.0]);
        assert!(other.is_named_after_source());
        other.volumes = Some([0.0, 1.0]);
        assert_eq!(other.before().as_deref(), Some("Me 0 %"));
        other.volumes = Some([0.0, 0.6]);
        assert_eq!(other.before().as_deref(), Some("0 % / 60 %"));
        assert!(!other.is_named_after_source());
        // What is wrong with it has to be said.
        let mut other = own.clone();
        other.config.muted = true;
        assert!(!other.is_named_after_source());
        let mut other = own.clone();
        other.silenced[0] = true;
        assert!(!other.is_named_after_source());
        let mut other = own;
        other.stream = StreamState::Waiting("gone".into());
        assert!(!other.is_named_after_source());
    }

    #[test]
    fn a_call_does_not_hear_itself_in_a_new_channel() {
        let made_from = |id: &str, is_loopback, has_desktop| {
            let device = DeviceSelection::Id(deck_audio::DeviceId::new(id));
            let source = SourceConfig::Device { device };
            let channel = input_channel("a", source, is_loopback, has_desktop);
            let (monitor, stream) = (!channel.monitor.muted, !channel.stream.muted);
            [monitor, stream, channel.to_microphone]
        };
        let made = |id: &str, has_desktop| made_from(id, false, has_desktop);
        // On macOS the sound of an output has the name of the output.
        let speakers = made_from("coreaudio:speakers", true, false);
        assert_eq!(speakers, [false, true, false]);
        for played in [
            deck_audio::DESKTOP_SOUND,
            "wasapi:{0.0.0.00000000}.{speakers}",
            "wasapi-process:discord.exe",
            "wasapi-process:game.exe",
        ] {
            assert_eq!(made(played, false), [false, true, false], "{played}");
            // Not twice in the stream.
            assert_eq!(made(played, true), [false, false, false], "{played}");
        }
        for microphone in ["wasapi:{0.0.1.00000000}.{mic}", "pulseaudio:mic"] {
            assert_eq!(made(microphone, true), [true; 3], "{microphone}");
        }
    }

    #[test]
    fn a_microphone_that_becomes_the_desktop_leaves_the_call() {
        let offline = deck_audio::OfflineMixer::new(deck_audio::EngineConfig::default()).unwrap();
        let mixer = offline.handle();
        let on = |id: &str| SourceConfig::Device {
            device: DeviceSelection::Id(deck_audio::DeviceId::new(id)),
        };
        let microphone = input_channel("a", on("pulseaudio:mic"), false, false);
        let sends = |id| {
            let channel = mixer.channel(id).unwrap();
            MixId::ALL.map(|mix| !channel.send(mix).muted)
        };
        let only = |mixes: &[MixId]| MixId::ALL.map(|mix| mixes.contains(&mix));
        for (has_desktop, left) in [(false, &[MixId::Stream][..]), (true, &[])] {
            let id = mixer.add_channel(microphone.clone()).unwrap();
            assert_eq!(sends(id), [true; 3]);
            // Another microphone changes nothing.
            set_source(&mixer, id, on("pulseaudio:line"), false, has_desktop).unwrap();
            assert_eq!(sends(id), [true; 3]);
            let desktop = on(deck_audio::DESKTOP_SOUND);
            set_source(&mixer, id, desktop.clone(), true, has_desktop).unwrap();
            assert_eq!(mixer.channel(id).unwrap().source, desktop);
            assert_eq!(sends(id), only(left), "{has_desktop}");
            // What the user mutes stays muted.
            set_source(&mixer, id, on("pulseaudio:mic"), false, has_desktop).unwrap();
            assert_eq!(sends(id), only(left));
        }
    }
}
