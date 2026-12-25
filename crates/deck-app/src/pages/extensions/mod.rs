//! Extensions, and the surface they draw on.
//!
//! An extension's interface is a [Native Shell](nsh_platform_gpui) app inside an [`AppView`], a
//! GPUI view like any other. This page shows a small built-in one, which has the application's
//! colors and scale and follows them.

mod example;

use super::Page;
use crate::services::Services;
use crate::theme::{self, ActiveTokens as _, Tokens, radius, text, u};
use crate::ui::{PageScaffold, ROW_INSET, SectionHeader};
use deck_core::serde_json::json;
use deck_core::settings::Appearance;
use gpui_kit::{
    App, AppContext as _, Context, Entity, Hsla, IntoElement, ParentElement as _, Render, Rgba,
    Styled as _, Window, div, px,
};
use nsh_platform_gpui::{App as NshApp, AppOptions, AppView, Root};

/// The page's view.
pub struct ExtensionsPage {
    example: Entity<AppView>,
}

impl Page for ExtensionsPage {
    const ID: &'static str = "extensions";
    const TITLE: &'static str = "Extensions";
    const ICON: &'static str = "puzzle";

    fn install(_: &mut App) {
        nsh_platform_gpui::set_ui_sets(vec![nsh_base::registry()]);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let options = AppOptions {
            transparent: true,
            ..Default::default()
        };
        let example = cx.new(|cx| {
            let view = AppView::new(options, window, cx);
            view.on_error(|error| log::error!("the example extension failed: {error}"));
            style(&view, cx);
            view.load(NshApp::Rust(Root::of::<example::Example>()));
            view
        });
        cx.observe_global::<Tokens>(|this, cx| {
            this.example.update(cx, |view, cx| style(view, cx));
        })
        .detach();
        Self { example }
    }
}

/// Gives the surface the colors and the scale of the application.
fn style(view: &AppView, cx: &mut App) {
    let tokens = cx.tokens().clone();
    let scale = Services::global(cx).settings.get::<Appearance>().ui_scale;
    let colors = json!({
        "background": css(tokens.window.opacity(0.0)),
        "foreground": css(tokens.text),
        "card": css(tokens.raised),
        "card-foreground": css(tokens.text),
        "popover": css(tokens.panel),
        "popover-foreground": css(tokens.text),
        "primary": css(tokens.accent),
        "primary-foreground": css(tokens.on_accent),
        "secondary": css(tokens.raised),
        "secondary-foreground": css(tokens.text),
        "muted": css(tokens.raised),
        "muted-foreground": css(tokens.text_secondary),
        "accent": css(tokens.selected),
        "accent-foreground": css(tokens.text),
        "destructive": css(tokens.danger),
        "border": css(tokens.separator),
        "input": css(tokens.outline),
        "ring": css(tokens.accent),
    });
    let overrides = json!({ "cssVars": {
        "theme": { "radius": format!("{}px", radius::CONTROL) },
        "light": colors,
        "dark": colors,
    }});
    view.set_appearance(
        if tokens.dark {
            nsh_platform_gpui::Appearance::Dark
        } else {
            nsh_platform_gpui::Appearance::Light
        },
        cx,
    );
    view.set_ui_scale(scale as f32, cx);
    if let Err(error) = view.set_theme_overrides(Some(&overrides.to_string()), cx) {
        log::error!("the example extension cannot take the theme: {error}");
    }
}

/// A color as CSS writes it, with its opacity.
fn css(color: Hsla) -> String {
    let alpha = Rgba::from(color).a;
    let byte = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("{}{byte:02x}", theme::to_rgb(color).to_hex())
}

impl Render for ExtensionsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        PageScaffold::new(Self::TITLE).content(
            div()
                .size_full()
                .flex()
                .flex_col()
                .px(u(20.0))
                .py(u(8.0))
                .text_size(u(text::BODY))
                .child(div().ml(u(-ROW_INSET)).child(SectionHeader::new("Built in")))
                .child(
                    div()
                        .pt(u(4.0))
                        .pb(u(12.0))
                        .text_color(tokens.text_secondary)
                        .child("Extensions draw their interface with Native Shell. This one is part of rizzy-deck."),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .rounded(px(radius::PANEL))
                        .border_1()
                        .border_color(tokens.separator)
                        .overflow_hidden()
                        .child(self.example.clone()),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::color::Rgb;

    #[test]
    fn colors_keep_their_opacity() {
        assert_eq!(css(theme::alpha(Rgb::new(16, 32, 48), 0.5)), "#10203080");
    }
}
