//! The audio mixer: channels with two faders each, the applications that play into them, effects,
//! and the voice changer.

pub mod apps;
mod catalog;
mod catalog_view;
pub mod channels;
mod discord;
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
use super::voice_changer::voices::VoiceView;
use crate::bridge;
use crate::services::{
    AudioNews, AudioSettings, ChainTarget, Diagnostic, ServiceError, ServiceId, Services,
};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, u};
use crate::ui::{EmptyState, PageScaffold, Segmented, Unavailable, Weight, page_action};
use apps::Apps;
use channels::{Channels, ShowEffects};
use deck_audio::AudioEvent;
use deck_core::APP_NAME;
use deck_core::settings::Section as _;
use deck_soundboard::SoundboardSettings;
use deck_sunbird::Event;
use effects::EffectsView;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use routes::RoutesView;
use system_microphone::SystemMicrophoneView;
use widgets::{IconToggle, problem_row, report, why};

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
    /// The voice changer.
    Voice,
}

impl Tab {
    const ALL: [Self; 4] = [
        Self::Channels,
        Self::Applications,
        Self::Routes,
        Self::Voice,
    ];

    const fn title(self) -> &'static str {
        match self {
            Self::Channels => "Channels",
            Self::Applications => "Apps",
            Self::Routes => "Routes",
            Self::Voice => "Voice",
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
    voice: Entity<VoiceView>,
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

    /// The voice changer.
    pub fn voice(&self) -> &Entity<VoiceView> {
        &self.voice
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
        let live = self.visible && self.tab == Tab::Voice;
        self.voice.update(cx, |voice, cx| voice.set_live(live, cx));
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
        if down.is_some() {
            problems.clear();
        }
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

    /// Switches the mixer on, or off and on again after it failed.
    fn turn_on(&mut self, cx: &mut Context<Self>) {
        let settings = self.services.settings.clone();
        let mut result = Ok(());
        if settings.get::<AudioSettings>().enabled {
            result = settings.update::<AudioSettings>(|audio| audio.enabled = false);
        }
        let result =
            result.and_then(|()| settings.update::<AudioSettings>(|audio| audio.enabled = true));
        report("The mixer was not switched on", result, &self.services);
        cx.notify();
    }

    fn render_down(&self, error: &ServiceError, cx: &Context<Self>) -> AnyElement {
        let button = |label: &'static str| {
            page_action("turn-on", label, None, Weight::Main, false, cx)
                .on_click(cx.listener(|this, _, _, cx| this.turn_on(cx)))
        };
        match error {
            ServiceError::Starting(_) => EmptyState::new(
                Self::ICON,
                "Starting the mixer\u{2026}",
                "Opening the microphone and the outputs.",
            )
            .into_any_element(),
            ServiceError::Off(_) => EmptyState::new(
                Self::ICON,
                "The mixer is off",
                "No audio device is open. The soundboard and the virtual microphone are silent.",
            )
            .action(button("Turn on the mixer"))
            .into_any_element(),
            ServiceError::Stopped(_) => EmptyState::new(
                Self::ICON,
                "The mixer has stopped",
                format!("{APP_NAME} is closing."),
            )
            .into_any_element(),
            ServiceError::Unavailable { .. } => {
                let (title, text) = why(error);
                Unavailable::new(title, text)
                    .action(button("Try again"))
                    .into_any_element()
            }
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

    fn render_problems(&self, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("problems")
            .flex_none()
            .max_h(u(220.0))
            .overflow_y_scroll()
            .px(u(20.0))
            .py(u(4.0))
            .border_b_1()
            .border_color(cx.tokens().separator)
            .children(self.problems.iter().map(|problem| problem_row(problem, cx)))
    }
}

impl Page for MixerPage {
    const ID: &'static str = "mixer";
    const TITLE: &'static str = "Mixer";
    const ICON: &'static str = "sliders-vertical";

    fn install(cx: &mut App) {
        crate::services::voice::install(cx);
    }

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
            voice: cx.new(|cx| VoiceView::new(window, cx)),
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
        self.voice.update(cx, |voice, _| voice.set_width(width));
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
            (Some(error), Tab::Channels | Tab::Voice) => self.render_down(error, cx),
            (None, Tab::Channels) => match &self.effects {
                Some(effects) => effects.clone().into_any_element(),
                None => self.channels.clone().into_any_element(),
            },
            (None, Tab::Voice) => self.voice.clone().into_any_element(),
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
                this.action(
                    IconToggle::new("problems-toggle", "triangle-alert", "What does not work")
                        .count(problems)
                        .on(shows_problems)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.shows_problems = !this.shows_problems;
                            cx.notify();
                        })),
                )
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
                    .when(shows_problems, |this| this.child(self.render_problems(cx)))
                    .when(shows_channels, |this| {
                        this.child(self.system_microphone.clone())
                    })
                    .child(div().flex_1().min_h_0().child(content)),
            )
    }
}

#[cfg(test)]
mod tests {
    use crate::assets::{Assets, icon_path};
    use core::prelude::v1::test;
    use gpui_kit::AssetSource as _;

    /// Every text in the page that may be the name of an icon: one that a call is given which
    /// draws one.
    fn icons_in(source: &str) -> Vec<&str> {
        let calls = [
            "icon(\"",
            ".icon(\"",
            ".with_icon(\"",
            "EmptyState::new(\"",
            "Some(\"",
        ];
        let mut names = Vec::new();
        for call in calls {
            for (at, _) in source.match_indices(call) {
                let rest = &source[at + call.len()..];
                names.extend(rest.split('"').next());
            }
        }
        // The second text of an IconToggle.
        for (at, _) in source.match_indices("IconToggle::new(") {
            let texts: Vec<&str> = source[at..].splitn(5, '"').collect();
            if let [_, _, between, name, _] = texts[..]
                && between.trim() == ","
            {
                names.push(name);
            }
        }
        // Icons are written in small letters, which other texts are not.
        names.retain(|name| {
            (name.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        });
        names
    }

    #[test]
    fn every_icon_exists() {
        let sources = [
            include_str!("apps.rs"),
            include_str!("catalog_view.rs"),
            include_str!("channels.rs"),
            include_str!("effects.rs"),
            include_str!("master.rs"),
            include_str!("mod.rs"),
            include_str!("panel.rs"),
            include_str!("route_choices.rs"),
            include_str!("route_editor.rs"),
            include_str!("routes.rs"),
            include_str!("strip.rs"),
            include_str!("system_microphone.rs"),
            include_str!("../../services/voice.rs"),
            include_str!("../voice_changer/voices.rs"),
            include_str!("widgets.rs"),
        ];
        // Without the tests, which have texts of their own.
        let sources = sources.map(|source| source.split("#[cfg(test)]\nmod tests").next());
        let mut names: Vec<&str> = (sources.into_iter().flatten()).flat_map(icons_in).collect();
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
            let found = Assets.load(&icon_path(name));
            assert!(found.is_ok_and(|icon| icon.is_some()), "no icon {name:?}");
        }
    }
}
