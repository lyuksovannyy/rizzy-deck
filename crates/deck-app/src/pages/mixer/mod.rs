//! The audio mixer: channels with two faders each, the mixes that they are in, and effects.

mod catalog;
mod catalog_view;
pub mod channels;
pub mod device_status;
mod discord;
pub(super) mod down;
pub mod effects;
pub mod graph;
pub mod level;
pub mod master;
pub mod meter;
mod panel;
mod reduction;
pub mod router_strip;
pub mod strip;
pub(super) mod strip_parts;
pub mod system_microphone;
mod values;
pub(super) mod widgets;

use super::Page;
use super::app_router::{AppRouterPage, View};
use crate::bridge;
use crate::services::{
    AudioNews, ChainTarget, Diagnostic, Request, ServiceError, ServiceId, Services, VoiceChanger,
};
use crate::shell::page_width;
use crate::theme::ActiveTokens as _;
use crate::ui::{PageScaffold, Weight, page_action};

use channels::{Channels, ShowEffects};
use deck_audio::{AudioEvent, ChannelId};
use deck_core::settings::Section as _;
use deck_soundboard::SoundboardSettings;
use deck_sunbird::Event;
use down::render_down;
use effects::EffectsView;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use system_microphone::SystemMicrophoneView;
use widgets::{problems_list, problems_toggle};

/// Below this width of the page, in design pixels, the strips lie on their side.
const NARROW: f32 = 560.0;

/// Whether something may look different after this. It is not about sound that was too loud or came late.
pub(super) fn is_about_channels(news: &AudioNews) -> bool {
    match news {
        AudioNews::Engine(event) => !matches!(
            event,
            AudioEvent::Clipped(_) | AudioEvent::Xrun { .. } | AudioEvent::EngineLate { .. }
        ),
        _ => true,
    }
}

/// Opens a part of the page App Router.
fn open_router(services: &Services, part: &str) {
    services.request(Request::OpenAt {
        page: AppRouterPage::ID.into(),
        part: part.into(),
    });
}

/// The page's view.
pub struct MixerPage {
    services: Services,
    channels: Entity<Channels>,
    system_microphone: Entity<SystemMicrophoneView>,
    /// Shown instead of the channels.
    effects: Option<Entity<EffectsView>>,
    undo: effects::Undo,
    /// Why there is no mixer.
    down: Option<ServiceError>,
    /// What does not work although the mixer runs.
    problems: Vec<Diagnostic>,
    shows_problems: bool,
    visible: bool,
    /// That of everything below the header.
    focus: FocusHandle,
    _tasks: [Task<()>; 6],
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl MixerPage {
    /// The channels.
    pub fn channels(&self) -> &Entity<Channels> {
        &self.channels
    }

    /// The line about the microphone of the system.
    pub fn system_microphone(&self) -> &Entity<SystemMicrophoneView> {
        &self.system_microphone
    }

    /// The effects that are open.
    pub fn effects(&self) -> Option<&Entity<EffectsView>> {
        self.effects.as_ref()
    }

    /// Shows the effects of a channel or a mix.
    pub fn open_effects(
        &mut self,
        target: ChainTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let undo = self.undo.clone();
        let view = cx.new(|cx| EffectsView::new(target, undo, window, cx));
        cx.subscribe_in(
            &view,
            window,
            |this, view, _: &effects::Closed, window, cx| {
                if this.effects.as_ref() == Some(view) {
                    this.close_effects(window, cx);
                }
            },
        )
        .detach();
        self.effects = Some(view);
        self.update_life(cx);
        cx.notify();
    }

    /// Goes back to the channels.
    pub fn close_effects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.effects.take() else {
            return;
        };
        view.update(cx, |view, cx| view.set_live(false, cx));
        let target = view.read(cx).target();
        self.focus.focus(window, cx);
        (self.channels).update(cx, |channels, cx| channels.focus_on(target, window, cx));
        self.update_life(cx);
        cx.notify();
    }

