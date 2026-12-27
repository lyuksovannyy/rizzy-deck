//! The voice changer: the voices to choose from, and the microphone that has one. The voice itself is
//! [`VoiceChanger`], which goes on without the page.

pub mod voices;

use super::Page;
use super::mixer::down::render_down;
use super::mixer::widgets::{problems_list, problems_toggle};
use crate::bridge;
use crate::services::{AudioNews, Diagnostic, ServiceError, ServiceId, Services, VoiceChanger};
use crate::shell::page_width;
use crate::ui::PageScaffold;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use voices::Voices;

/// The page's view.
pub struct VoiceChangerPage {
    services: Services,
    voices: Entity<Voices>,
    /// Why there is no mixer, in which the voice is changed.
    down: Option<ServiceError>,
    /// What does not work although the mixer runs.
    problems: Vec<Diagnostic>,
    shows_problems: bool,
    /// That of the voices.
    focus: FocusHandle,
    _tasks: [Task<()>; 3],
}

impl VoiceChangerPage {
    /// The voices and the microphone.
    pub fn voices(&self) -> &Entity<Voices> {
        &self.voices
    }

    /// Looks again at whether the mixer runs.
    fn check(&mut self, cx: &mut Context<Self>) {
        let down = self.services.audio.mixer().err();
        let mut problems = self.services.diagnostics.of(ServiceId::Audio);
        problems.retain(|problem| down.is_none() && VoiceChanger::owns(problem));
        if self.down != down || self.problems != problems {
            self.down = down;
            self.problems = problems;
            cx.notify();
        }
        self.voices.update(cx, Voices::refresh);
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
                // Those of the engine are about devices and blocks that came late.
                if (news.iter()).any(|news| !matches!(news, AudioNews::Engine(_))) {
                    this.check(cx);
                }
            }),
            bridge::deliver(services.changes(), cx, |this, _, cx| this.check(cx)),
            bridge::deliver(services.diagnostics.subscribe(), cx, |this, _, cx| {
                this.check(cx);
            }),
        ];
        let voices = cx.new(|cx| Voices::new(window, cx));
        let mut this = Self {
            services,
            focus: voices.read(cx).focus_handle().clone(),
            voices,
            down: None,
            problems: Vec::new(),
            shows_problems: false,
            _tasks: tasks,
        };
        this.check(cx);
        this
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.voices
            .update(cx, |voices, cx| voices.set_live(visible, cx));
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for VoiceChangerPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = page_width(window);
        self.voices.update(cx, |voices, _| voices.set_width(width));
        let content = match &self.down {
            Some(error) => render_down(error, cx),
            None => self.voices.clone().into_any_element(),
        };
        let has_voices = self.down.is_none() && self.voices.read(cx).has_microphone();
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
    use crate::assets::{assert_icon_exists, icons_in};
    use core::prelude::v1::test;

    #[test]
    fn every_icon_exists() {
        let sources = [
            include_str!("mod.rs"),
            include_str!("voices.rs"),
            include_str!("../../services/voice.rs"),
        ];
        let mut names: Vec<&str> = sources.into_iter().flat_map(icons_in).collect();
        assert!(
            names.contains(&"skip-forward"),
            "the search still finds them"
        );
        // Not on the line of the call.
        names.push("mic-off");
        names.into_iter().for_each(assert_icon_exists);
    }
}
