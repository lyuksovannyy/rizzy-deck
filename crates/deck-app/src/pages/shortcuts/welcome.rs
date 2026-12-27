//! What the main window shows the first time: the shortcut of the palette, the accent color, and
//! which features work on this computer. Closing it is remembered, and it does not come back.

use super::editor::Editor;
use super::guide::labeled;
use super::health::note;
use crate::bridge;
use crate::commands::TOGGLE_PALETTE;
use crate::pages::diagnostics::{
    failures, header, header_link, open, open_diagnostics, place, row,
};
use crate::pages::settings::SettingControl;
use crate::services::{
    BindingHealth, BindingId, Combinations, Condition, ServiceId, ServiceReport, Services,
};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{ICON_GAP, ROW_INSET, icon};
use deck_core::APP_NAME;
use deck_core::settings::{Section, SettingDescriptor};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How many problems are shown in full. There may be more, and this is not the place for all.
const MOST_PROBLEMS: usize = 2;
/// The width of the text, in design pixels.
const WIDTH: f32 = 560.0;

/// The section "welcome" of the settings. It has no descriptors: nobody needs to change it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WelcomeSettings {
    /// The user has seen the welcome and closed it.
    pub closed: bool,
}

impl Section for WelcomeSettings {
    const NAME: &'static str = "welcome";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}

/// Present in a run that greets new users.
struct Greeting;

impl Global for Greeting {}

/// Lets the main window show the welcome, unless the user has closed it before. Only the real
/// application does this, so that tests and images of the window show its pages.
pub fn greet(cx: &mut App) {
    cx.set_global(Greeting);
}

/// Whether the main window should show the welcome.
pub(crate) fn is_due(cx: &App) -> bool {
    cx.has_global::<Greeting>()
        && !(Services::global(cx).settings)
            .get::<WelcomeSettings>()
            .closed
}

/// Remembers that the user has seen it.
pub(crate) fn close(cx: &App) {
    let settings = &Services::global(cx).settings;
    if let Err(error) = settings.update::<WelcomeSettings>(|welcome| welcome.closed = true) {
        log::error!("the welcome will come back: {error}");
    }
}

/// Something the application can do, and the services behind it.
struct Feature {
    id: &'static str,
    title: &'static str,
    text: &'static str,
    services: &'static [ServiceId],
}

/// What the list shows, in its order.
const FEATURES: [Feature; 8] = [
    Feature {
        id: "recording",
        title: "Recording",
        text: "Record screens, windows, cameras and sound.",
        services: &[ServiceId::Recorder, ServiceId::Capture],
    },
    Feature {
        id: "camera",
        title: "Virtual camera",
        text: "Show a scene as a webcam in other apps.",
        services: &[ServiceId::VirtualCamera],
    },
    Feature {
        id: "mixer",
        title: "Mixer and soundboard",
        text: "Mix sound, change your voice and play sounds.",
        services: &[ServiceId::Audio, ServiceId::Soundboard],
    },
    Feature {
        id: "microphone",
        title: "Virtual microphone",
        text: "Send that mix to calls and games as a microphone.",
        services: &[ServiceId::Routing],
    },
    Feature {
        id: "macros",
        title: "Macros",
        text: "Press keys, click and open things with one shortcut.",
        services: &[ServiceId::Macros, ServiceId::Input],
    },
    Feature {
        id: "radial",
        title: "Radial menus",
        text: "Pick an action from a ring around the pointer.",
        services: &[ServiceId::Radial],
    },
    Feature {
        id: "ai",
        title: "AI",
        text: "Ask a language model from the palette.",
        services: &[ServiceId::Ai],
    },
    Feature {
        id: "discord",
        title: "Discord",
        text: "Record each person of a call on their own.",
        services: &[ServiceId::Discord],
    },
];

/// How a [`Feature`] is doing: as well as the worst of its services.
fn state(feature: &Feature, reports: &[ServiceReport]) -> Option<ServiceReport> {
    (reports.iter())
        .filter(|report| feature.services.contains(&report.service))
        .max_by_key(|report| report.condition)
        .cloned()
}

/// Leads to where a feature is set up. A problem has its fix on the Diagnostics page.
fn set_up(service: ServiceId, cx: &mut App) {
    let has_problem = !Services::global(cx).diagnostics.of(service).is_empty();
    match place(service) {
        Some(place) if !has_problem => open(place, cx),
        _ => open_diagnostics(cx),
    }
}

/// A feature with its state, or without while the services have not answered.
fn feature_row(feature: &Feature, report: Option<ServiceReport>, cx: &App) -> AnyElement {
    let tokens = cx.tokens();
    let condition = report.as_ref().map(|report| report.condition);
    let is_ready = condition == Some(Condition::Working);
    let state = match condition {
        None => "Checking\u{2026}",
        Some(Condition::Working) => "Ready",
        Some(condition) => condition.title(),
    };
    // What is missing is told only where something is.
    let missing = (report.as_ref())
        .filter(|report| matches!(report.condition, Condition::NeedsSetup | Condition::Limited))
        .map(|report| {
            // The way to fix it is one click away, with a button to copy the command.
            let first = report.detail.split_once(". ");
            first.map_or_else(|| report.detail.clone(), |(first, _)| format!("{first}."))
        });
    let label = match &missing {
        Some(missing) => format!("{}: {state}. {missing}", feature.title),
        None => format!("{}: {state}", feature.title),
    };
    let link = report.filter(|_| !is_ready && condition != Some(Condition::Starting));
    div()
        .id(SharedString::from(format!("feature-{}", feature.id)))
        .role(Role::ListItem)
        .aria_label(label)
        .test_support()
        .flex()
        .items_start()
        .gap(u(ICON_GAP))
        .pl(u(ROW_INSET))
        .pr(u(4.0))
        .py(u(6.0))
        .child(div().flex_none().pt(u(2.0)).child(if is_ready {
            icon("circle-check", 16.0, tokens.accent_text)
        } else {
            icon("circle-dashed", 16.0, tokens.text_tertiary)
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(feature.title)
                .child(div().text_color(tokens.text_secondary).child(feature.text))
                .children(
                    missing.map(|missing| div().text_color(tokens.text_secondary).child(missing)),
                ),
        )
        .child(match link {
            Some(report) => {
                let id = format!("set-up-{}", feature.id);
                let link = header_link(id, "Set up", move |cx| set_up(report.service, cx));
                div().flex_none().child(link)
            }
            None => div()
                .flex_none()
                .pr(u(ROW_INSET))
                .text_color(if is_ready {
                    tokens.accent_text
                } else {
                    tokens.text_tertiary
                })
                .child(state),
        })
        .into_any_element()
}

/// The user is done with the [`Welcome`].
pub(crate) struct Done;

/// The view.
pub struct Welcome {
    /// Where the button leads.
    next: SharedString,
    palette: Entity<Editor>,
    accent: Option<Entity<SettingControl>>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    checking: Option<Task<()>>,
    /// How the services are doing; empty until they were asked.
    reports: Vec<ServiceReport>,
    asking: Option<Task<()>>,
    _follow: Vec<Task<()>>,
}

impl EventEmitter<Done> for Welcome {}

impl Welcome {
    /// The welcome; `next` is the title of the page that follows it.
    pub fn new(next: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let command = TOGGLE_PALETTE.into();
        let value = services.shortcuts.of(&command);
        let palette = cx.new(|cx| {
            Editor::new(command, "Palette shortcut", value, window, cx).with_description(
                "Opens the palette from any app, to run commands, calculate and search.",
            )
        });
        let accent = (services.settings.all_descriptors().into_iter())
            .find(|setting| setting.id == "appearance.accent")
            .map(|setting| cx.new(|cx| SettingControl::new(setting, window, cx)));
        let follow = vec![
            bridge::deliver(
                services.settings.subscribe(),
                cx,
                |this: &mut Self, _, cx| {
                    if let Some(accent) = &this.accent {
                        accent.update(cx, |_, cx| cx.notify());
                    }
                    this.check(cx);
                },
            ),
            bridge::deliver(
                services.shortcuts.subscribe(),
                cx,
                |this: &mut Self, _, cx| this.check(cx),
            ),
            bridge::deliver(
                services.diagnostics.subscribe(),
                cx,
                |this: &mut Self, _, cx| this.ask(cx),
            ),
            bridge::deliver(services.changes(), cx, |this: &mut Self, _, cx| {
                this.ask(cx);
            }),
        ];
        let mut this = Self {
            next: SharedString::from(next.to_owned()),
            palette,
            accent,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            checking: None,
            reports: Vec::new(),
            asking: None,
            _follow: follow,
        };
        this.check(cx);
        this.ask(cx);
        this
    }

    /// Asks the services how they are doing. Many changes come at once while they start.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        let timer = (cx.background_executor()).timer(Duration::from_millis(100));
        let reports = cx.background_spawn(async move {
            timer.await;
            services.overview()
        });
        self.asking = Some(cx.spawn(async move |this, cx| {
            let reports = reports.await;
            // Fails when the welcome was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.reports = reports;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// What gets the keyboard: the button that closes the welcome.
    pub(crate) fn initial_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Looks up the shortcut and how it is doing.
    fn check(&mut self, cx: &mut Context<Self>) {
        let shortcuts = Services::global(cx).shortcuts.clone();
        let list = cx.background_spawn(async move {
            let id = BindingId::Command(TOGGLE_PALETTE.into());
            let found = shortcuts.list().into_iter().find(|info| info.id == id);
            let found = found.map(|info| (info.health, info.combinations));
            let found = found.unwrap_or((BindingHealth::Unknown, Combinations::default()));
            (found, shortcuts.system_status().ok())
        });
        self.checking = Some(cx.spawn(async move |this, cx| {
            let ((health, more), system) = list.await;
            // Fails when the welcome was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                let shortcuts = &Services::global(cx).shortcuts;
                let id = TOGGLE_PALETTE.into();
                let entry = (shortcuts.commands().into_iter())
                    .find(|(command, ..)| command.id == id)
                    .map(|(_, value, chosen)| (value, chosen));
                let (value, chosen) = entry.unwrap_or_default();
                let note = value.and_then(|value| note(&health, value, &more, system.as_ref()));
                this.palette.update(cx, |palette, cx| {
                    palette.sync(None, value, chosen, note, cx);
                });
            });
        }));
        cx.notify();
    }
}

impl Render for Welcome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens().clone();
        let line = || div().h(px(1.0)).mx(u(ROW_INSET)).bg(tokens.separator);
        let has_discord = Services::global(cx).media.discord().is_offered();
        let features = (FEATURES.iter())
            .filter(|feature| feature.id != "discord" || has_discord)
            .map(|feature| feature_row(feature, state(feature, &self.reports), cx));
        let features: Vec<_> = features.collect();
        // What the list above does not tell, such as that no shortcut works.
        let is_told = |service| (FEATURES.iter()).any(|it| it.services.contains(&service));
        let mut others = failures(cx);
        others.retain(|problem| !is_told(problem.service));
        let more = (others.len() > MOST_PROBLEMS)
            .then(|| header_link("all-problems", "Show all problems", open_diagnostics));
        let problems: Vec<AnyElement> = (others.iter().take(MOST_PROBLEMS))
            .map(|problem| row(problem, true, Vec::new(), window, cx).into_any_element())
            .collect();
        let done = Button::new("done").primary();
        let done = labeled(done, format!("Continue to {}", self.next))
            .track_focus(&self.focus)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Done)));
        let content = div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                div()
                    .id("welcome")
                    .role(Role::Main)
                    .aria_label("Welcome")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .text_size(u(text::BODY))
                    .line_height(u(20.0))
                    .child(
                        div()
                            .w_full()
                            .max_w(u(WIDTH))
                            .mx_auto()
                            .px(u(8.0))
                            .py(u(32.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px(u(ROW_INSET))
                                    .pb(u(20.0))
                                    .flex()
                                    .flex_col()
                                    .gap(u(4.0))
                                    .child(
                                        div()
                                            .text_size(u(text::TITLE))
                                            .line_height(u(24.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!("Welcome to {}", APP_NAME)),
                                    )
                                    .child(div().text_color(tokens.text_secondary).child(
                                        "Record, mix sound, run macros and more. The palette \
 reaches all of it from any app.",
                                    )),
                            )
                            .child(div().py(u(8.0)).child(self.palette.clone()))
                            .child(line())
                            .children(self.accent.clone().map(|accent| {
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_end()
                                    .gap_x(u(24.0))
                                    .gap_y(u(8.0))
                                    .px(u(ROW_INSET))
                                    .py(u(12.0))
                                    .child(
                                        div().flex_1().min_w(u(200.0)).child("Accent color").child(
                                            div()
                                                .text_color(tokens.text_secondary)
                                                .child("Marks what is selected or on."),
                                        ),
                                    )
                                    .child(accent)
                            }))
                            .child(line())
                            .child(header("What works on this computer", None::<Button>, true))
                            .child(
                                div()
                                    .id("features")
                                    .role(Role::List)
                                    .aria_label("What works on this computer")
                                    .children(features),
                            )
                            .when(!problems.is_empty(), |this| {
                                this.child(line())
                                    .child(header("Could not start", more, true))
                                    .children(problems)
                            }),
                    ),
            )
            .vertical_scrollbar(&self.scroll);
        // Below the scrolled part, so that the way out is always in sight.
        let footer = div()
            .flex_none()
            .border_t_1()
            .border_color(tokens.separator)
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .child(
                div()
                    .w_full()
                    .max_w(u(WIDTH))
                    .mx_auto()
                    .px(u(8.0 + ROW_INSET))
                    .py(u(12.0))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(u(12.0))
                    .gap_y(u(4.0))
                    .child(done)
                    .child(div().max_w_full().text_color(tokens.text_tertiary).child(
                        "You find all of this later in Settings, Shortcuts and Diagnostics.",
                    )),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(content)
            .child(footer)
    }
}
