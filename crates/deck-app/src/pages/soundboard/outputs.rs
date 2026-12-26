//! Who hears the sounds: the volumes, and whether the virtual microphone works.

use super::SoundboardPage;
use super::level;
use super::look::Named as _;
use crate::services::{Audio, AudioServiceError, Request, ServiceError, ServiceId, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::{icon, percent};
use deck_audio::{ChannelConfig, DeviceSelection, Endpoint, MixId, SoloScope, StreamState};
use deck_routing::{DeckDevice, RoutingConfig};
use deck_soundboard::{SoundboardSettings, Target};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The width of the page, in design pixels, from which the bar has room for everything.
const WIDE_BAR: f32 = 800.0;

/// What leads out of a problem.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Way {
    /// Puts the soundboard into a mix: the microphone for others, the monitor for the user.
    Send(MixId),
    /// Ends the mute of a whole mix, or turns it up from silence.
    OpenMix(MixId),
    /// Plays the microphone mix into the virtual microphone.
    Connect,
    /// Plays the monitor mix on the default output.
    DefaultOutput,
    /// Lets the other channels be heard again.
    EndSolo,
    /// Unmutes the virtual microphone, and the user with it.
    UnmuteSystem,
    /// Sets a volume of the soundboard to 100 percent.
    Full(Volume),
    /// A switch in the settings, by its id.
    Switch(&'static str, &'static str),
    /// A setting to look at, by its id.
    Setting(&'static str, &'static str),
    /// A page, by its id.
    Page(&'static str, &'static str),
}

impl Way {
    const MIXER: Self = Self::Page("mixer", "Open the mixer");
    const ROUTING: Self = Self::Setting("routing.enabled", "Open routing settings");

    const fn label(self) -> &'static str {
        match self {
            Self::Send(MixId::Monitor) => "Let me hear sounds",
            Self::Send(_) => "Send sounds to the microphone",
            Self::OpenMix(MixId::Monitor) => "Turn on the monitor mix",
            Self::OpenMix(_) => "Turn on the microphone mix",
            Self::Connect => "Connect the microphone",
            Self::DefaultOutput => "Use the default output",
            Self::EndSolo => "End solo",
            Self::UnmuteSystem => "Unmute",
            Self::Full(_) => "Set to 100 %",
            Self::Switch(_, label) | Self::Setting(_, label) | Self::Page(_, label) => label,
        }
    }

    fn go(self, cx: &App) {
        let services = Services::global(cx);
        match self {
            Self::Switch(id, _) => {
                if let Err(error) = services.settings.set_value(id, true) {
                    (services.notify).error("The setting was not changed", error);
                }
            }
            Self::Setting(id, _) => services.request(Request::OpenSetting(Some(id.into()))),
            Self::Page(id, _) => services.request(Request::OpenPage(id.into())),
            Self::Full(volume) => volume.write(1.0, cx),
            Self::UnmuteSystem => {
                // It waits for the audio system.
                let services = services.clone();
                cx.background_spawn(async move {
                    if let Err(error) = services.routing.unmute_sounds() {
                        (services.notify).error("The microphone was not unmuted", error);
                    }
                })
                .detach();
            }
            Self::Send(_)
            | Self::OpenMix(_)
            | Self::Connect
            | Self::DefaultOutput
            | Self::EndSolo => {
                if let Err(error) = self.change_mixer(&services.audio) {
                    services.notify.error("The mixer was not changed", error);
                }
            }
        }
    }

    /// The ways that lead through the mixer.
    fn change_mixer(self, audio: &Audio) -> Result<(), AudioServiceError> {
        let mixer = audio.mixer()?;
        match self {
            Self::Send(mix) => {
                let target = match mix {
                    MixId::Monitor => Target::Monitor,
                    MixId::Stream | MixId::Microphone => Target::Microphone,
                };
                let Some(id) = audio.soundboard_channel(target) else {
                    return Ok(());
                };
                if let Some(channel) = mixer.channel(id)
                    && is_silent(channel.send(mix).gain_db)
                {
                    // The other fader stays where it is: moved by as much, it would be very loud.
                    mixer.set_linked(id, false)?;
                    let result = mixer.set_fader(id, mix, 0.0);
                    mixer.set_linked(id, channel.linked)?;
                    result?;
                }
                Audio::let_into(&mixer, id, mix)?;
            }
            Self::OpenMix(mix) => {
                if is_silent(mixer.config().mix(mix).gain_db) {
                    mixer.set_mix_fader(mix, 0.0)?;
                }
                mixer.set_mix_muted(mix, false)?;
            }
            Self::Connect => audio.connect_microphone()?,
            Self::DefaultOutput => {
                mixer.select_output(MixId::Monitor, DeviceSelection::Default)?;
            }
            Self::EndSolo => {
                for channel in mixer.config().channels.iter().filter(|c| c.solo) {
                    mixer.set_solo(channel.id, false)?;
                }
            }
            Self::UnmuteSystem
            | Self::Full(_)
            | Self::Switch(..)
            | Self::Setting(..)
            | Self::Page(..) => {}
        }
        Ok(())
    }
}

