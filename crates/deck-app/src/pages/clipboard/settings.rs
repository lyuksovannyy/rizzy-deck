//! The settings of the clipboard history on its own page, with the shortcut and what can be cleared.

use super::ask_to_clear;
use crate::bridge;
use crate::pages::settings::SettingControl;
use crate::services::{ClipboardSettings, OPEN_HISTORY, Services};
use crate::theme::{ActiveTokens as _, u};
use crate::ui::{DISABLED, Named as _, ROW_INSET, SectionHeader, ShortcutField};
use deck_core::settings::{Section, SettingDescriptor, SettingKind};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The settings below each title, by their keys.
const GROUPS: [(&str, &[&str]); 4] = [
    ("Picking an entry", &["delivery"]),
    (
        "What is kept",
        &[
            "keep_text",
            "keep_formatted",
            "keep_images",
            "keep_files",
            "primary",
        ],
    ),
    (
        "How much is kept",
        &[
            "max_entries",
            "max_days",
            "max_text",
            "max_image",
            "max_total",
        ],
    ),
    ("Privacy", &["ignored_apps", "in_memory"]),
];

/// The view; see the module.
pub(super) struct ClipboardSettingsView {
    shortcut: Entity<ShortcutField>,
    controls: Vec<(SettingDescriptor, Entity<SettingControl>)>,
    scroll: ScrollHandle,
}

impl ClipboardSettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = "Open the history from anywhere";
        let services = Services::global(cx).clone();
        bridge::deliver(services.settings.subscribe(), cx, |this, _, cx| {
            for (_, control) in &this.controls {
                control.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        })
        .detach();
        let controls = ClipboardSettings::descriptors().into_iter().map(|setting| {
            let control = cx.new(|cx| SettingControl::new(setting.clone(), window, cx));
            // An error stands in the row.
            cx.observe(&control, |_, _, cx| cx.notify()).detach();
            (setting, control)
        });
        let controls = controls.collect();
        Self {
            shortcut: ShortcutField::for_command(title, OPEN_HISTORY.into(), window, cx),
            controls,
            scroll: ScrollHandle::new(),
        }
    }

    fn control(&self, key: &str) -> Option<&(SettingDescriptor, Entity<SettingControl>)> {
        self.controls.iter().find(|(setting, _)| {
            let own = setting.id.strip_prefix(ClipboardSettings::NAME);
            own.and_then(|rest| rest.strip_prefix('.')) == Some(key)
        })
    }

    fn render_setting(&self, key: &str, cx: &App) -> Option<AnyElement> {
        let (setting, control) = self.control(key)?;
        let state = control.read(cx);
        let description = match state.note(cx) {
            Some(note) => note.to_owned(),
            None => setting.description.clone(),
        };
        let engine = Services::global(cx).clipboard.engine().ok();
        let status = engine.map(|engine| engine.status());
        let lacks_primary = key == "primary"
            && status.is_some_and(|status| status.backend.is_some() && !status.has_primary);
        let description = match lacks_primary {
            true => "This desktop does not show it to other programs.".to_owned(),
            false => description,
        };
        let is_disabled = lacks_primary || state.unavailable(cx).is_some();
        let row = Row {
            id: format!("clipboard-setting-{key}").into(),
            title: setting.title.clone().into(),
            description: description.into(),
            error: state.error(),
            is_wide: state.is_wide(),
            is_tall: matches!(setting.kind, SettingKind::List),
            is_disabled,
        };
        Some(row.render(control.clone(), cx))
    }
}

/// A title with its explanation, and something to change it with.
struct Row {
    id: SharedString,
    title: SharedString,
    description: SharedString,
    error: Option<SharedString>,
    is_wide: bool,
    /// The control is a list, and the title belongs at its top.
    is_tall: bool,
    is_disabled: bool,
}

impl Row {
    fn new(id: &str, title: &str, description: impl Into<SharedString>) -> Self {
        Self {
            id: id.to_owned().into(),
            title: title.to_owned().into(),
            description: description.into(),
            error: None,
            is_wide: false,
            is_tall: false,
            is_disabled: false,
        }
    }

    fn render(self, control: impl IntoElement, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        div()
            .id(self.id)
            .test_support()
            .flex()
            // The control goes below the text where there is no room for it beside it.
            .flex_wrap()
            .map(|this| match self.is_tall {
                true => this.items_start(),
                false => this.items_center(),
            })
            .justify_end()
            .gap_x(u(24.0))
            .gap_y(u(8.0))
            .px(u(ROW_INSET))
            .py(u(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w(u(200.0))
                    .line_height(u(20.0))
                    .child(
                        div()
                            .when(self.is_disabled, |this| this.opacity(DISABLED))
                            .child(self.title),
                    )
                    .child(
                        div()
                            .text_color(tokens.text_secondary)
                            .child(self.description),
                    )
                    .when_some(self.error, |this, error| {
                        this.child(
                            div()
                                .id("error")
                                .role(Role::Alert)
                                .aria_label(error.clone())
                                .test_support()
                                .text_color(tokens.danger)
                                .child(error),
                        )
                    }),
            )
            .child(
                div()
                    .max_w_full()
                    .when(self.is_wide, |this| this.w_full())
                    .child(control),
            )
            .into_any_element()
    }
}

impl Render for ClipboardSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut groups: Vec<(&str, Vec<AnyElement>)> = GROUPS
            .iter()
            .map(|(title, keys)| {
                let rows = keys.iter().filter_map(|key| self.render_setting(key, cx));
                (*title, rows.collect())
            })
            .collect();
        let shortcut = Row::new(
            "clipboard-shortcut",
            "Open the history from anywhere",
            "These keys open it above the other windows, and close it again.",
        );
        groups[0]
            .1
            .insert(0, shortcut.render(self.shortcut.clone(), cx));

        let engine = Services::global(cx).clipboard.engine().ok();
        let size = engine.map_or(0, |engine| engine.status().size);
        let clear = Row::new(
            "clipboard-clear",
            "Clear the history",
            format!(
                "It takes {} now. This deletes the files at once and cannot be undone.",
                crate::clipboard::bytes(size)
            ),
        );
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(u(8.0))
            .child(
                Button::new("clear-history")
                    .outline()
                    .small()
                    .named("Clear history\u{2026}")
                    .on_click(|_, window, cx| ask_to_clear(false, window, cx)),
            )
            .child(
                Button::new("clear-everything")
                    .outline()
                    .small()
                    .named("Delete everything\u{2026}")
                    .on_click(|_, window, cx| ask_to_clear(true, window, cx)),
            );
        if let Some((_, rows)) = groups.last_mut() {
            rows.push(clear.render(buttons, cx));
        }

        div()
            .size_full()
            .child(
                div()
                    .id("clipboard-settings")
                    .test_support()
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .size_full()
                    .px(u(8.0))
                    .py(u(8.0))
                    .children(groups.into_iter().map(|(title, rows)| {
                        div()
                            .max_w(u(760.0))
                            .pb(u(12.0))
                            .child(SectionHeader::new(title))
                            .children(rows)
                    })),
            )
            .vertical_scrollbar(&self.scroll)
    }
}
