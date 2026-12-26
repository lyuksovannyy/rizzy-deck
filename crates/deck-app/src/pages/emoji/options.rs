//! The settings of the picker: its shortcuts, the section "emoji", and what it remembers.

use super::{STYLE_TEXT, TOGGLE};
use crate::bridge;
use crate::pages::settings::SettingControl;
use crate::pages::shortcuts::show_command;
use crate::services::{
    BindingFailure, BindingHealth, BindingId, EmojiSettings, ServiceId, Services,
};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    ICON_GAP, Keycaps, Named as _, ROW_INSET, SectionHeader, ShortcutField, confirm, icon,
};
use deck_core::command::CommandId;
use deck_core::settings::Section as _;
use deck_hotkeys::BindingState;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The settings of the categories begin like this. They have a group of their own.
const CATEGORY: &str = "emoji.show_";

/// Why the shortcut of the picker does nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Problem {
    reason: SharedString,
    fix: SharedString,
    /// Whether the settings of the desktop can help.
    in_desktop: bool,
}

/// The view with the settings.
pub(super) struct Options {
    controls: Vec<(String, SharedString, SharedString, Entity<SettingControl>)>,
    toggle: Entity<ShortcutField>,
    style_text: Entity<ShortcutField>,
    problem: Option<Problem>,
    /// Whether there is something to forget.
    has_used: bool,
    has_forms: bool,
    scroll: ScrollHandle,
}