    /// Starts and stops what costs something, depending on what is on the screen.
    fn update_life(&mut self, cx: &mut Context<Self>) {
        self.channels.update(cx, |channels, cx| {
            channels.set_live(self.visible && self.effects.is_none(), cx);
        });
        if let Some(effects) = &self.effects {
            effects.update(cx, |effects, cx| {
                effects.set_live(self.visible && self.down.is_none(), cx);
            });
        }
    }

    /// Looks again at whether the mixer runs.
    fn check(&mut self, cx: &mut Context<Self>) {
        let down = self.services.audio.mixer().err();
        let mut problems = self.services.diagnostics.of(ServiceId::Audio);
        // Those of the voice changer are on its page.
        problems.retain(|problem| down.is_none() && !VoiceChanger::owns(problem));
        if self.down != down || self.problems != problems {
            self.down = down;
            self.problems = problems;
            self.update_life(cx);
            cx.notify();
        }
        self.channels.update(cx, Channels::refresh);
        (self.system_microphone).update(cx, SystemMicrophoneView::refresh);
    }

    fn on_news(&mut self, news: &[AudioNews], cx: &mut Context<Self>) {
        if news.iter().any(is_about_channels) {
            self.check(cx);
        }
    }

    /// Leads to where it is chosen which application plays into which channel.
    fn apps_link(&self, compact: bool, cx: &App) -> Button {
        let services = self.services.clone();
        page_action(
            "open-apps",
            "Apps",
            Some("app-window"),
            Weight::Side,
            compact,
            cx,
        )
        .accessibility_label("Apps: open the App Router")
        .tooltip("Choose where each application plays: App Router, Apps")
        .on_click(move |_, _, _| open_router(&services, View::Apps.part()))
    }

    /// The keys of the group itself, while nothing in it has the keyboard: into the channels, and back
    /// from the effects.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let is_narrow = self.channels.read(cx).is_narrow();
        let is_open = self.effects.is_some();
        let last = match (event.keystroke.key.as_str(), is_narrow) {
            ("escape", _) if is_open => {
                cx.stop_propagation();
                return self.close_effects(window, cx);
            }
            ("right", false) | ("down", true) if !is_open => false,
            ("left", false) | ("up", true) if !is_open => true,
            _ => return,
        };
        (self.channels).update(cx, |channels, cx| channels.enter(last, cx));
        cx.stop_propagation();
    }
}