/// Something that keeps sounds from being heard.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Problem {
    pub text: SharedString,
    pub fix: Option<SharedString>,
    pub way: Way,
    /// What the system says about it, for the log.
    reason: Option<String>,
}

impl Problem {
    fn new(text: impl Into<SharedString>, way: Way) -> Self {
        Self {
            text: text.into(),
            fix: None,
            way,
            reason: None,
        }
    }

    fn fix(mut self, fix: impl Into<SharedString>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    fn of(error: ServiceError, way: Way) -> Self {
        match error {
            ServiceError::Unavailable { problem, fix, .. } => Self {
                fix: fix.map(Into::into),
                ..Self::new(problem, way)
            },
            other => Self::new(format!("{other}."), way),
        }
    }
}

const SOLO: &str = "Another channel is on solo in the mixer, so the soundboard is silent.";

/// Whether a fader is at the bottom.
fn is_silent(db: f32) -> bool {
    db <= deck_audio::gain::MIN_DB
}

/// The volume that silences sounds for one side, if one does.
fn turned_down(levels: &SoundboardSettings, side: Volume) -> Option<Problem> {
    let volume = [Volume::All, side]
        .into_iter()
        .find(|volume| volume.of(levels) <= 0.0)?;
    let text = format!("The volume of {} is at 0 %.", volume.name());
    Some(Problem::new(text, Way::Full(volume)))
}

/// What works of the way to the ears.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Outputs {
    /// Why nothing is heard at all.
    pub mixer: Option<Problem>,
    /// Why others hear nothing, while the mixer runs.
    pub microphone: Option<Problem>,
    /// Why the user hears nothing, while the mixer runs.
    pub ears: Option<Problem>,
}

