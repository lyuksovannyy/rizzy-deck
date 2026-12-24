//! The settings page.
//!
//! It is generated from the descriptors in the settings store, so a feature that
//! [registers a section](crate::services::Services::register_section) has its settings here
//! without further work. [`focus`] opens the page at one setting.

mod appearance;
mod control;
mod shortcut;

pub use control::SettingControl;

use super::Page;
use crate::bridge;
use crate::mod_key;
use crate::palette::section_title;
use crate::services::{Request, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EmptyState, ListRow, PageScaffold, SectionHeader, icon};
use deck_core::settings::SettingDescriptor;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::time::Duration;

/// How long a setting stays highlighted after the palette has led to it.
const HIGHLIGHT: Duration = Duration::from_secs(2);

/// The settings that were asked for before a page existed to show them.
#[derive(Default)]
struct Target(Option<String>);

impl Global for Target {}

/// Opens the main window at the settings page, at a setting by its descriptor's id.
pub fn focus(id: impl Into<String>, cx: &App) {
    Services::global(cx).request(Request::OpenSetting(Some(id.into())));
}

/// Leads the settings page, once it is shown, to this setting.
pub(crate) fn set_target(id: String, cx: &mut App) {
    cx.set_global(Target(Some(id)));
}

actions!(
    settings,
    [
        /// Puts the cursor in the search field.
        Search
    ]
);

/// The page's view.
pub struct SettingsPage {
    search: Entity<InputState>,
    descriptors: Vec<SettingDescriptor>,
    /// The section shown while there is no search.
    section: String,
    /// The control of each setting that has been shown.
    controls: HashMap<String, Entity<SettingControl>>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    /// The setting the user was led to.
    highlighted: Option<String>,
    _highlight: Option<Task<()>>,
}

impl Page for SettingsPage {
    const ID: &'static str = "settings";
    const TITLE: &'static str = "Settings";
    const ICON: &'static str = "settings";

    fn install(cx: &mut App) {
        cx.default_global::<Target>();
        cx.bind_keys([KeyBinding::new(mod_key!("f"), Search, Some("Settings"))]);
        // Beats the search inside a text field.
        cx.bind_keys([KeyBinding::new(
            mod_key!("f"),
            Search,
            Some("Settings > Input"),
        )]);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search settings\u{2026}"));
        cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.highlighted = None;
                this.scroll.set_offset(point(px(0.0), px(0.0)));
                cx.notify();
            }
        })
        .detach();
        bridge::deliver(
            services.settings.subscribe(),
            cx,
            |this: &mut Self, _, cx| {
                // A feature may have registered a section in the meantime.
                this.descriptors = Services::global(cx).settings.all_descriptors();
                for control in this.controls.values() {
                    control.update(cx, |_, cx| cx.notify());
                }
                cx.notify();
            },
        )
        .detach();
        cx.observe_global_in::<Target>(window, |this, window, cx| this.go_to_target(window, cx))
            .detach();

        let descriptors = services.settings.all_descriptors();
        let mut this = Self {
            search,
            section: descriptors
                .first()
                .map(|setting| setting.section.clone())
                .unwrap_or_default(),
            descriptors,
            controls: HashMap::new(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            highlighted: None,
            _highlight: None,
        };
        this.go_to_target(window, cx);
        this
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl SettingsPage {
    /// Shows a section, by [`deck_core::settings::Section::NAME`].
    pub fn show_section(&mut self, section: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
        });
        section.clone_into(&mut self.section);
        self.highlighted = None;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn go_to_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = cx
            .try_global::<Target>()
            .and_then(|target| target.0.clone())
        else {
            return;
        };
        cx.set_global(Target(None));
        let Some(setting) = self.descriptors.iter().find(|setting| setting.id == id) else {
            log::warn!("there is no setting {id:?} to open");
            return;
        };
        let section = setting.section.clone();
        let index = self
            .descriptors
            .iter()
            .filter(|setting| setting.section == section)
            .position(|setting| setting.id == id);
        self.show_section(&section, window, cx);
        if let Some(index) = index {
            // The section's title comes first.
            self.scroll.scroll_to_item(index + 1);
        }
        let control = self.control(&id, window, cx);
        if let Some(control) = control {
            window.defer(cx, move |window, cx| {
                control.update(cx, |control, cx| control.focus(window, cx));
            });
        }
        self.highlighted = Some(id);
        self._highlight = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HIGHLIGHT).await;
            // Fails when the window was closed, and then there is nothing to do.
            let _ = this.update(cx, |this, cx| {
                this.highlighted = None;
                cx.notify();
            });
        }));
    }

    /// The control of a setting, made when it is first needed.
    fn control(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SettingControl>> {
        if let Some(control) = self.controls.get(id) {
            return Some(control.clone());
        }
        let setting = self.descriptors.iter().find(|setting| setting.id == id)?;
        let setting = setting.clone();
        let control = cx.new(|cx| SettingControl::new(setting, window, cx));
        self.controls.insert(id.to_owned(), control.clone());
        Some(control)
    }

    fn sections(&self) -> Vec<&str> {
        let mut sections: Vec<&str> = Vec::new();
        for setting in &self.descriptors {
            if !sections.contains(&setting.section.as_str()) {
                sections.push(&setting.section);
            }
        }
        sections
    }

    fn render_row(
        &mut self,
        setting: &SettingDescriptor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let control = self.control(&setting.id, window, cx)?;
        let tokens = cx.tokens();
        let highlighted = self.highlighted.as_ref() == Some(&setting.id);
        let error = control.read(cx).error();
        Some(
            div()
                .id(SharedString::from(format!("setting-{}", setting.id)))
                .flex()
                .items_center()
                .gap(u(24.0))
                .px(u(10.0))
                .py(u(12.0))
                .rounded(px(radius::CONTROL))
                .when(highlighted, |this| this.bg(tokens.selected))
                .child(
                    div()
                        .flex_1()
                        .min_w(u(120.0))
                        .flex()
                        .flex_col()
                        .gap(u(2.0))
                        .line_height(u(18.0))
                        .child(setting.title.clone())
                        .when(!setting.description.is_empty(), |this| {
                            this.child(
                                div()
                                    .text_color(tokens.text_secondary)
                                    .child(setting.description.clone()),
                            )
                        })
                        .when_some(error, |this, error| {
                            this.child(div().text_color(tokens.danger).child(error))
                        }),
                )
                .child(control),
        )
    }
}