impl Page for MixerPage {
    const ID: &'static str = "mixer";
    const TITLE: &'static str = "Mixer";
    const ICON: &'static str = "sliders-vertical";

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let channels = cx.new(Channels::new);
        cx.subscribe_in(
            &channels,
            window,
            |this: &mut Self, _, ShowEffects(target), window, cx| {
                this.open_effects(*target, window, cx);
            },
        )
        .detach();
        let tasks = [
            bridge::deliver(services.audio.subscribe(), cx, |this, news, cx| {
                this.on_news(&news, cx);
            }),
            bridge::deliver(services.changes(), cx, |this, _, cx| this.check(cx)),
            bridge::deliver(services.voice.subscribe(), cx, |this, _, cx| {
                this.channels.update(cx, Channels::refresh);
            }),
            bridge::deliver(services.settings.subscribe(), cx, |this, changes, cx| {
                // Its volumes are on its channel.
                if (changes.iter()).any(|change| change.section == SoundboardSettings::NAME) {
                    this.channels.update(cx, Channels::refresh);
                }
            }),
            bridge::deliver(services.diagnostics.subscribe(), cx, |this, _, cx| {
                this.check(cx);
            }),
            bridge::deliver(
                services.media.discord().subscribe(),
                cx,
                |this, events, cx| {
                    // Who is in the call is written on their channels. Who speaks is not.
                    if (events.iter()).any(|event| !matches!(event, Event::Speaking { .. })) {
                        this.channels.update(cx, Channels::refresh);
                    }
                },
            ),
        ];
        let mut this = Self {
            down: services.audio.mixer().err(),
            services,
            channels,
            system_microphone: cx.new(SystemMicrophoneView::new),
            effects: None,
            undo: effects::Undo::default(),
            problems: Vec::new(),
            shows_problems: false,
            visible: false,
            focus: cx.focus_handle().tab_stop(true),
            _tasks: tasks,
            renders: 0,
        };
        this.check(cx);
        this
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.visible = visible;
        self.update_life(cx);
    }

    /// Its parts are `channel/<id>` and `channel/<id>/effects`.
    fn go_to(&mut self, part: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rest = part.strip_prefix("channel/");
        let (id, with_effects) = match rest.map(|rest| (rest, rest.strip_suffix("/effects"))) {
            Some((_, Some(id))) => (id, true),
            Some((id, None)) => (id, false),
            None => ("", false),
        };
        let config = self.services.audio.config().unwrap_or_default();
        let id = id.parse().map(ChannelId).ok();
        let channel = id.and_then(|id| config.channel(id));
        let Some(channel) = channel.filter(|channel| !channel.hidden) else {
            log::debug!("the mixer has no part {part:?}");
            return;
        };
        let target = ChainTarget::Channel(channel.id);
        if with_effects {
            return self.open_effects(target, window, cx);
        }
        self.close_effects(window, cx);
        (self.channels).update(cx, |channels, cx| channels.focus_on(target, window, cx));
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for MixerPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let width = page_width(window);
        let narrow = width < NARROW;
        self.channels
            .update(cx, |channels, cx| channels.set_layout(narrow, width, cx));
        if let Some(effects) = &self.effects {
            effects.update(cx, |effects, _| effects.set_width(width));
        }
        let shows_channels = self.down.is_none() && self.effects.is_none();
        let (label, content) = match (&self.down, &self.effects) {
            (Some(error), _) => (Self::TITLE, render_down(error, cx)),
            (None, Some(effects)) => ("Effects", effects.clone().into_any_element()),
            (None, None) => ("Channels", self.channels.clone().into_any_element()),
        };
        // Only for who got here with the keys.
        let ring = (self.focus.is_focused(window) && window.last_input_was_keyboard())
            .then(|| cx.tokens().accent);
        let problems = self.problems.len();
        let shows_problems = self.shows_problems && problems > 0;
        PageScaffold::new(Self::TITLE)
            .when(problems > 0, |this| {
                let toggle = problems_toggle(problems, shows_problems);
                this.action(toggle.on_click(cx.listener(|this, _, _, cx| {
                    this.shows_problems = !this.shows_problems;
                    cx.notify();
                })))
            })
            .when(shows_channels, |this| {
                this.action(self.apps_link(narrow, cx))
                    .action(Channels::header_button(&self.channels, narrow, cx))
            })
            .content(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .when(shows_problems, |this| {
                        this.child(problems_list(&self.problems, cx))
                    })
                    .when(shows_channels, |this| {
                        this.child(self.system_microphone.clone())
                    })
                    .child(
                        div()
                            .id("mixer")
                            .role(Role::Group)
                            .aria_label(label)
                            .test_support()
                            .track_focus(&self.focus)
                            .on_key_down(cx.listener(Self::on_key))
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(content)
                            .children(ring.map(|color| {
                                (div().absolute().inset_0().border_1()).border_color(color)
                            })),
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
            include_str!("catalog_view.rs"),
            include_str!("channels.rs"),
            include_str!("down.rs"),
            include_str!("effects.rs"),
            include_str!("master.rs"),
            include_str!("mod.rs"),
            include_str!("panel.rs"),
            include_str!("router_strip.rs"),
            include_str!("strip.rs"),
            include_str!("strip_parts.rs"),
            include_str!("system_microphone.rs"),
            include_str!("widgets.rs"),
        ];
        let mut names: Vec<&str> = sources.into_iter().flat_map(icons_in).collect();
        assert!(names.contains(&"trash"), "the search still finds them");
        names.extend(super::strip::icon_names());
        // Chosen by a match.
        names.extend([
            "pin",
            "mic",
            "mic-off",
            "triangle-alert",
            "link",
            "unlink",
            "ear",
            "monitor",
            "messages-square",
            "mic-vocal",
            "grip-vertical",
            "speaker",
            "arrow-left",
            "power",
            "audio-lines",
            "app-window",
            "music",
            "radio",
            "sliders-vertical",
            "info",
            "triangle-alert",
        ]);
        for name in names {
            assert_icon_exists(name);
        }
    }
}
