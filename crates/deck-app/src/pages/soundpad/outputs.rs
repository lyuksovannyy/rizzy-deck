//! Who hears the sounds: the volumes, and whether the virtual microphone works.

use super::SoundpadPage;
use super::look::Named as _;
use crate::services::{Request, ServiceError, ServiceId, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::icon;
use deck_audio::{DeviceSelection, Endpoint, MixId, StreamState};
use deck_routing::DeckDevice;
use deck_soundpad::{SoundpadSettings, Target};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The loudest a volume of the settings goes.
const LOUDEST: f32 = 2.0;

/// Something that keeps sounds from being heard.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Problem {
    pub text: SharedString,
    pub fix: Option<SharedString>,
    /// The switch in the settings that ends it.
    pub switch: Option<&'static str>,
}

impl Problem {
    fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            fix: None,
            switch: None,
        }
    }

    fn fix(mut self, fix: impl Into<SharedString>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    fn of(error: ServiceError) -> Self {
        match error {
            ServiceError::Unavailable { problem, fix, .. } => Self {
                text: problem.into(),
                fix: fix.map(Into::into),
                switch: None,
            },
            other => Self::new(format!("{other}.")),
        }
    }
}

/// What works of the way to the ears.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Outputs {
    /// Why nothing is heard at all.
    pub mixer: Option<Problem>,
    /// Why others hear nothing.
    pub microphone: Option<Problem>,
}

impl Outputs {
    pub fn look(services: &Services) -> Self {
        let mixer = match services.audio.mixer() {
            Ok(mixer) => mixer,
            Err(ServiceError::Starting(_)) => return Self::default(),
            Err(error) => {
                let problem = match error {
                    ServiceError::Off(_) => Problem {
                        switch: Some("audio.enabled"),
                        ..Problem::new("The mixer is switched off, so no sound is heard.")
                    },
                    error => Problem::of(error),
                };
                return Self {
                    mixer: Some(problem.clone()),
                    microphone: Some(problem),
                };
            }
        };
        let microphone = (|| {
            match services.routing.status() {
                Ok(()) => {}
                Err(ServiceError::Starting(_)) => return None,
                Err(ServiceError::Off(_)) => {
                    return Some(Problem::new("The virtual audio devices are switched off."));
                }
                Err(error) => return Some(Problem::of(error)),
            }
            if !(services.routing.devices()).contains(&DeckDevice::Microphone) {
                let known = services.diagnostics.of(ServiceId::Routing);
                return Some(match known.into_iter().next() {
                    Some(known) => Problem {
                        text: known.problem.into(),
                        fix: known.fix.map(Into::into),
                        switch: None,
                    },
                    None => Problem::new("There is no virtual microphone.")
                        .fix("Switch on the microphone device in Settings, under Routing."),
                });
            }
            let config = mixer.config();
            let channel = (services.audio.soundpad_channel(Target::Microphone))
                .and_then(|id| config.channel(id).cloned());
            let in_mixer = "Change that in the Mixer.";
            if config.stream.device == DeviceSelection::None {
                let text = "The stream mix does not go to the virtual microphone.";
                return Some(
                    Problem::new(text)
                        .fix("Choose the microphone as the output of the stream mix in the Mixer."),
                );
            }
            if config.stream.muted {
                return Some(Problem::new("The stream mix is muted.").fix(in_mixer));
            }
            if channel.is_none_or(|channel| channel.muted || channel.stream.muted) {
                let text = "The soundpad is muted in the stream mix.";
                return Some(Problem::new(text).fix(in_mixer));
            }
            match mixer.stream_status(Endpoint::Mix(MixId::Stream)).state {
                StreamState::Waiting(reason) => {
                    let text = "The mixer is not connected to the virtual microphone yet.";
                    Some(Problem::new(text).fix(format!(
                        "It keeps trying, and others hear sounds as soon as it is. The system says: {reason}."
                    )))
                }
                StreamState::Idle | StreamState::Running { .. } => None,
            }
        })();
        Self {
            mixer: None,
            microphone,
        }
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

    const fn icon(self) -> &'static str {
        match self {
            Self::All => "volume-2",
            Self::Me => "headphones",
            Self::Others => "mic",
        }
    }

    fn field(self, settings: &mut SoundpadSettings) -> &mut f64 {
        match self {
            Self::All => &mut settings.volume,
            Self::Me => &mut settings.monitor_volume,
            Self::Others => &mut settings.microphone_volume,
        }
    }

    fn read(self, cx: &App) -> f64 {
        let mut settings = Services::global(cx).settings.get::<SoundpadSettings>();
        *self.field(&mut settings)
    }
}

/// The sliders of the three volumes.
pub(super) struct Volumes([Entity<SliderState>; 3]);