impl Options {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let settings = services.settings.all_descriptors().into_iter();
        let ours = settings.filter(|setting| setting.section == EmojiSettings::NAME);
        let controls = ours
            .map(|setting| {
                let id = setting.id.clone();
                let (title, about) = (setting.title.clone(), setting.description.clone());
                let control = cx.new(|cx| SettingControl::new(setting, window, cx));
                // A value that is refused shows why.
                cx.observe(&control, |_, _, cx| cx.notify()).detach();
                (id, title.into(), about.into(), control)
            })
            .collect();
        bridge::deliver(
            services.settings.subscribe(),
            cx,
            |this: &mut Self, _, cx| {
                for (.., control) in &this.controls {
                    control.update(cx, |_, cx| cx.notify());
                }
            },
        )
        .detach();
        bridge::deliver(
            services.shortcuts.subscribe(),
            cx,
            |this: &mut Self, _, cx| {
                this.look(cx);
            },
        )
        .detach();
        bridge::deliver(services.emoji.subscribe(), cx, |this: &mut Self, _, cx| {
            this.count(cx);
        })
        .detach();
        bridge::deliver(services.changes(), cx, |this: &mut Self, changed, cx| {
            if changed.contains(&ServiceId::Shortcuts) || changed.contains(&ServiceId::Emoji) {
                this.look(cx);
            }
        })
        .detach();
        let toggle = CommandId::new(TOGGLE);
        let style_text = CommandId::new(STYLE_TEXT);
        let mut this = Self {
            controls,
            toggle: ShortcutField::for_command("Open the picker", toggle, window, cx),
            style_text: ShortcutField::for_command("Style text", style_text, window, cx),
            problem: None,
            has_used: false,
            has_forms: false,
            scroll: ScrollHandle::new(),
        };
        this.look(cx);
        this
    }

    /// Asks how the shortcut is doing, away from the main thread, and what there is to forget.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        self.count(cx);
        let shortcuts = Services::global(cx).shortcuts.clone();
        let asked = cx.background_spawn(async move {
            let own = BindingId::Command(CommandId::new(TOGGLE));
            let binding = shortcuts.list().into_iter().find(|it| it.id == own)?;
            Some(match &binding.health {
                BindingHealth::System(status) if status.state == BindingState::Failed => {
                    let system = shortcuts.system_status().ok()?;
                    let failure = BindingFailure::of(status, &system);
                    Problem {
                        reason: failure.reason.into(),
                        fix: failure.fix.into(),
                        in_desktop: failure.desktop_settings,
                    }
                }
                BindingHealth::Conflict { .. } | BindingHealth::Refused(_) => Problem {
                    reason: crate::services::sentence(&binding.health.text()).into(),
                    fix: "Choose other keys below.".into(),
                    in_desktop: false,
                },
                BindingHealth::System(_) | BindingHealth::Unknown => return None,
            })
        });
        cx.spawn(async move |this, cx| {
            let problem = asked.await;
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                if this.problem != problem {
                    this.problem = problem;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn count(&mut self, cx: &mut Context<Self>) {
        let usage = Services::global(cx).emoji.usage();
        self.has_used = !usage.is_empty();
        self.has_forms = usage.has_forms();
        cx.notify();
    }

    fn open_desktop_settings(&mut self, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        cx.background_spawn(async move {
            if let Err(error) = services.shortcuts.open_desktop_settings() {
                services.notify.error("The settings did not open", error);
            }
        })
        .detach();
    }

    /// Says that the keys do nothing, and what to do.
    fn render_problem(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let problem = self.problem.clone()?;
        let tokens = cx.tokens();
        Some(
            div()
                .id("emoji-shortcut-problem")
                .role(Role::Alert)
                .aria_label(problem.reason.clone())
                .test_support()
                .mx(u(ROW_INSET))
                .my(u(8.0))
                .p(u(12.0))
                .flex()
                .flex_wrap()
                .items_start()
                .justify_end()
                .gap(u(ICON_GAP))
                .rounded(px(radius::CONTROL))
                .border_1()
                .border_color(tokens.separator)
                .bg(tokens.raised)
                .child(
                    div()
                        .flex_1()
                        .min_w(u(240.0))
                        .flex()
                        .items_start()
                        .gap(u(ICON_GAP))
                        .child(div().h(u(20.0)).flex().items_center().child(icon(
                            "triangle-alert",
                            16.0,
                            tokens.warning,
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .line_height(u(20.0))
                                .child("The shortcut of the picker does nothing yet")
                                .child(
                                    div()
                                        .text_color(tokens.text_secondary)
                                        .child(format!("{} {}", problem.reason, problem.fix)),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(u(8.0))
                        .when(problem.in_desktop, |this| {
                            this.child(
                                Button::new("emoji-desktop-settings")
                                    .outline()
                                    .small()
                                    .named("Open desktop settings")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_desktop_settings(cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("emoji-shortcut-page")
                                .outline()
                                .small()
                                .named("Show in Shortcuts")
                                .on_click(|_, _, cx| show_command(CommandId::new(TOGGLE), cx)),
                        ),
                ),
        )
    }

    fn render_settings(&self, categories: bool, cx: &App) -> Vec<AnyElement> {
        let list = self.controls.iter();
        let list = list.filter(|(id, ..)| id.starts_with(CATEGORY) == categories);
        list.map(|(id, title, about, control)| {
            let (note, error, wide) = {
                let control = control.read(cx);
                (control.note(cx), control.error(), control.is_wide())
            };
            // Under the title of their group, that each is a category needs no words.
            let about = note.map_or_else(|| about.clone(), Into::into);
            let about = if categories {
                SharedString::default()
            } else {
                about
            };
            row(id, title.clone(), about, error, wide, control.clone(), cx)
        })
        .collect()
    }
}

/// A row with a title and what it is about on the left, and a control on the right.
fn row(
    id: &str,
    title: SharedString,
    about: SharedString,
    error: Option<SharedString>,
    wide: bool,
    control: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    div()
        .id(SharedString::from(format!("row-{id}")))
        .test_support()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_x(u(24.0))
        .gap_y(u(8.0))
        .px(u(ROW_INSET))
        .py(u(if about.is_empty() { 8.0 } else { 12.0 }))
        .child(
            div()
                .flex_1()
                .min_w(u(200.0))
                .line_height(u(20.0))
                .child(title)
                .when(!about.is_empty(), |this| {
                    this.child(div().text_color(tokens.text_secondary).child(about))
                })
                .when_some(error, |this, error| {
                    this.child(div().text_color(tokens.danger).child(error))
                }),
        )
        .child(
            div()
                .max_w_full()
                .when(wide, |this| this.w_full())
                .child(control),
        )
        .into_any_element()
}

/// A group of rows under a title, with lines between them.
fn group(title: &'static str, rows: Vec<AnyElement>, cx: &App) -> impl IntoElement + use<> {
    let separator = cx.tokens().separator;
    let rows = rows.into_iter().enumerate().map(move |(index, row)| {
        div()
            .when(index > 0, |this| {
                this.child(div().h(px(1.0)).mx(u(ROW_INSET)).bg(separator))
            })
            .child(row)
    });
    div()
        .flex_none()
        .pb(u(16.0))
        .child(SectionHeader::new(title))
        .children(rows)
}

impl Render for Options {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let services = Services::global(cx).clone();
        let shortcuts = vec![
            row(
                "toggle",
                "Open the picker".into(),
                "Works in every app. Press it again to close the picker.".into(),
                None,
                false,
                self.toggle.clone(),
                cx,
            ),
            row(
                "style_text",
                "Style the selected or copied text".into(),
                "Opens the picker with that text in other letters.".into(),
                None,
                false,
                self.style_text.clone(),
                cx,
            ),
        ];
        let keys = [
            ("Enter", "Deliver the selected entry and close the picker"),
            (
                "Shift+Enter",
                "Add it and pick another; Enter then delivers all of them",
            ),
            ("Alt+Enter", "Choose a skin tone or another variant"),
            ("Mod+C", "Copy, whatever the setting above says"),
            (
                "Tab",
                "Go to the grid, the categories and back to the search",
            ),
        ];
        let keys = keys.map(|(keys, does)| {
            let caps = Keycaps::parse(keys);
            row(keys, does.into(), "".into(), None, false, caps, cx)
        });
        let forget = services.emoji.clone();
        let reset = services.emoji.clone();
        let memory = vec![
            row(
                "clear",
                "Recently and frequently used".into(),
                "Also what the search has learned from it.".into(),
                None,
                false,
                Button::new("emoji-clear")
                    .outline()
                    .small()
                    .named("Clear recents")
                    .disabled(!self.has_used)
                    .on_click(move |_, window, cx| {
                        let forget = forget.clone();
                        confirm(
                            "Clear recents?",
                            "The picker forgets which emojis and characters you used, and how often.",
                            "Clear recents",
                            window,
                            cx,
                            move |_, _| forget.update(|usage| usage.clear()),
                        );
                    }),
                cx,
            ),
            row(
                "forms",
                "Skin tones and variants of single emojis".into(),
                "The ones that you chose with Alt+Enter or by holding the mouse button.".into(),
                None,
                false,
                Button::new("emoji-reset-forms")
                    .outline()
                    .small()
                    .named("Reset")
                    .disabled(!self.has_forms)
                    .on_click(move |_, _, _| reset.update(|usage| usage.clear_forms())),
                cx,
            ),
        ];
        let picker = self.render_settings(false, cx);
        let categories = self.render_settings(true, cx);
        div()
            .size_full()
            .relative()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .child(
                div()
                    .id("emoji-options")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(8.0))
                    .pt(u(4.0))
                    .children(self.render_problem(cx))
                    .child(group("Shortcuts", shortcuts, cx))
                    .child(group("Picker", picker, cx))
                    .child(group("Keys in the picker", keys.into(), cx))
                    .child(group("Character categories to show", categories, cx))
                    .child(group("Memory", memory, cx)),
            )
            .vertical_scrollbar(&self.scroll)
    }
}
