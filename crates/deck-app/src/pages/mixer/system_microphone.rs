//! Whether the rest of the computer hears the deck, in a line above the channels.

use super::widgets::{IconToggle, note, report};
use crate::bridge;
use crate::services::{Audio, AudioNews, MixMicrophone, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{Switch, Weight, icon, page_action};
use deck_audio::AudioEvent;
use deck_routing::{DirectRecorder, MicrophoneState, RouterEvent, RoutingConfig, SystemMicrophone};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The line, with the options behind it.
pub struct SystemMicrophoneView {
    services: Services,
    now: Now,
    options: Options,
    is_open: bool,
    _tasks: [Task<()>; 4],
}

/// How it stands.
#[derive(Debug, Clone, PartialEq, Default)]
struct Now {
    status: SystemMicrophone,
    /// The microphones in the mix that the deck's plays.
    microphones: Vec<MixMicrophone>,
    is_mix_muted: bool,
    /// It waits for the user to agree that nobody hears them.
    lacks_microphone: bool,
    /// The mute of the system is for the voice alone, and the soundboard is in the mix.
    sounds_go_on: bool,
}

impl Now {
    fn read(services: &Services) -> Self {
        let config = services.audio.told_config();
        let mute = services.routing.microphone_mute();
        let has_sounds = config.as_ref().is_ok_and(Audio::sends_sounds);
        Self {
            status: services.routing.system_microphone(),
            microphones: services.audio.microphones(),
            is_mix_muted: config.is_ok_and(|config| config.microphone.muted),
            lacks_microphone: services.routing.lacks_microphone(),
            sounds_go_on: mute.is_muted && !mute.blocks_sounds && has_sounds,
        }
    }
}

/// The settings that can be changed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Options {
    takes: bool,
    follows: bool,
    moves: bool,
}

impl Options {
    fn read(services: &Services) -> Self {
        let config: RoutingConfig = services.settings.get();
        Self {
            takes: config.system_microphone,
            follows: config.follow_system_microphone,
            moves: config.move_direct_recorders,
        }
    }
}

impl SystemMicrophoneView {
    /// The line as it is now.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let routing = services.routing.subscribe();
        let tasks = [
            bridge::deliver(routing, cx, |this: &mut Self, events, cx| {
                let matters = |event: &RouterEvent| {
                    matches!(
                        event,
                        RouterEvent::SystemMicrophone(_)
                            | RouterEvent::MicrophoneMute(_)
                            | RouterEvent::Failed { .. }
                            | RouterEvent::Resolved { .. }
                    )
                };
                if events.iter().any(matters) {
                    this.refresh(cx);
                }
            }),
            bridge::deliver(services.settings.subscribe(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
            bridge::deliver(services.audio.subscribe(), cx, |this, news, cx| {
                let matters = |news: &AudioNews| {
                    let AudioNews::Engine(event) = news else {
                        return true;
                    };
                    matches!(event, AudioEvent::DevicesChanged(_))
                };
                if news.iter().any(matters) {
                    this.refresh(cx);
                }
            }),
            // A microphone that is muted in the system, for example.
            bridge::deliver(services.routing.subscribe_graph(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
        ];
        Self {
            now: Now::read(&services),
            options: Options::read(&services),
            services,
            is_open: false,
            _tasks: tasks,
        }
    }

    /// Asks again how it stands.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = Now::read(&self.services);
        let options = Options::read(&self.services);
        if self.now != now || self.options != options {
            self.now = now;
            self.options = options;
            cx.notify();
        }
    }

    /// Shows the options, or hides them.
    pub fn toggle_options(&mut self, cx: &mut Context<Self>) {
        self.is_open = !self.is_open;
        cx.notify();
    }

    fn change(&mut self, change: impl FnOnce(&mut RoutingConfig), cx: &mut Context<Self>) {
        let result = self.services.settings.update::<RoutingConfig>(change);
        report("The setting was not changed", result, &self.services);
        self.refresh(cx);
    }

    fn render_line(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let (name, color) = match &self.now.status.state {
            MicrophoneState::Active if self.now.microphones.is_empty() => {
                ("triangle-alert", tokens.danger)
            }
            MicrophoneState::Active => ("mic", tokens.accent_text),
            MicrophoneState::Failed(_) => ("triangle-alert", tokens.danger),
            MicrophoneState::Off | MicrophoneState::Waiting => ("mic-off", tokens.text_tertiary),
        };
        let direct = self.now.status.direct.iter();
        let direct = direct.filter(|recorder| !recorder.is_moved).count();
        div()
            .flex()
            .items_center()
            .gap(u(10.0))
            .min_h(u(28.0))
            .child(icon(name, 16.0, color))
            .child(
                div()
                    .id("system-microphone-status")
                    .role(Role::Status)
                    .aria_label(summary(&self.now))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .text_size(u(text::BODY))
                    .line_height(u(18.0))
                    .text_color(tokens.text_secondary)
                    .child(summary(&self.now)),
            )
            .when(self.now.lacks_microphone, |this| {
                let label = "Use it for sounds only";
                let button = page_action("sounds-only", label, None, Weight::Side, false, cx);
                this.child(button.on_click(cx.listener(|this, _, _, cx| {
                    this.change(|config| config.sounds_only = true, cx);
                })))
            })
            .child(
                Switch::new("system-microphone")
                    .small()
                    .checked(self.options.takes)
                    .accessibility_label("Use Rizzy Deck Microphone as the system microphone")
                    .on_click(cx.listener(|this, takes: &bool, _, cx| {
                        let takes = *takes;
                        this.change(|config| config.system_microphone = takes, cx);
                    })),
            )
            .child(
                IconToggle::new(
                    "system-microphone-options",
                    "settings-2",
                    "Options for the system microphone",
                )
                .count(direct)
                .on(self.is_open)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_options(cx))),
            )
    }