impl Volumes {
    pub fn new(cx: &mut Context<SoundpadPage>) -> Self {
        Self(Volume::EVERY.map(|volume| {
            let level = volume.read(cx) as f32;
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(LOUDEST)
                    .step(0.01)
                    .default_value(level)
            });
            cx.subscribe(&slider, move |this, _, event, cx| {
                let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
                // The slider counts in single precision.
                let level = (f64::from(value.start()) * 100.0).round() / 100.0;
                if volume.read(cx) != level {
                    let settings = &Services::global(cx).settings;
                    let change = |all: &mut SoundpadSettings| *volume.field(all) = level;
                    if let Err(error) = settings.update(change) {
                        this.notify.error("The volume was not changed", error);
                    }
                }
                cx.notify();
            })
            .detach();
            slider
        }))
    }

    /// Follows a change that was made elsewhere.
    pub fn sync(&self, window: &mut Window, cx: &mut Context<SoundpadPage>) {
        for (volume, slider) in Volume::EVERY.into_iter().zip(&self.0) {
            let level = volume.read(cx) as f32;
            if (slider.read(cx).value().start() - level).abs() > 0.004 {
                slider.update(cx, |slider, cx| slider.set_value(level, window, cx));
            }
        }
    }

    fn row(&self, volume: Volume, wide: bool, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let slider = &self.0[volume as usize];
        let percent = format!("{:.0} %", volume.read(cx) * 100.0);
        div()
            .id(volume.title())
            .test_support()
            .flex()
            .items_center()
            .gap(u(8.0))
            .when(wide, |this| {
                this.h(u(32.0)).child(
                    div()
                        .w(u(120.0))
                        .text_color(tokens.text)
                        .child(volume.title()),
                )
            })
            .when(!wide, |this| {
                use gpui_kit::component::tooltip::Tooltip;
                this.tooltip(move |window, cx| {
                    Tooltip::new(format!("Volume: {}", volume.name())).build(window, cx)
                })
                .child(icon(volume.icon(), 16.0, tokens.text_secondary))
            })
            .child(div().w(u(if wide { 128.0 } else { 80.0 })).child(
                Slider::new(slider).accessibility_label(format!("Volume of {}", volume.name())),
            ))
            .child(
                div()
                    .w(u(40.0))
                    .flex_none()
                    .text_right()
                    .text_size(u(text::SMALL))
                    .text_color(tokens.text_secondary)
                    .child(percent),
            )
    }
}

/// Says what is wrong, and offers the switch or the page that ends it.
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

impl SoundpadPage {
    /// Whether others hear nothing, in the bar and behind the volume button.
    fn render_microphone(&self, long: bool, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let problem = self.outputs.microphone.clone();
        let warning = cx.theme().warning;
        let title = match &problem {
            None => "Others hear sounds through the virtual microphone",
            Some(_) => "Only you hear sounds: the virtual microphone is unavailable",
        };
        div()
            .id("microphone-status")
            .role(Role::Status)
            .aria_label(title)
            .test_support()
            .flex()
            .items_center()
            .gap(u(8.0))
            .min_w_0()
            .child(icon(
                if problem.is_some() { "mic-off" } else { "mic" },
                16.0,
                if problem.is_some() {
                    warning
                } else {
                    tokens.text_tertiary
                },
            ))
            .when(problem.is_none() && long, |this| {
                this.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(tokens.text_secondary)
                        .child("Virtual microphone is on"),
                )
            })
            .when_some(problem.filter(|_| long), |this, problem| {
                this.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(tokens.text)
                        .child("Only you hear sounds"),
                )
                .child(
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
                                .child(explain(&problem, cx))
                        }),
                )
            })
    }

    /// The bar at the bottom of a page with room for it.
    pub(super) fn render_bar(&self, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        div()
            .id("soundpad-bar")
            .test_support()
            .h(u(44.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(16.0))
            .px(u(20.0))
            .border_t_1()
            .border_color(tokens.separator)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.render_microphone(true, cx)),
            )
            .children(Volume::EVERY.map(|volume| self.volumes.row(volume, false, cx)))
    }

    /// The button that has all of the bar behind it.
    pub(super) fn render_volume_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.weak_entity();
        let failed = self.outputs.microphone.is_some();
        let color = if failed {
            cx.theme().warning
        } else {
            cx.tokens().text_secondary
        };
        Popover::new("volumes")
            .anchor(Anchor::TopRight)
            .trigger(
                Button::new("volumes-button")
                    .ghost()
                    .small()
                    .icon(icon(
                        if failed { "mic-off" } else { "volume-2" },
                        16.0,
                        color,
                    ))
                    .tooltip("Volumes and virtual microphone")
                    .accessibility_label("Volumes and virtual microphone"),
            )
            .content(move |_, _, cx| {
                let Some(page) = page.upgrade() else {
                    return div().into_any_element();
                };
                let page = page.read(cx);
                div()
                    .text_size(u(text::BODY))
                    .flex()
                    .flex_col()
                    .children(Volume::EVERY.map(|volume| page.volumes.row(volume, true, cx)))
                    .children(page.outputs.microphone.as_ref().map(|problem| {
                        div()
                            .w(u(304.0))
                            .mt(u(8.0))
                            .pt(u(8.0))
                            .border_t_1()
                            .border_color(cx.tokens().separator)
                            .child(
                                div()
                                    .line_height(u(20.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Only you hear sounds"),
                            )
                            .child(explain(problem, cx))
                    }))
                    .into_any_element()
            })
    }

    /// The strip that says that nothing is heard at all.
    pub(super) fn render_silence(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let problem = self.outputs.mixer.clone()?;
        let tokens = cx.tokens();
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
                .child(icon("volume-x", 16.0, cx.theme().warning))
                .child(div().flex_1().min_w_0().child(explain(&problem, cx)))
                .when_some(problem.switch, |this, switch| {
                    this.child(
                        Button::new("run-mixer")
                            .outline()
                            .small()
                            .named("Switch on the mixer")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let settings = &Services::global(cx).settings;
                                if let Err(error) = settings.set_value(switch, true) {
                                    this.notify.error("The mixer did not start", error);
                                }
                            })),
                    )
                })
                .when(problem.switch.is_none(), |this| {
                    this.child(
                        Button::new("open-mixer")
                            .outline()
                            .small()
                            .named("Open the mixer")
                            .on_click(|_, _, cx| {
                                Services::global(cx).request(Request::OpenPage("mixer".into()));
                            }),
                    )
                }),
        )
    }
}
