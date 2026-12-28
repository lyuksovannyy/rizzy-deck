//! The settings page.
//!
//! It is generated from the descriptors in the settings store, so a feature that
//! [registers a section](crate::services::Services::register_section) has its settings here
//! without further work. [`focus`] opens the page at one setting.

mod appearance;
mod control;
mod currencies;
mod default_app;
mod entries;
mod layout;
mod linked;
mod music_providers;
mod rates;
mod song_service;
mod typing;

pub use control::{SettingControl, SettingValues};
pub(crate) use entries::{EntryForm, EntryFormEvent};
pub(crate) use music_providers::provider_icon;

use super::Page;
use crate::palette::section_title;
use crate::services::{Request, Services};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    DISABLED, EmptyState, EntryMenu as _, ListRow, PageScaffold, ROW_INSET, SearchField,
    SectionHeader, setting_text,
};
use crate::{bridge, builtin_keys};
use deck_core::settings::{General, Section as _, SettingDescriptor};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::time::Duration;

/// How long a setting stays highlighted after the palette has led to it.
const HIGHLIGHT: Duration = Duration::from_secs(2);

/// The width of the page, in design pixels, below which the sections are above the settings instead
/// of beside them.
const STACKED_BELOW: f32 = 560.0;

/// The sections in the order of the page: the application, then the features as in the sidebar.
const SECTIONS: [&str; 21] = [
    "general",
    "appearance",
    "palette",
    "calculator",
    "currency",
    "recorder",
    "capture",
    "virtual_camera",
    "sunbird",
    "viewer",
    "audio",
    "routing",
    "soundboard",
    "songs",
    "radial",
    "clipboard",
    "keyboard_layout",
    "emoji",
    "scan",
    "input",
    "ai",
];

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
    /// The list of the sections, which is longer than a small window.
    sections_scroll: ScrollHandle,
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
        currencies::bind_keys(cx);
        music_providers::bind_keys(cx);
        cx.bind_keys([builtin_keys::SEARCH_SETTINGS.bind(Search, Some("Settings"), cx)]);
        // Beats the search inside a text field.
        cx.bind_keys([builtin_keys::SEARCH_SETTINGS.bind(Search, Some("Settings > Input"), cx)]);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let search = SearchField::state("settings", window, cx);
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
                let settings = &Services::global(cx).settings;
                let new = layout::with_others(settings.all_descriptors());
                // A control keeps the choices it was made with.
                let find = |list: &[SettingDescriptor], id: &str| {
                    list.iter().find(|setting| setting.id == id).cloned()
                };
                this.controls
                    .retain(|id, _| find(&new, id) == find(&this.descriptors, id));
                this.descriptors = new;
                for control in this.controls.values() {
                    control.update(cx, |_, cx| cx.notify());
                }
                cx.notify();
            },
        )
        .detach();
        cx.observe_global_in::<Target>(window, |this, window, cx| this.go_to_target(window, cx))
            .detach();
        // The list may get lower, or become a row. A window that is only moved comes here, too.
        let mut size = window.viewport_size();
        cx.observe_window_bounds(window, move |this, window, cx| {
            if std::mem::replace(&mut size, window.viewport_size()) != window.viewport_size() {
                this.reveal_section(cx);
            }
        })
        .detach();

        let descriptors = layout::with_others(services.settings.all_descriptors());
        let mut this = Self {
            search,
            section: General::NAME.to_owned(),
            descriptors,
            controls: HashMap::new(),
            scroll: ScrollHandle::new(),
            sections_scroll: ScrollHandle::new(),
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
        self.reveal_section(cx);
    }

    /// Scrolls the list of the sections to the one that is shown, if it is not in view.
    fn reveal_section(&self, cx: &mut Context<Self>) {
        let sections = self.sections();
        if let Some(index) = sections.iter().position(|section| *section == self.section) {
            self.sections_scroll.scroll_to_item(index);
        }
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
        // Those of extensions and the like keep their order, at the end.
        sections.sort_by_key(|section| {
            let place = SECTIONS.iter().position(|known| known == section);
            place.unwrap_or(SECTIONS.len())
        });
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
        let (wide, of) = (control.read(cx).is_wide(), control.downgrade());
        let (error, note, disabled) = {
            let control = control.read(cx);
            let disabled = control.unavailable(cx).is_some();
            let error = control.error();
            let error = error.or_else(|| layout::problem(&setting.id, cx));
            (error, control.note(cx), disabled)
        };
        let below = control.read(cx).below(cx);
        let description = note.unwrap_or_else(|| setting.description.clone().into());
        Some(
            div()
                .id(SharedString::from(format!("setting-{}", setting.id)))
                .test_support()
                .flex()
                // The control goes below the text where there is no room for it beside it.
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap_x(u(24.0))
                .gap_y(u(8.0))
                .px(u(ROW_INSET))
                .py(u(12.0))
                .rounded(px(radius::CONTROL))
                .when(highlighted, |this| this.bg(tokens.selected))
                .child(
                    setting_text(&description)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .when(disabled, |this| this.opacity(DISABLED))
                                .child(setting.title.clone()),
                        )
                        .when(!description.is_empty(), |this| {
                            this.child(
                                div()
                                    .id("description")
                                    .role(Role::Label)
                                    .aria_label(description.clone())
                                    .test_support()
                                    .text_color(tokens.text_secondary)
                                    .child(description),
                            )
                        })
                        .when_some(error, |this, error| {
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
                        .when(wide, |this| this.w_full())
                        .child(control),
                )
                .children(below.map(|below| div().w_full().child(below)))
                .entry_menu_of(
                    of,
                    None,
                    |_, _, _| {},
                    |control, menu, _, cx| SettingControl::menu(control, menu, cx),
                ),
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
                        this.child(div().h(px(1.0)).mx(u(ROW_INSET)).bg(separator))
                    })
                    .children(row)
                    .into_any_element(),
            );
        }

        let stacked = page_width(window) < STACKED_BELOW;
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

        let search =
            SearchField::new("settings-search", &self.search, "Search settings").in_header();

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
                        .px(u(8.0))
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
                        .when(stacked, |this| this.flex_col())
                        .child(
                            div()
                                .id("settings-sections")
                                .role(Role::TabList)
                                .aria_label("Sections")
                                .test_support()
                                .track_scroll(&self.sections_scroll)
                                .flex_none()
                                .flex()
                                .gap(u(2.0))
                                .p(u(8.0))
                                .map(|this| {
                                    if stacked {
                                        this.w_full().overflow_x_scroll().children(
                                            sections.into_iter().map(|section| {
                                                div().w(u(120.0)).flex_none().child(section)
                                            }),
                                        )
                                    } else {
                                        this.w(u(188.0))
                                            .h_full()
                                            .overflow_y_scroll()
                                            .flex_col()
                                            .children(sections)
                                    }
                                }),
                        )
                        .child(div().flex_none().bg(tokens.separator).map(|this| {
                            if stacked {
                                this.h(px(1.0)).w_full()
                            } else {
                                this.w(px(1.0)).h_full()
                            }
                        }))
                        .child(div().flex_1().min_w_0().min_h_0().child(content)),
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
