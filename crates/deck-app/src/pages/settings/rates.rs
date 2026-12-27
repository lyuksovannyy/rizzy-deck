//! What is below the switch "Download exchange rates": the sources with their credits, how old their rates
//! are, and a button that asks for new ones.

use crate::bridge;
use crate::services::{CurrencySettings, FetchNow, Services, SourceReport};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EntryMenu as _, Named as _, does, icon};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// What the amounts are, which nobody should take for what they will be paid.
const HONEST: &str =
    "These are reference and market rates. A bank or an exchange gives another one.";

/// The state of the sources.
pub(super) struct RateSources {
    /// What came of the last click.
    said: Option<SharedString>,
    _changes: Option<Task<()>>,
}

impl RateSources {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let changes = Services::global(cx).finder.calculator().rate_changes();
        let changes = changes.map(|changes| {
            bridge::deliver(changes, cx, |this: &mut Self, _, cx| {
                this.said = None;
                cx.notify();
            })
        });
        Self {
            said: None,
            _changes: changes,
        }
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        let calculator = Services::global(cx).finder.calculator().clone();
        self.said = match calculator.fetch_rates_now() {
            FetchNow::Started => None,
            FetchNow::NotNeeded => Some(
                "Nothing to do: these came a moment ago, or their source wants to be asked less often."
                    .into(),
            ),
        };
        cx.notify();
    }

    fn open(&mut self, url: &'static str, cx: &mut Context<Self>) {
        let opener = Services::global(cx).finder.opener().clone();
        // It starts another program.
        let opened = cx.background_spawn(async move { opener.open_url(url) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = opened.await {
                // Fails when the page is gone.
                let _ = this.update(cx, |this, cx| {
                    this.said = Some(format!("The page could not be opened: {error}").into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn source(
        &self,
        index: usize,
        source: &SourceReport,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let url = source.credit.url;
        let label = format!(
            "{}. {}. {}. {}",
            source.name,
            source.about,
            source.state,
            source.problem.as_deref().unwrap_or_default()
        );
        div()
            .id(("rate-source", index))
            .role(Role::Group)
            .aria_label(label.trim_end().to_owned())
            .test_support()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_x(u(12.0))
            .line_height(u(20.0))
            .child(
                div()
                    .flex_1()
                    .min_w(u(200.0))
                    .child(source.about)
                    .child(
                        div()
                            .text_size(u(text::SMALL))
                            .text_color(tokens.text_secondary)
                            .child(source.state.clone()),
                    )
                    .children(source.problem.clone().map(|problem| {
                        div()
                            .text_size(u(text::SMALL))
                            .text_color(tokens.warning)
                            .child(problem)
                    })),
            )
            .child(
                // The words that the source asks for.
                Button::new(("open-source", index))
                    .ghost()
                    .small()
                    .accessibility_label(format!("{}: open the website", source.credit.text))
                    .tooltip(url)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.0))
                            .text_size(u(text::SMALL))
                            .text_color(tokens.accent_text)
                            .child(source.credit.text)
                            .child(icon("external-link", 12.0, tokens.accent_text)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.open(url, cx))),
            )
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, menu, _, _| {
                    let open = PopupMenuItem::new("Open Website");
                    menu.item(does(this, open, move |this, _, cx| this.open(url, cx)))
                },
            )
    }
}

impl Render for RateSources {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let services = Services::global(cx).clone();
        let is_on = services.settings.get::<CurrencySettings>().download_rates;
        let report = services.finder.calculator().rates_report();
        let is_fetching = report.as_ref().is_some_and(|report| report.is_fetching);
        let sources = report.map(|report| report.sources).unwrap_or_default();
        let sources: Vec<_> = (sources.iter().enumerate())
            .map(|(index, source)| self.source(index, source, cx))
            .collect();
        let tokens = cx.tokens();
        let said = self.said.clone().filter(|_| !is_fetching);
        div()
            .id("rate-sources")
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .children(sources)
            .child(
                div()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_tertiary)
                    .child(HONEST),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(12.0))
                    .child(
                        Button::new("fetch-rates")
                            .outline()
                            .small()
                            .disabled(!is_on || is_fetching)
                            .icon(icon("refresh-cw", 14.0, tokens.text_secondary))
                            .named(match is_fetching {
                                true => "Fetching\u{2026}",
                                false => "Fetch Now",
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.fetch(cx))),
                    )
                    .when_some(said, |this, said| {
                        this.child(
                            div()
                                .id("rates-said")
                                .role(Role::Status)
                                .aria_label(said.clone())
                                .test_support()
                                .flex_1()
                                .min_w(u(200.0))
                                .text_color(tokens.text_secondary)
                                .child(said),
                        )
                    }),
            )
    }
}