/// Whether every word of `query` occurs in the setting's title, description, keywords or section.
fn matches(setting: &SettingDescriptor, query: &str) -> bool {
    let mut text = format!(
        "{} {} {}",
        setting.title,
        setting.description,
        section_title(&setting.section)
    );
    for keyword in &setting.keywords {
        text.push(' ');
        text.push_str(keyword);
    }
    let text = text.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().trim().to_owned();
        let shown: Vec<SettingDescriptor> = self
            .descriptors
            .iter()
            .filter(|setting| {
                if query.is_empty() {
                    setting.section == self.section
                } else {
                    matches(setting, &query)
                }
            })
            .cloned()
            .collect();

        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, setting) in shown.iter().enumerate() {
            let first = index == 0 || shown[index - 1].section != setting.section;
            if first {
                rows.push(
                    div()
                        .when(index > 0, |this| this.pt(u(16.0)))
                        .child(SectionHeader::new(section_title(&setting.section)))
                        .into_any_element(),
                );
            }
            let row = self.render_row(setting, window, cx);
            let separator = cx.tokens().separator;
            rows.push(
                div()
                    .when(!first, |this| {
                        this.child(div().h(px(1.0)).mx(u(10.0)).bg(separator))
                    })
                    .children(row)
                    .into_any_element(),
            );
        }

        let tokens = cx.tokens();
        let sections = self
            .sections()
            .into_iter()
            .map(|section| {
                let name = section.to_owned();
                ListRow::new(
                    SharedString::from(format!("section-{section}")),
                    section_title(section),
                )
                .height(32.0)
                .role(Role::Tab)
                .tab_stop()
                .selected(query.is_empty() && section == self.section)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_section(&name, window, cx);
                }))
            })
            .collect::<Vec<_>>();

        let search = div().w(u(240.0)).child(
            Input::new(&self.search)
                .id("settings-search")
                .aria_label("Search settings")
                .cleanable(true)
                .text_size(u(text::BODY))
                .prefix(icon("search", 14.0, tokens.text_tertiary)),
        );

        let content = if rows.is_empty() {
            EmptyState::new(
                "search-x",
                "No settings found",
                format!("Nothing matches \u{201c}{query}\u{201d}."),
            )
            .into_any_element()
        } else {
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .id("settings-list")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .px(u(10.0))
                        .pt(u(4.0))
                        .pb(u(16.0))
                        .children(rows),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };

        div()
            .key_context("Settings")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.search
                    .update(cx, |search, cx| search.focus(window, cx));
            }))
            .size_full()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(
                PageScaffold::new(Self::TITLE).action(search).content(
                    div()
                        .size_full()
                        .flex()
                        .child(
                            div()
                                .id("settings-sections")
                                .role(Role::TabList)
                                .aria_label("Sections")
                                .w(u(168.0))
                                .flex_none()
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap(u(2.0))
                                .p(u(10.0))
                                .children(sections),
                        )
                        .child(div().w(px(1.0)).h_full().bg(tokens.separator))
                        .child(div().flex_1().min_w_0().h_full().child(content)),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_core::settings::SettingKind;

    #[test]
    fn finds_settings_by_any_of_their_words() {
        let setting =
            SettingDescriptor::new("general", "x", "Launch at login", SettingKind::Toggle)
                .with_description("Start when you sign in.")
                .with_keywords(["autostart"]);
        for query in ["login", "LAUNCH log", "sign", "autost", "general start"] {
            assert!(matches(&setting, query), "{query}");
        }
        assert!(!matches(&setting, "launch theme"));
    }
}
