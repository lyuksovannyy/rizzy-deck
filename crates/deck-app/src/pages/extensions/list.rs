//! The list of extensions.

use super::{Choice, ExtensionsPage, LIST_WIDTH, Listed};
use crate::assets::{Assets, icon_path};
use crate::services::sentence;
use crate::theme::{ActiveTokens as _, Tokens, radius, text, u};
use crate::ui::{ICON_GAP, ROW_INSET, SectionHeader, icon};
use deck_ext::{ExtensionInfo, ExtensionState};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The icon of an extension that has none, or one that is not there.
const FALLBACK: &str = "puzzle";

/// The Lucide icon with this name, or the usual one.
pub(super) fn known_icon(name: Option<&str>) -> SharedString {
    let known = name.filter(|name| {
        let icon = Assets.load(&icon_path(name));
        icon.is_ok_and(|icon| icon.is_some())
    });
    known.unwrap_or(FALLBACK).to_owned().into()
}

/// The icon of an extension: its file, or one of the application's.
pub(super) fn picture(info: &ExtensionInfo, size: f32, color: Hsla) -> AnyElement {
    match info.icon_path() {
        Some(path) => img(path).size(u(size)).flex_none().into_any_element(),
        None => {
            let name = info.manifest.as_ref().and_then(|m| m.icon.as_deref());
            icon(&known_icon(name), size, color).into_any_element()
        }
    }
}

impl Listed {
    /// The state in a word, and its color.
    pub(super) fn state(&self, tokens: &Tokens) -> (&'static str, Hsla) {
        match &self.info.state {
            ExtensionState::Enabled if self.health.rests_for.is_some() => {
                ("Resting", tokens.danger)
            }
            ExtensionState::Enabled => ("On", tokens.text_tertiary),
            ExtensionState::Disabled => ("Off", tokens.text_tertiary),
            ExtensionState::NeedsApproval => ("Needs approval", tokens.accent_text),
            ExtensionState::Broken(_) => ("Broken", tokens.danger),
        }
    }

    /// Who made it and what it does, or why it does not work.
    fn summary(&self) -> String {
        if let ExtensionState::Broken(reason) = &self.info.state {
            return sentence(reason.lines().next().unwrap_or_default());
        }
        let Some(manifest) = &self.info.manifest else {
            return String::new();
        };
        let parts = [manifest.author.as_str(), manifest.description.as_str()];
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
        if !builtin.is_empty() {
            rows.push(SectionHeader::new("Built in").into_any_element());
        }
        for listed in &builtin {
            rows.push(self.render_extension(listed, full, cx));
        }
        rows.push(
            div()
                .when(!builtin.is_empty(), |this| this.pt(u(12.0)))
                .child(SectionHeader::new("Installed"))
                .into_any_element(),
        );
        for listed in &installed {
            rows.push(self.render_extension(listed, full, cx));
        }
        if installed.is_empty() {
            rows.push(
                div()
                    .px(u(ROW_INSET))
                    .py(u(4.0))
                    .text_color(cx.tokens().text_secondary)
                    .child("None yet. An extension is a folder with a manifest.json; install one from there.")
                    .into_any_element(),
            );
        }
        rows.push(div().flex_1().min_h(u(12.0)).into_any_element());
        let color = cx.tokens().text_secondary;
        let developer = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child("Write an extension")
            .into_any_element();
        rows.push(self.render_row(
            Choice::Developer,
            "Write an extension".into(),
            36.0,
            icon("code-xml", 16.0, color).into_any_element(),
            developer,
            full,
            cx,
        ));
        div()
            .id("extensions-list")
            .role(Role::ListBox)
            .aria_label("Extensions")
            .on_key_down(cx.listener(Self::on_list_key))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(u(2.0))
            .p(u(8.0))
            .map(|this| {
                if full {
                    this.w_full()
                } else {
                    this.w(u(LIST_WIDTH))
                }
            })
            .children(rows)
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
        let dimmed = info.state != ExtensionState::Enabled;
        let (state, state_color) = listed.state(tokens);
        let version = info.manifest.as_ref().map(|m| m.version.clone());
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
                    .children(version.map(|version| {
                        div()
                            .flex_none()
                            .text_size(u(text::SMALL))
                            .text_color(tokens.text_tertiary)
                            .child(version)
                    }))
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("state")
                            .role(Role::Label)
                            .aria_label(state)
                            .test_support()
                            .flex_none()
                            .text_size(u(text::SMALL))
                            .text_color(state_color)
                            .child(state),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(if selected {
                        tokens.text_secondary
                    } else {
                        tokens.text_tertiary
                    })
                    .child(listed.summary()),
            )
            .into_any_element();
        let label = format!("{name}, {state}").into();
        self.render_row(choice, label, 52.0, picture, body, full, cx)
    }

    /// A row like [`crate::ui::ListRow`], with room for two lines and a focus of its own.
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
        let tokens = cx.tokens();
        let ring = tokens.accent;
        // Alone on the page, nothing beside the list shows which row is the selected one.
        let (rest, hovered, pressed) = if selected && !full {
            (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            )
        } else {
            (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
        };
        div()
            .id(SharedString::from(id))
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
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(ring.opacity(0.0))
            .bg(rest)
            .hover(|style| style.bg(hovered))
            .active(|style| style.bg(pressed))
            .focus_visible(|style| style.border_color(ring))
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
            .into_any_element()
    }
}
