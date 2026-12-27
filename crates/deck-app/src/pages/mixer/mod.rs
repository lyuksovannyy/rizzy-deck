//! The audio mixer: channels with two faders each, the applications that play into them, and effects.

pub mod apps;
mod catalog;
mod catalog_view;
pub mod channels;
mod discord;
pub(super) mod down;
pub mod effects;
pub mod graph;
pub mod level;
pub mod master;
pub mod meter;
mod panel;
mod reduction;
pub mod route_choices;
pub mod route_editor;
pub mod routes;
pub mod strip;
pub mod system_microphone;
mod values;
pub(super) mod widgets;

use super::Page;
use crate::bridge;
use crate::services::{
    AudioNews, ChainTarget, Diagnostic, ServiceError, ServiceId, Services, VoiceChanger,
};
use crate::shell::page_width;
use crate::ui::{PageScaffold, Segmented};
use apps::Apps;
use channels::{Channels, ShowEffects};
use deck_audio::AudioEvent;
use deck_core::settings::Section as _;
use deck_soundboard::SoundboardSettings;
use deck_sunbird::Event;
use down::render_down;
use effects::EffectsView;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use routes::RoutesView;
use system_microphone::SystemMicrophoneView;
use widgets::{problems_list, problems_toggle};

/// Below this width of the page, in design pixels, the strips lie on their side.
const NARROW: f32 = 560.0;

/// The parts of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Faders.
    Channels,
    /// Which application plays where.
    Applications,
    /// Which sound is sent to whom, next to the channels.
    Routes,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Channels, Self::Applications, Self::Routes];

    const fn title(self) -> &'static str {
        match self {
            Self::Channels => "Channels",
            Self::Applications => "Apps",
            Self::Routes => "Routes",
        }
    }
}

/// The page's view.
pub struct MixerPage {
    services: Services,
    tab: Tab,
    channels: Entity<Channels>,
    apps: Entity<Apps>,
    routes: Entity<RoutesView>,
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
    focus: FocusHandle,
    _tasks: [Task<()>; 5],
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl MixerPage {
    /// The channels.
    pub fn channels(&self) -> &Entity<Channels> {
        &self.channels
    }

    /// The applications.
    pub fn apps(&self) -> &Entity<Apps> {
        &self.apps
    }

    /// The routes.
    pub fn routes(&self) -> &Entity<RoutesView> {
        &self.routes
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
        self.open_tab(Tab::Channels, cx);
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

    /// Shows another part of the page.
    pub fn open_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.update_life(cx);
        cx.notify();
    }

    /// Starts and stops what costs something, depending on what is on the screen.
    fn update_life(&mut self, cx: &mut Context<Self>) {
        let live = self.visible && self.tab == Tab::Channels;
        self.channels.update(cx, |channels, cx| {
            channels.set_live(live && self.effects.is_none(), cx);
        });
        if let Some(effects) = &self.effects {
            effects.update(cx, |effects, cx| {
                effects.set_live(live && self.down.is_none(), cx);
            });
        }
        let live = self.visible && self.tab == Tab::Applications;
        self.apps.update(cx, |apps, cx| apps.set_live(live, cx));
        let live = self.visible && self.tab == Tab::Routes;
        self.routes
            .update(cx, |routes, cx| routes.set_live(live, cx));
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
        let matters = |news: &AudioNews| match news {
            AudioNews::Engine(event) => !matches!(
                event,
                AudioEvent::Clipped(_) | AudioEvent::Xrun { .. } | AudioEvent::EngineLate { .. }
            ),
            _ => true,
        };
        if news.iter().any(matters) {
            self.check(cx);
        }
    }

    fn tabs(&self, cx: &Context<Self>) -> Segmented {
        let this = cx.weak_entity();
        Segmented::new(
            "tabs",
            "Part of the mixer",
            Tab::ALL.iter().map(|tab| tab.title().into()).collect(),
            Tab::ALL.iter().position(|tab| *tab == self.tab),
        )
        .track_focus(&self.focus)
        .on_change(move |index, _, cx| {
            // Fails only while the window is being closed.
            let _ = this.update(cx, |this, cx| this.open_tab(Tab::ALL[index], cx));
        })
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
            tab: Tab::Channels,
            channels,
            apps: cx.new(Apps::new),
            routes: cx.new(RoutesView::new),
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
        self.apps.update(cx, |apps, cx| apps.set_narrow(narrow, cx));
        self.routes
            .update(cx, |routes, cx| routes.set_narrow(narrow, cx));
        if let Some(effects) = &self.effects {
            effects.update(cx, |effects, _| effects.set_width(width));
        }
        let shows_channels =
            self.tab == Tab::Channels && self.down.is_none() && self.effects.is_none();
        let content = match (&self.down, self.tab) {
            (Some(error), Tab::Channels) => render_down(error, cx),
            (None, Tab::Channels) => match &self.effects {
                Some(effects) => effects.clone().into_any_element(),
                None => self.channels.clone().into_any_element(),
            },
            (_, Tab::Applications) => self.apps.clone().into_any_element(),
            (_, Tab::Routes) => self.routes.clone().into_any_element(),
        };
        let add_route = match self.tab {
            Tab::Routes => RoutesView::header_button(&self.routes, narrow, cx),
            _ => None,
        };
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
                this.action(Channels::header_button(&self.channels, narrow, cx))
            })
            .when_some(add_route, |this, button| this.action(button))
            .views(self.tabs(cx))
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
                    .child(div().flex_1().min_h_0().child(content)),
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
            include_str!("apps.rs"),
            include_str!("catalog_view.rs"),
            include_str!("channels.rs"),
            include_str!("down.rs"),
            include_str!("effects.rs"),
            include_str!("master.rs"),
            include_str!("mod.rs"),
            include_str!("panel.rs"),
            include_str!("route_choices.rs"),
            include_str!("route_editor.rs"),
            include_str!("routes.rs"),
            include_str!("strip.rs"),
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
