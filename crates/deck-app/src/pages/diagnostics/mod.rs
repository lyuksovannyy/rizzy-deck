//! What works on this computer, and what does not: every service with its state, and for each
//! problem in [`Diagnostics`](crate::services::Diagnostics) the way to fix it.

mod problems;

pub use problems::Indicator;
pub(crate) use problems::{
    failures, from_failure, header, header_link, open, open_file, place, row,
};

use super::Page;
use super::shortcuts::labeled;
use crate::bridge;
use crate::services::{
    BindingFailure, Condition, Diagnostic, Request, ServiceReport, Services, Severity,
};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EmptyState, PageScaffold};
use deck_hotkeys::{BindingState, HotkeyStatus};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::*;
use std::collections::HashSet;
use std::time::Duration;

/// How long changes must rest before the services are asked again. Many come at once at the start.
const REST: Duration = Duration::from_millis(100);

/// Opens the page.
pub fn open_diagnostics(cx: &mut App) {
    Services::global(cx).request(Request::OpenPage(DiagnosticsPage::ID.into()));
}

/// The page's view.
pub struct DiagnosticsPage {
    problems: Vec<Diagnostic>,
    /// `None` until the services have been asked.
    services: Option<Vec<ServiceReport>>,
    /// The shortcuts that the user can set in the desktop's settings.
    refused: HashSet<String>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    looking: Option<Task<()>>,
    _follow: Vec<Task<()>>,
}

impl Page for DiagnosticsPage {
    const ID: &'static str = "diagnostics";
    const TITLE: &'static str = "Diagnostics";
    const ICON: &'static str = "stethoscope";

    fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let follow = vec![
            bridge::deliver(
                services.diagnostics.subscribe(),
                cx,
                |this: &mut Self, _, cx| {
                    this.problems = Services::global(cx).diagnostics.list();
                    this.look(cx);
                },
            ),
            bridge::deliver(services.changes(), cx, |this: &mut Self, _, cx| {
                this.look(cx);
            }),
            bridge::deliver(
                services.shortcuts.subscribe(),
                cx,
                |this: &mut Self, _, cx| this.look(cx),
            ),
        ];
        Self {
            problems: services.diagnostics.list(),
            services: None,
            refused: HashSet::new(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            looking: None,
            _follow: follow,
        }
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        if visible {
            // The user may have come back from fixing something, which nothing announces.
            self.look(cx);
        }
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl DiagnosticsPage {
    /// Whether the services have been asked how they are doing.
    pub fn is_ready(&self) -> bool {
        self.services.is_some()
    }

    /// Asks every service again, in the background.
    fn look(&mut self, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        let rest = if self.is_ready() {
            REST
        } else {
            Duration::ZERO
        };
        let timer = cx.background_executor().timer(rest);
        let found = cx.background_spawn(async move {
            timer.await;
            let refused = services.shortcuts.system_status().map(|it| refused(&it));
            (services.overview(), refused.unwrap_or_default())
        });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let (services, refused) = found.await;
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.services = Some(services);
                this.refused = refused;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The services that no problem has listed already, by how they are doing.
    fn groups(&self) -> Vec<(&'static str, Vec<&ServiceReport>)> {
        let is_listed = |report: &ServiceReport| {
            (self.problems.iter()).any(|problem| problem.service == report.service)
        };
        let services = self.services.as_deref().unwrap_or_default();
        let of = |wanted: &[Condition]| -> Vec<&ServiceReport> {
            (services.iter())
                .filter(|report| wanted.contains(&report.condition) && !is_listed(report))
                .collect()
        };
        let groups = [
            (
                "Needs setup",
                of(&[Condition::NeedsSetup, Condition::Limited]),
            ),
            ("Starting", of(&[Condition::Starting])),
            ("Working", of(&[Condition::Working])),
            ("Off", of(&[Condition::Off])),
        ];
        (groups.into_iter())
            .filter(|(_, reports)| !reports.is_empty())
            .collect()
    }

    fn render_list(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.services.is_none() && self.problems.is_empty() {
            return EmptyState::new(
                "loader-circle",
                "Looking at the services\u{2026}",
                "This takes a moment.",
            )
            .into_any_element();
        }
        let mut rows = problems::render_list(self.problems.clone(), &self.refused, window, cx);
        for (title, reports) in self.groups() {
            let spaced = !rows.is_empty();
            rows.push(header(title, None::<Button>, spaced).into_any_element());
            rows.extend(
                (reports.into_iter())
                    .map(|report| problems::service_row(report, cx).into_any_element()),
            );
        }
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("diagnostics-list")
                    .role(Role::List)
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
    }

    /// The state of everything in a few words.
    fn summary(&self) -> String {
        let serious = (self.problems.iter())
            .filter(|problem| problem.severity >= Severity::Warning)
            .count();
        let working = (self.services.iter().flatten())
            .filter(|report| report.condition == Condition::Working)
            .count();
        let total = self.services.as_ref().map_or(0, Vec::len);
        let problems = match serious {
            0 => "No problems found".to_owned(),
            1 => "1 problem".to_owned(),
            count => format!("{count} problems"),
        };
        if total == 0 {
            problems
        } else {
            format!("{problems}. {working} of {total} services work fully.")
        }
    }
}

/// The shortcuts that failed and that the user can set in the desktop's settings.
fn refused(system: &HotkeyStatus) -> HashSet<String> {
    (system.bindings.iter())
        .filter(|binding| binding.state == BindingState::Failed)
        .filter(|binding| BindingFailure::of(binding, system).desktop_settings)
        .map(|binding| binding.id.clone())
        .collect()
}

impl Render for DiagnosticsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (color, secondary) = (cx.tokens().text, cx.tokens().text_secondary);
        let content = self.render_list(window, cx);
        let (problems, services) = (self.problems.clone(), self.services.clone());
        let copy = labeled(Button::new("copy-report").ghost().small(), "Copy report").on_click(
            move |_, _, cx| {
                let report = problems::report(&problems, services.as_deref().unwrap_or_default());
                cx.write_to_clipboard(ClipboardItem::new_string(report));
                Services::global(cx).notify.info("Diagnostics copied", "");
            },
        );
        div()
            .key_context("Diagnostics")
            .track_focus(&self.focus)
            .size_full()
            .text_size(u(text::BODY))
            .text_color(color)
            .child(
                PageScaffold::new(Self::TITLE)
                    .action(copy)
                    .toolbar(
                        div()
                            .id("diagnostics-summary")
                            .line_height(u(20.0))
                            .text_color(secondary)
                            .child(self.summary()),
                    )
                    .content(content),
            )
    }
}
