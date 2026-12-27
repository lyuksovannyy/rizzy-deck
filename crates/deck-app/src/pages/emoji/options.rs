//! The settings of the picker: its shortcuts, the section "emoji", and what it remembers.

use super::{STYLE_TEXT, TOGGLE};
use crate::pages::settings::SettingControl;
use crate::pages::shortcuts::show_command;
use crate::services::{
    BindingFailure, BindingHealth, BindingId, EmojiSettings, ServiceId, Services,
};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    ICON_GAP, Keycaps, Named as _, ROW_INSET, SettingRow, ShortcutField, confirm, icon,
    setting_group,
};
use crate::{bridge, builtin_keys};
use deck_core::command::CommandId;
use deck_core::settings::Section as _;
use deck_hotkeys::BindingState;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::PopupMenu;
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
            SettingRow::new(format!("row-{id}"), title.clone(), about)
                .error(error)
                .wide(wide)
                .menu({
                    let control = control.clone();
                    move |menu, cx| SettingControl::menu(&control, menu, cx)
                })
                .render(control.clone(), cx)
        })
        .collect()
    }
}

impl Render for Options {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let services = Services::global(cx).clone();
        let of = |field: &Entity<ShortcutField>| {
            let field = field.clone();
            move |menu: PopupMenu, cx: &App| ShortcutField::menu(&field, menu, cx)
        };
        let shortcuts = vec![
            SettingRow::new(
                "row-toggle",
                "Open the picker",
                "Works in every app. Press it again to close the picker.",
            )
            .menu(of(&self.toggle))
            .render(self.toggle.clone(), cx),
            SettingRow::new(
                "row-style_text",
                "Style the selected or copied text",
                "Opens the picker with that text in other letters.",
            )
            .menu(of(&self.style_text))
            .render(self.style_text.clone(), cx),
        ];
        let keys = [
            (
                builtin_keys::PICK_EMOJI,
                "Deliver the selected entry and close the picker",
            ),
            (
                builtin_keys::COLLECT_EMOJI,
                "Add it and pick another; Enter then delivers all of them",
            ),
            (
                builtin_keys::EMOJI_VARIANTS,
                "Choose a skin tone or another variant",
            ),
            (
                builtin_keys::COPY_EMOJI,
                "Copy, whatever the setting above says",
            ),
            (builtin_keys::NEXT_CATEGORY, "Go to the next category"),
            (
                builtin_keys::PREVIOUS_CATEGORY,
                "Go to the previous category",
            ),
            (
                builtin_keys::NEXT_EMOJI_PART,
                "Go to the grid, the categories and back to the search",
            ),
            (
                builtin_keys::PREVIOUS_EMOJI_PART,
                "Go through the same the other way round",
            ),
        ];
        let keys = keys.into_iter();
        let keys = keys.filter(|(key, _)| !builtin_keys::are_replaced(key.keys, cx));
        let keys = keys.map(|(key, does)| {
            let caps = Keycaps::parse(key.keys);
            SettingRow::new(format!("row-{}", key.keys), does, "").render(caps, cx)
        });
        let keys: Vec<_> = keys.collect();
        let forget = services.emoji.clone();
        let reset = services.emoji.clone();
        let memory = vec![
            SettingRow::new("row-clear", "Recently and frequently used", "Also what the search has learned from it.").render(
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
            SettingRow::new("row-forms", "Skin tones and variants of single emojis", "The ones that you chose in the list of variants.").render(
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
                    .child(setting_group("Shortcuts", shortcuts, cx))
                    .child(setting_group("Picker", picker, cx))
                    .child(setting_group("Keys in the picker", keys, cx))
                    .child(setting_group(
                        "Character categories to show",
                        categories,
                        cx,
                    ))
                    .child(setting_group("Memory", memory, cx)),
            )
            .vertical_scrollbar(&self.scroll)
    }
}
