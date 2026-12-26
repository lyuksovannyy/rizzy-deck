//! Who hears the sounds: the volumes, and whether the virtual microphone works.

use super::SoundboardPage;
use super::level;
use super::look::Named as _;
use crate::services::{Request, ServiceError, ServiceId, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::{icon, percent};
use deck_audio::{DeviceSelection, Endpoint, MixId, StreamState};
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
        }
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

/// What works of the way to the ears.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Outputs {
    /// Why nothing is heard at all.
    pub mixer: Option<Problem>,
    /// Why others hear nothing, while the mixer runs.
    pub microphone: Option<Problem>,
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
                    microphone: None,
                };
            }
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
            let config = mixer.config();
            let channel = (services.audio.soundboard_channel(Target::Microphone))
                .and_then(|id| config.channel(id).cloned());
            if config.microphone.device == DeviceSelection::None {
                let text = "The microphone mix does not go to the virtual microphone.";
                return Some(
                    Problem::new(text, Way::MIXER)
                        .fix("Choose the microphone as the output of the microphone mix."),
                );
            }
            if config.microphone.muted {
                let text = "The virtual microphone is muted.";
                return Some(Problem::new(text, Way::MIXER));
            }
            if channel.is_none_or(|channel| channel.muted || !channel.to_microphone) {
                let text = "The soundboard is not in the virtual microphone.";
                return Some(Problem::new(text, Way::MIXER));
            }
            match mixer.stream_status(Endpoint::Mix(MixId::Microphone)).state {
                StreamState::Waiting(reason) => {
                    let text = "The mixer is not connected to the virtual microphone yet.";
                    let fix = "It keeps trying. If this stays, choose the microphone again as the \
                               output of the microphone mix.";
                    Some(Problem {
                        reason: Some(reason.to_string()),
                        ..Problem::new(text, Way::MIXER).fix(fix)
                    })
                }
                StreamState::Idle | StreamState::Running { .. } => None,
            }
        })();
        Self {
            mixer: None,
            microphone,
        }
    }

    /// Writes down what is of no use to the user.
    pub fn log(&self) {
        if let Some(problem) = &self.microphone
            && let Some(reason) = &problem.reason
        {
            log::info!("{} The system says: {reason}.", problem.text);
        }
    }
}

/// Who hears sounds now.
struct Hearing {
    icon: &'static str,
    text: &'static str,
    /// The same for a screen reader.
    label: &'static str,
}

impl Outputs {
    fn hearing(&self) -> Hearing {
        if self.mixer.is_some() {
            Hearing {
                icon: "volume-x",
                text: "Nobody hears sounds",
                label: "Nobody hears sounds: the mixer does not run",
            }
        } else if self.microphone.is_some() {
            Hearing {
                icon: "mic-off",
                text: "Only you hear sounds",
                label: "Only you hear sounds: the virtual microphone is unavailable",
            }
        } else {
            Hearing {
                icon: "mic",
                text: "Virtual microphone is on",
                label: "Others hear sounds through the virtual microphone",
            }
        }
    }

    fn problem(&self) -> Option<&Problem> {
        self.mixer.as_ref().or(self.microphone.as_ref())
    }
}

/// One of the volumes in the settings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Volume {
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

    fn read(self, cx: &App) -> f64 {
        let mut settings = Services::global(cx).settings.get::<SoundboardSettings>();
        *self.field(&mut settings)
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
fn way_out(way: Way) -> Button {
    Button::new("way-out").outline().small().named(way.label())
}

/// A problem with its way out, in a popover, which closes for it.
fn explain_in_popover(
    problem: &Problem,
    cx: &mut Context<PopoverState>,
) -> impl IntoElement + use<> {
    let way = problem.way;
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(u(12.0))
        .child(explain(problem, cx))
        .child(
            way_out(way).on_click(cx.listener(move |popover, _, window, cx| {
                popover.dismiss(window, cx);
                way.go(cx);
            })),
        )
}

impl SoundboardPage {
    /// Who hears sounds, and why not everybody.
    fn render_hearing(&self, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let hearing = self.outputs.hearing();
        let is_fine = self.outputs.problem().is_none();
        // The strip on top says why the mixer does not run.
        let explained = self.outputs.microphone.clone();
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
            .children(explained.map(|problem| {
                Popover::new("microphone-problem")
                    .anchor(Anchor::BottomLeft)
                    .trigger(
                        Button::new("microphone-why")
                            .ghost()
                            .small()
                            .named("Why?")
                            .accessibility_label(
                                "Why others do not hear sounds from the virtual microphone",
                            ),
                    )
                    .content(move |_, _, cx| {
                        div()
                            .w(u(320.0))
                            .text_size(u(text::BODY))
                            .child(explain_in_popover(&problem, cx))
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
        let problem = self.outputs.problem().is_some();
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
                let problem = page.outputs.problem().cloned();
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
                    .children(problem.map(|problem| {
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
                            .child(explain_in_popover(&problem, cx))
                    }));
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
                .child(way_out(way).on_click(move |_, _, cx| way.go(cx))),
        )
    }
}
