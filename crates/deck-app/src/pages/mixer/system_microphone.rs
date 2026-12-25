//! Whether the rest of the computer hears the deck, in a line above the channels.

use super::widgets::{IconToggle, note, report};
use crate::bridge;
use crate::services::Services;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{Switch, icon};
use deck_routing::{DirectRecorder, MicrophoneState, RouterEvent, RoutingConfig, SystemMicrophone};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The line, with the options behind it.
pub struct SystemMicrophoneView {
    services: Services,
    status: SystemMicrophone,
    options: Options,
    is_open: bool,
    _tasks: [Task<()>; 2],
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
        ];
        Self {
            status: services.routing.system_microphone(),
            options: Options::read(&services),
            services,
            is_open: false,
            _tasks: tasks,
        }
    }

    /// Asks again how it stands.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let status = self.services.routing.system_microphone();
        let options = Options::read(&self.services);
        if self.status != status || self.options != options {
            self.status = status;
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
        let (name, color) = match &self.status.state {
            MicrophoneState::Active => ("mic", tokens.accent_text),
            MicrophoneState::Failed(_) => ("triangle-alert", tokens.danger),
            MicrophoneState::Off | MicrophoneState::Waiting => ("mic-off", tokens.text_tertiary),
        };
        let direct = self.status.direct.iter();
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
                    .aria_label(summary(&self.status))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .text_size(u(text::BODY))
                    .line_height(u(18.0))
                    .text_color(tokens.text_secondary)
                    .child(summary(&self.status)),
            )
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
            .children((self.status.direct.iter()).map(|recorder| note(line_of(recorder), cx)))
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

/// How it stands, in a sentence.
fn summary(status: &SystemMicrophone) -> String {
    match (&status.state, &status.inherited) {
        (MicrophoneState::Off, _) => {
            "Applications hear your own microphone, without effects and the soundboard".into()
        }
        (MicrophoneState::Waiting, _) => {
            "Rizzy Deck becomes the system microphone in a moment\u{2026}".into()
        }
        (MicrophoneState::Failed(why), _) => {
            format!("Rizzy Deck is not the system microphone: {why}")
        }
        (MicrophoneState::Active, None) => {
            "Rizzy Deck is the system microphone. No other one is connected".into()
        }
        (MicrophoneState::Active, Some(real)) if !real.is_present => {
            format!(
                "Rizzy Deck is the system microphone, and waits for {}",
                real.label
            )
        }
        (MicrophoneState::Active, Some(real)) if real.is_muted => format!(
            "Rizzy Deck is the system microphone, but {} is muted in the system",
            real.label
        ),
        (MicrophoneState::Active, Some(real)) => {
            format!("Rizzy Deck is the system microphone, with {}", real.label)
        }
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
    use deck_routing::RealMicrophone;

    #[test]
    fn every_state_has_its_words() {
        let microphone = |is_present, is_muted| {
            Some(RealMicrophone {
                name: "x".into(),
                label: "Shure MV7".into(),
                is_present,
                is_muted,
            })
        };
        let words = |state, inherited| {
            summary(&SystemMicrophone {
                state,
                inherited,
                direct: Vec::new(),
            })
        };
        let active = || MicrophoneState::Active;
        assert!(words(active(), microphone(true, false)).ends_with("with Shure MV7"));
        assert!(words(active(), microphone(true, true)).contains("muted in the system"));
        assert!(words(active(), microphone(false, false)).ends_with("waits for Shure MV7"));
        assert!(words(active(), None).contains("No other one"));
        let failed = MicrophoneState::Failed("no cable".into());
        assert!(words(failed, None).ends_with("not the system microphone: no cable"));
    }
}
