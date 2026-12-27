//! The list of extensions.

use super::detail::extension_menu;
use super::{
    Choice, ExtensionsPage, LIST_CONTEXT, LIST_WIDTH, Listed, OpenSelected, ToggleSelected,
};
use crate::assets::{Assets, icon_path};
use crate::services::sentence;
use crate::theme::{ActiveTokens as _, Tokens, text, u};
use crate::ui::{EntryMenu as _, ICON_GAP, ListRow, ROW_INSET, SectionHeader, icon, row_frame};
use deck_ext::{ExtensionInfo, ExtensionState};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Icon;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The icon of an extension that has none, or one that is not there.
const FALLBACK: &str = "puzzle";

/// Whether there is a Lucide icon with this name.
pub(super) fn is_icon(name: &str) -> bool {
    let icon = Assets.load(&icon_path(name));
    icon.is_ok_and(|icon| icon.is_some())
}

/// Like [`icon`], which is 16 design pixels large whatever it is told.
fn sized_icon(name: &str, size: f32, color: Hsla) -> AnyElement {
    Icon::empty()
        .path(icon_path(name))
        .size(u(size))
        .text_color(color)
        .into_any_element()
}

/// The icon of an extension: its file, or one of the application's.
pub(super) fn picture(info: &ExtensionInfo, size: f32, color: Hsla) -> AnyElement {
    match info.icon_path() {
        Some(path) => img(path)
            .size(u(size))
            .flex_none()
            .with_fallback(move || sized_icon(FALLBACK, size, color))
            .into_any_element(),
        None => {
            let name = info.manifest.as_ref().and_then(|m| m.icon.as_deref());
            let known = name.filter(|name| is_icon(name));
            sized_icon(known.unwrap_or(FALLBACK), size, color)
        }
    }
}

impl Listed {
    /// The state in a word, and its color on a row that is `selected` or not.
    fn state(&self, selected: bool, tokens: &Tokens) -> (&'static str, Hsla) {
        // The usual one is too weak on a selection.
        let quiet = if selected {
            tokens.text_secondary
        } else {
            tokens.text_tertiary
        };
        match &self.info.state {
            ExtensionState::Enabled if self.health.rests_for.is_some() => ("Paused", tokens.danger),
            ExtensionState::Enabled => ("On", quiet),
            ExtensionState::Disabled => ("Off", quiet),
            ExtensionState::NeedsApproval => ("Needs approval", tokens.warning),
            ExtensionState::Broken(_) => ("Broken", tokens.danger),
        }
    }

    /// Its version, who made it and what it does, or why it does not work.
    fn summary(&self) -> String {
        if let ExtensionState::Broken(reason) = &self.info.state {
            return sentence(reason.lines().next().unwrap_or_default());
        }
        let Some(manifest) = &self.info.manifest else {
            return String::new();
        };
        let parts = [
            manifest.version.as_str(),
            manifest.author.as_str(),
            manifest.description.as_str(),
        ];
        let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
        parts.join(" \u{b7} ")
    }
}

