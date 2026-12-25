//! What the main window shows the first time: the shortcut of the palette, the accent color, and
//! what could not start. Closing it is remembered, and it does not come back.

use super::editor::Editor;
use super::guide::labeled;
use super::health::note;
use super::problems::{self, header, header_link};
use crate::bridge;
use crate::commands::TOGGLE_PALETTE;
use crate::pages::settings::SettingControl;
use crate::services::{BindingHealth, BindingId, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::ROW_INSET;
use deck_core::APP_NAME;
use deck_core::settings::{Section, SettingDescriptor};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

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
                |_: &mut Self, _, cx| cx.notify(),
            ),
        ];
        let mut this = Self {
            next: SharedString::from(next.to_owned()),
            palette,
            accent,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            checking: None,
            _follow: follow,
        };
        this.check(cx);
        this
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
            let health = found.map_or(BindingHealth::Unknown, |info| info.health);
            (health, shortcuts.system_status().ok())
        });
        self.checking = Some(cx.spawn(async move |this, cx| {
            let (health, system) = list.await;
            // Fails when the welcome was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                let shortcuts = &Services::global(cx).shortcuts;
                let id = TOGGLE_PALETTE.into();
                let entry = (shortcuts.commands().into_iter())
                    .find(|(command, ..)| command.id == id)
                    .map(|(_, value, chosen)| (value, chosen));
                let (value, chosen) = entry.unwrap_or_default();
                let note = value.and_then(|value| note(&health, value, system.as_ref()));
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
        let failures = problems::failures(cx);
        let problems: Vec<AnyElement> = (failures.iter().take(MOST_PROBLEMS))
            .map(|problem| problems::row(problem, true, Vec::new(), window, cx).into_any_element())
            .collect();
        let more = (failures.len() > MOST_PROBLEMS).then(|| {
            let label = format!("Show all {} problems", failures.len());
            header_link("all-problems", label, super::open_diagnostics)
        });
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
                                        "Press the palette shortcut in any app, type what you \
                                         want to do and press Enter.",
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
                    .child(
                        div()
                            .max_w_full()
                            .text_color(tokens.text_tertiary)
                            .child("You can change these later in Settings and Shortcuts."),
                    ),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(content)
            .child(footer)
    }
}
