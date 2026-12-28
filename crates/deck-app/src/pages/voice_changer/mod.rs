//! The voice changer: the voices to choose from, and the channels of the mixer that have one. The voice
//! itself is [`VoiceChanger`], which goes on without the page.

pub mod used_on;
pub mod voices;

use super::Page;
use super::mixer::down::render_down;
use super::mixer::is_about_channels;
use super::mixer::system_microphone::SystemMicrophoneView;
use super::mixer::widgets::{problems_list, problems_toggle, report};
use crate::bridge;
use crate::services::{Diagnostic, ServiceError, ServiceId, Services, VoiceChanger, VoiceError};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EmptyState, PageScaffold, Switch, Weight};
use deck_audio::ChannelId;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use used_on::{UsedOn, open_mixer};
use voices::Voices;

/// The space at the sides, in design pixels.
const SIDE: f32 = 20.0;
/// Below this width of the page, in design pixels, the channels lie above the voices.
const NARROW: f32 = 560.0;
/// The width of the channels beside the voices, in design pixels.
const LIST: f32 = 248.0;

/// The page's view.
pub struct VoiceChangerPage {
    services: Services,
    used_on: Entity<UsedOn>,
    voices: Entity<Voices>,
    /// The same line as in the Mixer.
    system_microphone: Entity<SystemMicrophoneView>,
    /// Whether the user hears the own microphone.
    is_heard: bool,
    /// Why there is no mixer, in which the voice is changed.
    down: Option<ServiceError>,
    /// What does not work although the mixer runs.
    problems: Vec<Diagnostic>,
    shows_problems: bool,
    /// That of the voices.
    focus: FocusHandle,
    _tasks: [Task<()>; 4],
}

impl VoiceChangerPage {
    /// The voices.
    pub fn voices(&self) -> &Entity<Voices> {
        &self.voices
    }

    /// The channels.
    pub fn used_on(&self) -> &Entity<UsedOn> {
        &self.used_on
    }

    /// Looks again at whether the mixer runs, and at everything that is shown of it.
    fn check(&mut self, cx: &mut Context<Self>) {
        let down = self.services.audio.mixer().err();
        let mut problems = self.services.diagnostics.of(ServiceId::Audio);
        problems.retain(|problem| down.is_none() && VoiceChanger::owns(problem));
        if self.down != down || self.problems != problems {
            self.down = down;
            self.problems = problems;
            self.voices.update(cx, |voices, _| voices.forget_delay());
            cx.notify();
        }
        self.look(cx);
        (self.system_microphone).update(cx, SystemMicrophoneView::refresh);
    }

    /// Looks again at the voice and its channels.
    fn look(&mut self, cx: &mut Context<Self>) {
        self.used_on.update(cx, UsedOn::refresh);
        self.voices.update(cx, Voices::refresh);
        let is_heard = self.services.voice.is_heard();
        if self.is_heard != is_heard {
            self.is_heard = is_heard;
            cx.notify();
        }
    }

    fn report(&mut self, what: &str, result: Result<(), VoiceError>, cx: &mut Context<Self>) {
        report(what, result, &self.services);
        self.look(cx);
        cx.notify();
    }

    /// The switch for all channels, and the one for the own ears.
    fn render_bar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let used_on = self.used_on.read(cx);
        let on: Vec<&SharedString> = used_on.on().collect();
        let is_on = !on.is_empty();
        let status = status(&on);
        let switch = |id: &'static str, label: &'static str, on: bool| {
            let switch = Switch::new(id).small().checked(on);
            (
                switch.accessibility_label(label),
                div().text_color(tokens.text_secondary).child(label),
            )
        };
        let (on_switch, on_label) = switch("voice-on", "Voice changer", is_on);
        let (hear_switch, hear_label) = switch("voice-hear", "Hear yourself", self.is_heard);
        let pair = || div().flex().items_center().gap(u(8.0));
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(16.0))
            .gap_y(u(4.0))
            .px(u(SIDE))
            .py(u(8.0))
            .border_b_1()
            .border_color(tokens.separator)
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .child(
                pair()
                    .child(on_switch.on_click(cx.listener(|this, on: &bool, _, cx| {
                        let voice = &this.services.voice;
                        // The commands may have been first.
                        let result = match (*on, voice.on_channels().is_empty()) {
                            (true, true) => voice.toggle_all(),
                            (false, _) => voice.off(),
                            (true, false) => Ok(()),
                        };
                        this.report("The voice was not changed", result, cx);
                    })))
                    .child(on_label),
            )
            .child(
                div()
                    .id("voice-status")
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .test_support()
                    .flex_1()
                    .min_w(u(96.0))
                    .truncate()
                    .text_color(tokens.text_tertiary)
                    .child(status),
            )
            .when(used_on.has_microphone(), |this| {
                this.child(
                    pair()
                        .flex_none()
                        .child(hear_switch.on_click(cx.listener(|this, on: &bool, _, cx| {
                            let result = this.services.voice.set_heard(*on);
                            this.report("The microphone was not changed", result, cx);
                        })))
                        .child(hear_label),
                )
            })
    }

    fn render_voices(&mut self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let is_narrow = width < NARROW;
        let line = cx.tokens().separator;
        let room = match is_narrow {
            true => width,
            false => width - LIST,
        };
        self.voices.update(cx, |voices, _| voices.set_width(room));
        let used_on = self.used_on.read(cx);
        if used_on.is_empty() {
            return EmptyState::new(
                Self::ICON,
                "No channels yet",
                "Add a channel in the Mixer. Its voice can be changed here then.",
            )
            .action(open_mixer(Weight::Main, cx))
            .into_any_element();
        }
        let list = div().flex_none().child(self.used_on.clone());
        let list = match is_narrow {
            // Both can be scrolled, however low the window is.
            true => list.w_full().h(relative(0.42)).border_b_1(),
            false => list.w(u(LIST)).h_full().border_r_1(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_bar(cx))
            // Whether calls hear the voice.
            .when(used_on.is_on_microphone(), |this| {
                this.child(self.system_microphone.clone())
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(is_narrow, |this| this.flex_col())
                    .child(list.border_color(line))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.voices.clone()),
                    ),
            )
            .into_any_element()
    }
}