impl Outputs {
    pub fn look(services: &Services) -> Self {
        let mixer = match services.audio.mixer() {
            Ok(mixer) => mixer,
            Err(ServiceError::Starting(_)) => return Self::default(),
            Err(error) => {
                let problem = match error {
                    ServiceError::Off(_) => Problem::new(
                        "The mixer is switched off, so no sound is heard.",
                        Way::Switch("audio.enabled", "Switch on the mixer"),
                    ),
                    error => Problem::of(error, Way::MIXER),
                };
                return Self {
                    mixer: Some(problem),
                    ..Self::default()
                };
            }
        };
        let config = mixer.config();
        let levels = services.settings.get::<SoundboardSettings>();
        let channel_of = |target| {
            let id = services.audio.soundboard_channel(target)?;
            config.channel(id)
        };
        let is_in = |channel: &ChannelConfig, mix| {
            let send = channel.send(mix);
            !channel.muted && !send.muted && !is_silent(send.gain_db)
        };
        let has_solo = config.channels.iter().any(|channel| channel.solo);
        let is_shut_out = |channel: &ChannelConfig, mix| {
            let counts = config.solo_scope == SoloScope::Both || mix == MixId::Monitor;
            has_solo && counts && !channel.solo
        };
        // Why the soundboard is not heard in a mix. Either channel will do: the one that is there for this
        // side, or the other one if the user has let it in.
        let silence_in = |mix| {
            let (targets, text) = match mix {
                MixId::Monitor => (
                    [Target::Monitor, Target::Microphone],
                    "The soundboard is muted for you in the mixer.",
                ),
                MixId::Stream | MixId::Microphone => (
                    [Target::Microphone, Target::Monitor],
                    "Sounds are not sent to the virtual microphone, so calls do not hear them.",
                ),
            };
            let mut heard: Vec<_> = (targets.into_iter())
                .filter_map(|target| Some((target, channel_of(target)?)))
                .filter(|(_, channel)| is_in(channel, mix))
                .collect();
            if heard.is_empty() {
                return Some(match channel_of(targets[0]) {
                    Some(_) => Problem::new(text, Way::Send(mix)),
                    None => Problem::new("The soundboard has no channel in the mixer.", Way::MIXER),
                });
            }
            heard.retain(|(_, channel)| !is_shut_out(channel, mix));
            if heard.is_empty() {
                return Some(Problem::new(SOLO, Way::EndSolo));
            }
            let mut quiet = heard.iter().map(|(target, _)| {
                let side = match target {
                    Target::Monitor => Volume::Me,
                    Target::Microphone => Volume::Others,
                };
                turned_down(&levels, side)
            });
            // The first is what the user turned down; one that is heard is enough.
            let first = quiet.next().flatten()?;
            quiet.all(|other| other.is_some()).then_some(first)
        };
        let microphone = (|| {
            let routing: RoutingConfig = services.settings.get();
            if !routing.enabled {
                return Some(Problem::new(
                    "The virtual audio devices are switched off.",
                    Way::Switch("routing.enabled", "Switch on virtual devices"),
                ));
            }
            if !routing.microphone_device {
                return Some(Problem::new(
                    "The virtual microphone is switched off.",
                    Way::Switch("routing.microphone_device", "Switch on the microphone"),
                ));
            }
            match services.routing.status() {
                Ok(()) => {}
                Err(ServiceError::Starting(_)) => return None,
                Err(error) => return Some(Problem::of(error, Way::ROUTING)),
            }
            if !(services.routing.devices()).contains(&DeckDevice::Microphone) {
                let known = services.diagnostics.of(ServiceId::Routing);
                return Some(match known.into_iter().next() {
                    Some(known) => Problem {
                        fix: known.fix.map(Into::into),
                        ..Problem::new(known.problem, Way::ROUTING)
                    },
                    None => Problem::new("There is no virtual microphone yet.", Way::ROUTING),
                });
            }
            if services.routing.microphone_mute().blocks_sounds {
                let text = "The microphone is muted in the system, so calls do not hear sounds.";
                let can_pass = services.routing.can_pass_mute();
                let fix = match (routing.sounds_while_muted, can_pass) {
                    (false, true) => {
                        "This unmutes your voice as well. To mute only that, let sounds and routes \
                         stay on in the routing settings."
                    }
                    (false, false) => {
                        "This unmutes your voice as well. To mute only that, let sounds and routes \
                         stay on in the routing settings, and use the microphone mute of Rizzy Deck."
                    }
                    (true, false) => {
                        "This unmutes your voice as well. To mute only that, use the microphone mute \
                         of Rizzy Deck."
                    }
                    (true, true) => "This unmutes your voice as well.",
                };
                return Some(Problem::new(text, Way::UnmuteSystem).fix(fix));
            }
            let is_apart = |feed| config.microphone.device != DeviceSelection::Id(feed);
            if config.microphone.device == DeviceSelection::None
                || services.audio.microphone_feed().is_some_and(is_apart)
            {
                let text = "The microphone mix does not go to the virtual microphone.";
                return Some(Problem::new(text, Way::Connect));
            }
            if config.microphone.muted || is_silent(config.microphone.gain_db) {
                let text = match config.microphone.muted {
                    true => "The microphone mix is muted.",
                    false => "The microphone mix is turned down all the way.",
                };
                return Some(Problem::new(text, Way::OpenMix(MixId::Microphone)));
            }
            if let Some(problem) = silence_in(MixId::Microphone) {
                return Some(problem);
            }
            match mixer.stream_status(Endpoint::Mix(MixId::Microphone)).state {
                StreamState::Waiting(reason) => {
                    let text = "The mixer is not connected to the virtual microphone yet.";
                    let fix = "It keeps trying. If this stays, look in the mixer what is wrong with the \
                               output of the microphone mix.";
                    Some(Problem {
                        reason: Some(reason),
                        ..Problem::new(text, Way::MIXER).fix(fix)
                    })
                }
                StreamState::Idle | StreamState::Running { .. } => None,
            }
        })();
        let ears = (|| {
            if config.monitor.device == DeviceSelection::None {
                let text = "The monitor mix has no output, so you do not hear sounds.";
                return Some(Problem::new(text, Way::DefaultOutput));
            }
            if config.monitor.muted || is_silent(config.monitor.gain_db) {
                let text = match config.monitor.muted {
                    true => "The monitor mix is muted, so you do not hear sounds.",
                    false => "The monitor mix is turned down all the way.",
                };
                return Some(Problem::new(text, Way::OpenMix(MixId::Monitor)));
            }
            if let Some(problem) = silence_in(MixId::Monitor) {
                return Some(problem);
            }
            match mixer.stream_status(Endpoint::Mix(MixId::Monitor)).state {
                StreamState::Waiting(reason) => {
                    let text = "The output of the monitor mix is not available, so you do not hear \
                                sounds.";
                    let way = match config.monitor.device {
                        DeviceSelection::Id(_) => Way::DefaultOutput,
                        _ => Way::MIXER,
                    };
                    Some(Problem {
                        reason: Some(reason),
                        ..Problem::new(text, way)
                    })
                }
                StreamState::Idle | StreamState::Running { .. } => None,
            }
        })();
        Self {
            mixer: None,
            microphone,
            ears,
        }
    }

