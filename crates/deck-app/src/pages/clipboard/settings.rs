//! The settings of the clipboard history on its own page, with the shortcut and what can be cleared.

use super::ask_to_clear;
use crate::bridge;
use crate::pages::settings::SettingControl;
use crate::services::{ClipboardSettings, OPEN_HISTORY, Services};
use crate::theme::{ActiveTokens as _, u};
use crate::ui::{DISABLED, Named as _, ROW_INSET, SectionHeader, ShortcutField};
use deck_clipboard::SourceApp;
use deck_clipboard::ignore::{is_ignored, is_password_manager};
use deck_core::settings::{Section, SettingDescriptor};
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
            "forget_after",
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
    /// Whether the ignored applications are shown one by one.
    edits_apps: bool,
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
            control.update(cx, |control, cx| {
                control.set_placeholder("Name of an app, such as Signal", window, cx);
            });
            // An error stands in the row.
            cx.observe(&control, |_, _, cx| cx.notify()).detach();
            (setting, control)
        });
        let controls = controls.collect();
        Self {
            shortcut: ShortcutField::for_command(title, OPEN_HISTORY.into(), window, cx),
            controls,
            edits_apps: false,
            scroll: ScrollHandle::new(),
        }
    }

    fn control(&self, key: &str) -> Option<&(SettingDescriptor, Entity<SettingControl>)> {
        self.controls.iter().find(|(setting, _)| {
            let own = setting.id.strip_prefix(ClipboardSettings::NAME);
            own.and_then(|rest| rest.strip_prefix('.')) == Some(key)
        })
    }

    /// The ignored applications: how many there are, or all of them with what can be added.
    fn render_apps(&self, control: &Entity<SettingControl>, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let services = Services::global(cx);
        let ignored = services.settings.get::<ClipboardSettings>().ignored_apps;
        let toggle = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .outline()
                .small()
                .named(label)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.edits_apps = !this.edits_apps;
                    cx.notify();
                }))
        };
        if !self.edits_apps {
            let summary = div()
                .max_w(u(240.0))
                .truncate()
                .text_color(tokens.text_secondary)
                .child(summary_of(&ignored));
            return div()
                .flex()
                .items_center()
                .gap(u(12.0))
                .child(summary)
                .child(toggle("edit-apps", "Edit\u{2026}", cx))
                .into_any_element();
        }
        let seen = services.clipboard.engine().map(|engine| {
            let mut seen: Vec<String> = Vec::new();
            for tab in engine.snapshot().tabs {
                for app in tab.all().filter_map(|entry| entry.app.clone()) {
                    let is_new = !seen.contains(&app)
                        && !is_ignored(
                            &ignored,
                            &SourceApp {
                                name: app.clone(),
                                ids: Vec::new(),
                            },
                        );
                    if is_new && seen.len() < SUGGESTIONS {
                        seen.push(app);
                    }
                }
            }
            seen
        });
        let seen = seen.unwrap_or_default();
        let suggestions = (!seen.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(4.0))
                .child(
                    div()
                        .text_color(tokens.text_tertiary)
                        .child("You copied in:"),
                )
                .children(seen.into_iter().enumerate().map(|(place, app)| {
                    Button::new(("suggested-app", place))
                        .outline()
                        .small()
                        .accessibility_label(format!("Ignore {app}"))
                        .tooltip(format!("Ignore {app}"))
                        .child(app.clone())
                        .on_click(move |_, _, cx| {
                            let services = Services::global(cx);
                            let added = (services.settings).update::<ClipboardSettings>(|it| {
                                it.ignored_apps.push(app.clone());
                            });
                            if let Err(error) = added {
                                services.notify.error("The app is not ignored", error);
                            }
                        })
                }))
        });
        div()
            .w(u(240.0))
            .flex()
            .flex_col()
            .gap(u(8.0))
            .child(control.clone())
            .children(suggestions)
            .child(div().flex().child(toggle("close-apps", "Done", cx)))
            .into_any_element()
    }

    fn render_setting(&self, key: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (setting, control) = self.control(key)?;
        let state = control.read(cx);
        let description = match state.note(cx) {
            Some(note) => note.to_owned(),
            None => setting.description.clone(),
        };
        let clipboard = &Services::global(cx).clipboard;
        let lacks_primary = key == "primary"
            && clipboard.engine().is_ok_and(|engine| {
                let status = engine.status();
                status.backend.is_some() && !status.has_primary
            });
        let is_apps = key == "ignored_apps";
        let description = if lacks_primary {
            "This desktop does not show it to other programs.".to_owned()
        } else if is_apps && clipboard.ignores_nothing() {
            "These are recorded: this desktop does not tell which app you copy in. What a password \
             manager marks as a secret is still never kept."
                .to_owned()
        } else {
            description
        };
        let is_disabled = lacks_primary || state.unavailable(cx).is_some();
        let row = Row {
            id: format!("clipboard-setting-{key}").into(),
            title: setting.title.clone().into(),
            description: description.into(),
            error: state.error(),
            is_wide: state.is_wide(),
            is_tall: is_apps && self.edits_apps,
            is_disabled,
        };
        let control = control.clone();
        Some(match is_apps {
            true => {
                let apps = self.render_apps(&control, cx);
                row.render(apps, cx)
            }
            false => row.render(control, cx),
        })
    }
}

/// How many applications of the history are offered for the list of ignored ones.
const SUGGESTIONS: usize = 6;

/// The ignored applications in a few words: "13 password managers, Signal".
fn summary_of(ignored: &[String]) -> String {
    let managers = ignored
        .iter()
        .filter(|app| is_password_manager(app))
        .count();
    let managers = match managers {
        0 => None,
        1 => ignored.iter().find(|app| is_password_manager(app)).cloned(),
        count => Some(format!("{count} password managers")),
    };
    let others = ignored.iter().filter(|app| !is_password_manager(app));
    let all: Vec<String> = managers.into_iter().chain(others.cloned()).collect();
    match all.is_empty() {
        true => "None".to_owned(),
        false => all.join(", "),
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

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn ignored_apps_are_told_in_a_few_words() {
        let summary = |apps: &[&str]| {
            let apps: Vec<_> = apps.iter().map(|app| (*app).to_owned()).collect();
            summary_of(&apps)
        };
        assert_eq!(summary(&[]), "None");
        assert_eq!(summary(&["Signal"]), "Signal");
        assert_eq!(summary(&["KeePassXC", "Signal"]), "KeePassXC, Signal");
        assert_eq!(
            summary(&["KeePassXC", "Signal", "Proton Pass"]),
            "2 password managers, Signal"
        );
    }

    #[test]
    fn every_setting_has_a_place() {
        let shown: Vec<_> = GROUPS.iter().flat_map(|(_, keys)| *keys).collect();
        for setting in ClipboardSettings::descriptors() {
            let key = setting.id.split('.').nth(1).unwrap();
            assert!(shown.contains(&&key), "{key}");
        }
    }
}