    fn option(
        &self,
        id: &'static str,
        title: &'static str,
        hint: &'static str,
        checked: bool,
        set: fn(&mut RoutingConfig, bool),
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(u(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(u(text::BODY))
                            .line_height(u(18.0))
                            .text_color(cx.tokens().text)
                            .child(title),
                    )
                    .child(note(hint, cx)),
            )
            .child(
                Switch::new(id)
                    .small()
                    .checked(checked)
                    .disabled(!self.options.takes)
                    .accessibility_label(title)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        let on = *on;
                        this.change(|config| set(config, on), cx);
                    })),
            )
    }

    fn render_options(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("system-microphone-panel")
            .flex()
            .flex_col()
            .gap(u(10.0))
            .pt(u(6.0))
            // In line with the text above.
            .pl(u(26.0))
            .max_h(u(240.0))
            .overflow_y_scroll()
            .child(note(
                "While this is on, calls, browsers and games that use the default microphone hear \
                 your effects and the soundboard. Your own microphone is given back when the mixer \
                 stops.",
                cx,
            ))
            .child(self.option(
                "follow-system-microphone",
                "Follow the microphone of the system",
                "Pick another one in the system's sound settings, and the mixer records it. Off \
                 keeps the one it has.",
                self.options.follows,
                |config, on| config.follow_system_microphone = on,
                cx,
            ))
            .child(self.option(
                "move-direct-recorders",
                "Also move applications that record from my real microphone",
                "Those that were set to your own microphone hear Rizzy Deck instead, until it \
                 quits.",
                self.options.moves,
                |config, on| config.move_direct_recorders = on,
                cx,
            ))
            .children((self.now.status.direct.iter()).map(|recorder| note(line_of(recorder), cx)))
    }
}

/// Which application records what.
fn line_of(recorder: &DirectRecorder) -> String {
    let DirectRecorder {
        app, microphone, ..
    } = recorder;
    match recorder.is_moved {
        true => format!("{app} hears Rizzy Deck instead of {microphone}"),
        false => format!("{app} records from {microphone} directly, without Rizzy Deck"),
    }
}

/// Names in a sentence.
fn list(mut names: Vec<&str>) -> String {
    names.dedup();
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
        None => String::new(),
    }
}