    /// Writes down what is of no use to the user.
    pub fn log(&self) {
        for problem in [&self.microphone, &self.ears].into_iter().flatten() {
            if let Some(reason) = &problem.reason {
                log::info!("{} The system says: {reason}.", problem.text);
            }
        }
    }
}

/// Who hears sounds now.
struct Hearing {
    icon: &'static str,
    text: &'static str,
    /// The same for a screen reader.
    label: SharedString,
}

impl Outputs {
    fn hearing(&self) -> Hearing {
        let (icon, text) = match (&self.mixer, &self.microphone, &self.ears) {
            (Some(_), ..) => ("volume-x", "Nobody hears sounds"),
            (_, Some(_), Some(_)) => ("volume-x", "Nobody hears sounds"),
            (_, Some(_), None) => ("mic-off", "Only you hear sounds"),
            (_, None, Some(_)) => ("volume-x", "Only others hear sounds"),
            (_, None, None) => ("mic", "Virtual microphone is on"),
        };
        let problems = self.problems();
        let label = match problems.is_empty() {
            true => "Others hear sounds through the virtual microphone".to_owned(),
            false => {
                let problems: Vec<_> = problems.iter().map(|it| it.text.as_ref()).collect();
                format!("{text}: {}", problems.join(" "))
            }
        };
        Hearing {
            icon,
            text,
            label: label.into(),
        }
    }

    /// Everything that keeps somebody from hearing sounds, each thing once.
    fn problems(&self) -> Vec<Problem> {
        let all = [&self.mixer, &self.microphone, &self.ears];
        let mut problems: Vec<Problem> = all.into_iter().flatten().cloned().collect();
        problems.dedup_by(|a, b| a.way == b.way);
        problems
    }
}

/// One of the volumes in the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Volume {
    All,
    Me,
    Others,
}

impl Volume {
    const EVERY: [Self; 3] = [Self::All, Self::Me, Self::Others];

    const fn title(self) -> &'static str {
        match self {
            Self::All => "All sounds",
            Self::Me => "What I hear",
            Self::Others => "What others hear",
        }
    }

    /// The name in the middle of a sentence.
    const fn name(self) -> &'static str {
        match self {
            Self::All => "all sounds",
            Self::Me => "what I hear",
            Self::Others => "what others hear",
        }
    }

    /// The name in the bar.
    const fn short(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Me => "Me",
            Self::Others => "Others",
        }
    }

    fn field(self, settings: &mut SoundboardSettings) -> &mut f64 {
        match self {
            Self::All => &mut settings.volume,
            Self::Me => &mut settings.monitor_volume,
            Self::Others => &mut settings.microphone_volume,
        }
    }

    fn of(self, settings: &SoundboardSettings) -> f64 {
        match self {
            Self::All => settings.volume,
            Self::Me => settings.monitor_volume,
            Self::Others => settings.microphone_volume,
        }
    }

    fn read(self, cx: &App) -> f64 {
        self.of(&Services::global(cx).settings.get::<SoundboardSettings>())
    }

    fn write(self, level: f64, cx: &App) {
        if self.read(cx) != level {
            let services = Services::global(cx);
            let change = |all: &mut SoundboardSettings| *self.field(all) = level;
            if let Err(error) = services.settings.update(change) {
                services.notify.error("The volume was not changed", error);
            }
        }
    }
}

/// The sliders of the three volumes.
pub(super) struct Volumes {
    sliders: [Entity<SliderState>; 3],
    /// Of the popover that has them on a narrow page.
    scroll: ScrollHandle,
}