impl ExtensionsPage {
    pub(super) fn render_list(&mut self, full: bool, cx: &mut Context<Self>) -> AnyElement {
        let listed = self.extensions().to_vec();
        let (builtin, installed): (Vec<_>, Vec<_>) =
            listed.iter().partition(|listed| listed.info.is_builtin());
        let mut rows = Vec::new();
        let mut shown = None;
        if !builtin.is_empty() {
            rows.push(SectionHeader::new("Built in").into_any_element());
        }
        for listed in &builtin {
            if self.selected.extension() == Some(&listed.info.id) {
                shown = Some(rows.len());
            }
            rows.push(self.render_extension(listed, full, cx));
        }
        rows.push(
            div()
                .when(!builtin.is_empty(), |this| this.pt(u(12.0)))
                .child(SectionHeader::new("Installed"))
                .into_any_element(),
        );
        for listed in &installed {
            if self.selected.extension() == Some(&listed.info.id) {
                shown = Some(rows.len());
            }
            rows.push(self.render_extension(listed, full, cx));
        }
        if std::mem::take(&mut self.reveal)
            && let Some(row) = shown
        {
            // With the title above it, for the first one.
            self.list_scroll
                .scroll_to_item(if row == 1 { 0 } else { row });
        }
        if installed.is_empty() {
            rows.push(
                div()
                    .px(u(ROW_INSET))
                    .py(u(4.0))
                    .text_color(cx.tokens().text_secondary)
                    .child(
                        "Nothing installed yet. Choose Install from folder\u{2026}, or try the \
                         example under Write an extension.",
                    )
                    .into_any_element(),
            );
        }
        let separator = cx.tokens().separator;
        let color = cx.tokens().text_secondary;
        let developer = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child("Write an extension")
            .into_any_element();
        let developer = self.render_row(
            Choice::Developer,
            "Write an extension".into(),
            ListRow::COMPACT,
            icon("code-xml", 16.0, color).into_any_element(),
            developer,
            full,
            cx,
        );
        div()
            .id("extensions-column")
            .role(Role::ListBox)
            .aria_label("Extensions")
            .key_context(LIST_CONTEXT)
            .on_key_down(cx.listener(Self::on_list_key))
            .on_action(cx.listener(|this, _: &OpenSelected, window, cx| {
                this.open_selected(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSelected, window, cx| {
                this.toggle_selected(window, cx);
            }))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .map(|this| {
                if full {
                    this.w_full()
                } else {
                    this.w(u(LIST_WIDTH))
                }
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("extensions-list")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.list_scroll)
                            .flex()
                            .flex_col()
                            .gap(u(2.0))
                            .p(u(8.0))
                            .children(rows),
                    )
                    .vertical_scrollbar(&self.list_scroll),
            )
            .child(div().h(px(1.0)).flex_none().bg(separator))
            .child(div().flex_none().p(u(8.0)).child(developer))
            .into_any_element()
    }

    fn render_extension(
        &mut self,
        listed: &Listed,
        full: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let info = &listed.info;
        let choice = Choice::Extension(info.id.clone());
        let selected = self.selected == choice;
        let dimmed = info.state != ExtensionState::Enabled && !(selected && !full);
        // Alone on the page, the list marks no row as selected.
        let (state, state_color) = listed.state(selected && !full, tokens);
        let name = SharedString::from(info.name().to_owned());
        let picture = picture(info, 16.0, tokens.text_secondary);
        let body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(u(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(dimmed, |this| this.text_color(tokens.text_secondary))
                            .child(name.clone()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("state")
                            .role(Role::Label)
                            .aria_label(state)
                            .test_support()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(u(4.0))
                            .text_size(u(text::SMALL))
                            .text_color(state_color)
                            .when(info.state == ExtensionState::NeedsApproval, |this| {
                                this.child(icon("triangle-alert", 12.0, state_color))
                            })
                            .child(state),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(if selected && !full {
                        tokens.text_secondary
                    } else {
                        tokens.text_tertiary
                    })
                    .child(listed.summary()),
            )
            .into_any_element();
        let label = format!("{name}, {state}").into();
        self.render_row(choice, label, ListRow::TWO_LINES, picture, body, full, cx)
    }

    /// A row like a [`ListRow`], with room for two lines and a focus of its own.
    #[expect(clippy::too_many_arguments, reason = "the parts of a row")]
    fn render_row(
        &mut self,
        choice: Choice,
        label: SharedString,
        height: f32,
        picture: AnyElement,
        body: AnyElement,
        full: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self.row_focus(&choice, cx);
        let id = match &choice {
            Choice::Extension(id) => format!("extension-{id}"),
            Choice::Developer => "developer".to_owned(),
        };
        let selected = self.selected == choice;
        let (on_right, of) = (choice.clone(), choice.extension().map(str::to_owned));
        let on_focus = focus.clone();
        let tokens = cx.tokens();
        // Alone on the page, nothing beside the list shows which row is the selected one.
        row_frame(div().id(SharedString::from(id)), selected && !full, tokens)
            .role(Role::ListBoxOption)
            .aria_label(label)
            .aria_selected(selected)
            .test_support()
            .track_focus(&focus)
            .h(u(height))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .px(u(ROW_INSET))
            .child(picture)
            .child(body)
            .when(full, |this| {
                this.child(icon("chevron-right", 14.0, tokens.text_tertiary))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.choose(choice.clone(), cx);
                if Self::is_stacked(window) {
                    this.detail_open = true;
                    this.focus.focus(window, cx);
                }
            }))
            .entry_menu_of(
                cx.weak_entity(),
                None,
                move |this, window, cx| {
                    if this.selected != on_right || this.review.is_some() {
                        this.choose(on_right.clone(), cx);
                    }
                    // The row stays below the pointer.
                    this.reveal = false;
                    on_focus.focus(window, cx);
                },
                move |this, menu, _, cx| match &of {
                    Some(id) => extension_menu(menu, this, id, cx),
                    None => menu,
                },
            )
            .into_any_element()
    }
}