/// How it stands, in a sentence.
fn summary(now: &Now) -> String {
    match &now.status.state {
        MicrophoneState::Off => {
            "Applications hear your own microphone, without effects and the soundboard".into()
        }
        MicrophoneState::Waiting => {
            "Rizzy Deck becomes the system microphone in a moment\u{2026}".into()
        }
        MicrophoneState::Failed(why) => {
            format!("Rizzy Deck is not the system microphone: {why}")
        }
        MicrophoneState::Active => format!("Rizzy Deck is the system microphone{}", heard(now)),
    }
}

/// Whom the others hear while the deck is the system microphone.
fn heard(now: &Now) -> String {
    let names = |matters: fn(&MixMicrophone) -> bool| -> Vec<&str> {
        let found = now.microphones.iter().filter(|found| matters(found));
        found.filter_map(|found| found.name.as_deref()).collect()
    };
    if now.is_mix_muted {
        return ", but the microphone mix is muted".into();
    }
    if now.microphones.is_empty() {
        return ", but no microphone is in the microphone mix, so calls hear only sounds".into();
    }
    let open = names(|it| it.is_present && !it.is_muted && !it.is_muted_in_system);
    if !open.is_empty() {
        return format!(", with {}", list(open));
    }
    let is = |names: &[&str]| if names.len() > 1 { "are" } else { "is" };
    for (muted, place) in [
        (names(|it| it.is_muted), "mixer"),
        (names(|it| it.is_present && it.is_muted_in_system), "system"),
    ] {
        if !muted.is_empty() {
            let is = is(&muted);
            let rest = match place == "system" && now.sounds_go_on {
                true => ". Calls still hear sounds",
                false => "",
            };
            return format!(", but {} {is} muted in the {place}{rest}", list(muted));
        }
    }
    match list(names(|_| true)) {
        name if name.is_empty() => ". No other one is connected".into(),
        name => format!(", and waits for {name}"),
    }
}

impl Render for SystemMicrophoneView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .px(u(20.0))
            .py(u(6.0))
            .border_b_1()
            .border_color(cx.tokens().separator)
            .child(self.render_line(cx))
            .when(self.is_open, |this| this.child(self.render_options(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn every_state_has_its_words() {
        let shure = MixMicrophone {
            name: Some("Shure MV7".into()),
            is_present: true,
            is_muted: false,
            is_muted_in_system: false,
        };
        let webcam = MixMicrophone {
            name: Some("Webcam".into()),
            ..shure.clone()
        };
        let muted = MixMicrophone {
            is_muted: true,
            ..shure.clone()
        };
        let silent = MixMicrophone {
            is_muted_in_system: true,
            ..shure.clone()
        };
        let gone = MixMicrophone {
            is_present: false,
            ..shure.clone()
        };
        let nothing = MixMicrophone {
            name: None,
            ..gone.clone()
        };
        let words = |state, microphones: &[&MixMicrophone]| {
            summary(&Now {
                status: SystemMicrophone {
                    state,
                    ..SystemMicrophone::default()
                },
                microphones: microphones.iter().map(|m| (*m).clone()).collect(),
                ..Now::default()
            })
        };
        let active = |microphones: &[&MixMicrophone]| words(MicrophoneState::Active, microphones);
        assert!(active(&[&shure]).ends_with("microphone, with Shure MV7"));
        assert!(active(&[&shure, &webcam]).ends_with("with Shure MV7 and Webcam"));
        assert!(active(&[&muted, &webcam]).ends_with("with Webcam"));
        assert!(active(&[&muted]).ends_with("Shure MV7 is muted in the mixer"));
        assert!(active(&[&silent]).ends_with("Shure MV7 is muted in the system"));
        let sounds = Now {
            status: SystemMicrophone {
                state: MicrophoneState::Active,
                ..SystemMicrophone::default()
            },
            microphones: vec![silent.clone()],
            sounds_go_on: true,
            ..Now::default()
        };
        assert!(summary(&sounds).ends_with("in the system. Calls still hear sounds"));
        assert!(active(&[&gone]).ends_with("waits for Shure MV7"));
        assert!(active(&[&nothing]).contains("No other one"));
        assert!(
            active(&[])
                .ends_with("no microphone is in the microphone mix, so calls hear only sounds")
        );
        let failed = MicrophoneState::Failed("no cable".into());
        assert!(words(failed, &[&shure]).ends_with("not the system microphone: no cable"));
    }
}