impl Volumes {
    pub fn new(cx: &mut Context<SoundboardPage>) -> Self {
        let sliders = Volume::EVERY.map(|volume| {
            let level = volume.read(cx) as f32;
            let slider = cx.new(|_| level::state(level));
            cx.subscribe(&slider, move |_, _, event, cx| {
                let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
                // The slider counts in single precision.
                let level = (f64::from(value.start()) * 100.0).round() / 100.0;
                volume.write(level, cx);
                cx.notify();
            })
            .detach();
            slider
        });
        Self {
            sliders,
            scroll: ScrollHandle::new(),
        }
    }

    /// Follows a change that was made elsewhere.
    pub fn sync(&self, window: &mut Window, cx: &mut Context<SoundboardPage>) {
        for (volume, slider) in Volume::EVERY.into_iter().zip(&self.sliders) {
            let level = volume.read(cx) as f32;
            if (slider.read(cx).value().start() - level).abs() > 0.004 {
                slider.update(cx, |slider, cx| slider.set_value(level, window, cx));
            }
        }
    }

    fn slider(&self, volume: Volume, cx: &App) -> impl IntoElement + use<> {
        level::slider(
            &self.sliders[volume as usize],
            format!("Volume of {}", volume.name()).into(),
            move |_, cx| volume.write(1.0, cx),
            cx,
        )
    }

    /// The volume in the bar; `long` with its value.
    fn in_bar(&self, volume: Volume, long: bool, cx: &App) -> impl IntoElement + use<> {
        let quiet = cx.tokens().text_secondary;
        let percent = percent(volume.read(cx));
        let tooltip = format!(
            "Volume of {}: {percent}. Double-click for 100 %.",
            volume.name()
        );
        div()
            .id(volume.title())
            .test_support()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_size(u(text::SMALL))
            .text_color(quiet)
            .steady_tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(volume.short())
            .child(
                div()
                    .w(u(if long { 80.0 } else { 64.0 }))
                    .child(self.slider(volume, cx)),
            )
            .when(long, |this| {
                this.child(div().w(u(36.0)).flex_none().text_right().child(percent))
            })
    }

    /// The volume as a row of its own.
    fn in_list(&self, volume: Volume, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        div()
            .id(volume.title())
            .test_support()
            .flex()
            .items_center()
            .gap(u(8.0))
            .h(u(32.0))
            .child(
                div()
                    .w(u(112.0))
                    .text_color(tokens.text)
                    .child(volume.title()),
            )
            .child(div().flex_1().child(self.slider(volume, cx)))
            .child(
                div()
                    .w(u(40.0))
                    .flex_none()
                    .text_right()
                    .text_size(u(text::SMALL))
                    .text_color(tokens.text_secondary)
                    .child(percent(volume.read(cx))),
            )
    }
}

/// Says what is wrong, and what helps.
fn explain(problem: &Problem, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    div()
        .flex()
        .flex_col()
        .gap(u(4.0))
        .line_height(u(20.0))
        .child(problem.text.clone())
        .children(problem.fix.clone().map(|fix| {
            div()
                .id("fix")
                .test_support()
                .text_color(tokens.text_secondary)
                .child(fix)
        }))
}

/// The button that leads out of a problem.
fn way_out(id: impl Into<ElementId>, way: Way) -> Button {
    Button::new(id).outline().small().named(way.label())
}

/// The problems, each with its way out, in a popover, which closes for it.
fn explain_in_popover(
    problems: &[Problem],
    cx: &mut Context<PopoverState>,
) -> impl IntoElement + use<> {
    let list: Vec<_> = (problems.iter().enumerate())
        .map(|(index, problem)| {
            let way = problem.way;
            let id: ElementId = match index {
                0 => "way-out".into(),
                index => ("way-out", index).into(),
            };
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(u(12.0))
                .child(explain(problem, cx))
                .child(
                    way_out(id, way).on_click(cx.listener(move |popover, _, window, cx| {
                        popover.dismiss(window, cx);
                        way.go(cx);
                    })),
                )
        })
        .collect();
    div().flex().flex_col().gap(u(16.0)).children(list)
}

