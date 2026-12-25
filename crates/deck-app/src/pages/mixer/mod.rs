//! The audio mixer: channels with two faders each, the applications that play into them, effects,
//! and the voice changer.

pub mod apps;
mod catalog;
mod catalog_view;
pub mod channels;
pub mod effects;
pub mod graph;
pub mod level;
pub mod master;
pub mod meter;
mod panel;
mod reduction;
pub mod strip;
mod values;
pub mod voice;
pub mod voice_view;
mod widgets;

use super::Page;
use crate::bridge;
use crate::services::{
    AudioNews, AudioSettings, ChainTarget, Diagnostic, ServiceError, ServiceId, Services,
};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EmptyState, PageScaffold, Segmented};
use apps::Apps;
use channels::{Channels, ShowEffects};
use deck_audio::AudioEvent;
use effects::EffectsView;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use voice_view::VoiceView;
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
    /// The voice changer.
    Voice,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Channels, Self::Applications, Self::Voice];

    const fn title(self) -> &'static str {
        match self {
            Self::Channels => "Channels",
            Self::Applications => "Apps",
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
    voice: Entity<VoiceView>,
    /// Shown instead of the channels.
    effects: Option<Entity<EffectsView>>,
    /// Why there is no mixer.
    down: Option<ServiceError>,
    /// What does not work although the mixer runs.
    problems: Vec<Diagnostic>,
    shows_problems: bool,
    visible: bool,
    focus: FocusHandle,
    _tasks: [Task<()>; 3],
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

    /// The voice changer.
    pub fn voice(&self) -> &Entity<VoiceView> {
        &self.voice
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
        let view = cx.new(|cx| EffectsView::new(target, window, cx));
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
            Button::new("turn-on")
                .primary()
                .accessibility_label(label)
                .child(div().text_size(u(text::BODY)).child(label))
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
                "No audio device is open. The soundpad and the virtual microphone are silent.",
            )
            .action(button("Turn on the mixer"))
            .into_any_element(),
            ServiceError::Stopped(_) => EmptyState::new(
                Self::ICON,
                "The mixer has stopped",
                "Rizzy Deck is closing.",
            )
            .into_any_element(),
            ServiceError::Unavailable { .. } => {
                let (title, text) = why(error);
                EmptyState::new("triangle-alert", title, text)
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
        voice::install(cx);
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
            bridge::deliver(services.diagnostics.subscribe(), cx, |this, _, cx| {
                this.check(cx);
            }),
        ];
        let mut this = Self {
            down: services.audio.mixer().err(),
            services,
            tab: Tab::Channels,
            channels,
            apps: cx.new(Apps::new),
            voice: cx.new(|cx| VoiceView::new(window, cx)),
            effects: None,
            problems: Vec::new(),
            shows_problems: false,
            visible: false,
            focus: cx.focus_handle(),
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
        if self.channels.read(cx).is_narrow() != narrow {
            self.channels
                .update(cx, |channels, cx| channels.set_narrow(narrow, cx));
        }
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
                this.action(Channels::add_button(&self.channels, narrow, cx))
            })
            // Last, so that the tabs stay in place when the button before them comes and goes.
            .map(|this| match narrow {
                true => this.toolbar(self.tabs(cx)),
                false => this.action(self.tabs(cx)),
            })
            .content(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .when(shows_problems, |this| this.child(self.render_problems(cx)))
                    .child(div().flex_1().min_h_0().child(content)),
            )
    }
}