/// Where the voice is on, in a few words.
fn status(on: &[&SharedString]) -> SharedString {
    match on {
        [] => "Off".into(),
        [one] => format!("On for {one}").into(),
        several => format!("On for {} channels", several.len()).into(),
    }
}

impl Page for VoiceChangerPage {
    const ID: &'static str = "voice_changer";
    const TITLE: &'static str = "Voice Changer";
    const ICON: &'static str = "drama";

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let tasks = [
            bridge::deliver(services.audio.subscribe(), cx, |this, news, cx| {
                if news.iter().any(is_about_channels) {
                    this.check(cx);
                }
            }),
            bridge::deliver(services.voice.subscribe(), cx, |this, _, cx| this.look(cx)),
            bridge::deliver(services.changes(), cx, |this, _, cx| this.check(cx)),
            bridge::deliver(services.diagnostics.subscribe(), cx, |this, _, cx| {
                this.check(cx);
            }),
        ];
        let used_on = cx.new(UsedOn::new);
        // What is on is in the bar, too.
        cx.observe(&used_on, |_, _, cx| cx.notify()).detach();
        let voices = cx.new(|cx| Voices::new(window, cx));
        let mut this = Self {
            services,
            focus: voices.read(cx).focus_handle().clone(),
            used_on,
            voices,
            system_microphone: cx.new(SystemMicrophoneView::new),
            is_heard: false,
            down: None,
            problems: Vec::new(),
            shows_problems: false,
            _tasks: tasks,
        };
        this.check(cx);
        this
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.used_on
            .update(cx, |used_on, cx| used_on.set_live(visible, cx));
        if !visible {
            self.voices.update(cx, |voices, cx| voices.want(None, cx));
        }
    }

    /// Its parts are `channel/<id>`: the next voice that is chosen is for this channel.
    fn go_to(&mut self, part: &str, _: &mut Window, cx: &mut Context<Self>) {
        let id = part.strip_prefix("channel/").and_then(|id| id.parse().ok());
        let id = id.map(ChannelId);
        let name = id.and_then(|id| {
            let name = self.used_on.update(cx, |used_on, cx| used_on.show(id, cx));
            name.map(|name| (id, name))
        });
        let Some((id, name)) = name else {
            log::debug!("the voice changer has no part {part:?}");
            return;
        };
        let is_on = self.services.voice.is_on(id);
        let wanted = (!is_on).then_some((id, name));
        self.voices.update(cx, |voices, cx| voices.want(wanted, cx));
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for VoiceChangerPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = page_width(window);
        let has_voices = self.down.is_none() && !self.used_on.read(cx).is_empty();
        let content = match &self.down {
            Some(error) => render_down(error, cx),
            None => self.render_voices(width, cx),
        };
        let shows_problems = self.shows_problems && !self.problems.is_empty();
        PageScaffold::new(Self::TITLE)
            .when(!self.problems.is_empty(), |this| {
                let toggle = problems_toggle(self.problems.len(), shows_problems);
                this.action(toggle.on_click(cx.listener(|this, _, _, cx| {
                    this.shows_problems = !this.shows_problems;
                    cx.notify();
                })))
            })
            .content(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .when(shows_problems, |this| {
                        this.child(problems_list(&self.problems, cx))
                    })
                    .child(
                        div()
                            .id("voice-changer")
                            .role(Role::Group)
                            .aria_label(Self::TITLE)
                            // Keys need something that has the focus also while there is no voice.
                            .when(!has_voices, |this| this.track_focus(&self.focus))
                            .flex_1()
                            .min_h_0()
                            .child(content),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{assert_icon_exists, icons_in};
    use core::prelude::v1::test;

    #[test]
    fn every_icon_exists() {
        let sources = [
            include_str!("mod.rs"),
            include_str!("used_on.rs"),
            include_str!("voices.rs"),
            include_str!("../../services/voice.rs"),
        ];
        let mut names: Vec<&str> = sources.into_iter().flat_map(icons_in).collect();
        assert!(
            names.contains(&"skip-forward"),
            "the search still finds them"
        );
        // Chosen by a match, and that of the page.
        names.extend(["audio-lines", VoiceChangerPage::ICON]);
        names.into_iter().for_each(assert_icon_exists);
    }

    #[test]
    fn the_status_names_one_channel_and_counts_several() {
        let (own, game) = ("Microphone".into(), "Game".into());
        assert_eq!(status(&[]), "Off");
        assert_eq!(status(&[&own]), "On for Microphone");
        assert_eq!(status(&[&own, &game]), "On for 2 channels");
    }
}