impl SoundboardPage {
    /// Who hears sounds, and why not everybody.
    fn render_hearing(&self, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let hearing = self.outputs.hearing();
        let problems = self.outputs.problems();
        let is_fine = problems.is_empty();
        // The strip on top says why the mixer does not run.
        let explained = (!is_fine && self.outputs.mixer.is_none()).then_some(problems);
        div()
            .id("microphone-status")
            .role(Role::Status)
            .aria_label(hearing.label)
            .test_support()
            .flex()
            .items_center()
            .gap(u(8.0))
            .min_w_0()
            .child(icon(
                hearing.icon,
                16.0,
                if is_fine {
                    tokens.text_tertiary
                } else {
                    tokens.warning
                },
            ))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(if is_fine {
                        tokens.text_secondary
                    } else {
                        tokens.text
                    })
                    .child(hearing.text),
            )
            .children(explained.map(|problems| {
                Popover::new("microphone-problem")
                    .anchor(Anchor::BottomLeft)
                    .trigger(
                        Button::new("microphone-why")
                            .ghost()
                            .small()
                            .named("Why?")
                            .accessibility_label("Why not everybody hears sounds"),
                    )
                    .content(move |_, _, cx| {
                        div()
                            .w(u(320.0))
                            .text_size(u(text::BODY))
                            .child(explain_in_popover(&problems, cx))
                    })
            }))
    }

    /// The bar at the bottom of a page with room for it.
    pub(super) fn render_bar(&self, width: f32, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let long = width >= WIDE_BAR;
        div()
            .id("soundboard-bar")
            .test_support()
            .h(u(44.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(16.0))
            .px(u(20.0))
            .border_t_1()
            .border_color(tokens.separator)
            .child(div().flex_1().min_w_0().child(self.render_hearing(cx)))
            .children(Volume::EVERY.map(|volume| self.volumes.in_bar(volume, long, cx)))
    }

    /// The button that has all of the bar behind it.
    pub(super) fn render_volume_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.weak_entity();
        let tokens = cx.tokens();
        let problem = !self.outputs.problems().is_empty();
        let label = if problem {
            format!("Volumes. {}", self.outputs.hearing().label)
        } else {
            "Volumes".to_owned()
        };
        let face = div()
            .relative()
            // The button cuts off what is outside.
            .px(u(4.0))
            .py(u(2.0))
            .child(icon("volume-2", 16.0, tokens.text_secondary))
            .when(problem, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .size(u(6.0))
                        .rounded_full()
                        .bg(tokens.warning),
                )
            });
        Popover::new("volumes")
            .anchor(Anchor::TopRight)
            .trigger(
                Button::new("volumes-button")
                    .ghost()
                    .small()
                    .child(face)
                    .tooltip("Volumes and virtual microphone")
                    .accessibility_label(label),
            )
            .content(move |_, window, cx| {
                let Some(page) = page.upgrade() else {
                    return div().into_any_element();
                };
                // A large interface in a low window has no room for all of it.
                let most = window.viewport_size().height - u(72.0).to_pixels(window.rem_size());
                let page = page.read(cx);
                let rows = Volume::EVERY.map(|volume| page.volumes.in_list(volume, cx));
                let title = page.outputs.hearing().text;
                let problems = page.outputs.problems();
                let scroll = page.volumes.scroll.clone();
                let separator = cx.tokens().separator;
                let list = div()
                    .id("volume-list")
                    .test_support()
                    .w_full()
                    .max_h(most)
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .text_size(u(text::BODY))
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(!problems.is_empty(), |this| {
                        this.child(
                            div()
                                .mt(u(8.0))
                                .pt(u(8.0))
                                .border_t_1()
                                .border_color(separator)
                                .child(
                                    div()
                                        .line_height(u(20.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(title),
                                )
                                .child(explain_in_popover(&problems, cx)),
                        )
                    });
                div()
                    .w(u(304.0))
                    .relative()
                    .child(list)
                    .vertical_scrollbar(&scroll)
                    .into_any_element()
            })
    }

    /// The strip that says that nothing is heard at all.
    pub(super) fn render_silence(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let problem = self.outputs.mixer.clone()?;
        let tokens = cx.tokens();
        let way = problem.way;
        Some(
            div()
                .id("no-mixer")
                .role(Role::Alert)
                .aria_label(problem.text.clone())
                .test_support()
                .flex_none()
                .flex()
                .items_center()
                .gap(u(12.0))
                .px(u(20.0))
                .py(u(12.0))
                .border_b_1()
                .border_color(tokens.separator)
                .child(icon("volume-x", 16.0, tokens.warning))
                .child(div().flex_1().min_w_0().child(explain(&problem, cx)))
                .child(way_out("way-out", way).on_click(move |_, _, cx| way.go(cx))),
        )
    }
}
