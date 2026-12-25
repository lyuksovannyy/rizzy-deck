//! What does not work, from [`Diagnostics`](crate::services::Diagnostics): the list of the
//! Diagnostics view, and the row in the sidebar that leads there.

use super::editor::home;
use super::guide::{Advice, copy_button, has_commands, labeled};
use crate::bridge;
use crate::pages;
use crate::services::{
    Diagnostic, InputSettings, Request, ServiceError, ServiceId, Services, Severity,
};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{ICON_GAP, ListRow, ROW_INSET, SectionHeader, icon};
use deck_core::command::CommandId;
use deck_core::settings::Section as _;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Where a service is looked after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A page, by its id.
    Page(&'static str),
    /// A section of the settings, by its name.
    Settings(&'static str),
}

fn place(service: ServiceId) -> Option<Place> {
    Some(match service {
        // It is this page.
        ServiceId::Shortcuts => return None,
        ServiceId::Audio => Place::Page("mixer"),
        ServiceId::Routing => Place::Settings(deck_routing::RoutingConfig::NAME),
        ServiceId::Soundpad => Place::Page("soundpad"),
        ServiceId::Capture | ServiceId::VirtualCamera | ServiceId::Recorder => {
            Place::Page("recorder")
        }
        ServiceId::Discord => Place::Settings(deck_sunbird::SunbirdSettings::NAME),
        ServiceId::Input | ServiceId::Windows => Place::Settings(InputSettings::NAME),
        ServiceId::Macros => Place::Page("macros"),
        ServiceId::Ai => Place::Page("ai"),
        ServiceId::Extensions => Place::Page("extensions"),
    })
}

/// What can be done about one problem right here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    /// Lead to the row of this command.
    ShowCommand(CommandId),
    /// Open the page that owns the shortcut.
    OpenPage(&'static str),
    /// Turn the virtual camera on again.
    StartCamera,
}

impl Action {
    fn of(problem: &Diagnostic) -> Option<Self> {
        match problem.service {
            ServiceId::Shortcuts => {
                let binding = problem.key.strip_prefix("binding:")?;
                match binding.split_once(':')? {
                    ("command", id) => Some(Self::ShowCommand(id.into())),
                    (owner, _) => Some(Self::OpenPage(home(owner)?.id)),
                }
            }
            ServiceId::VirtualCamera => Some(Self::StartCamera),
            _ => None,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::ShowCommand(_) => "Change shortcut".into(),
            Self::OpenPage(id) => {
                let title = pages::find(id).map_or(*id, |page| page.title);
                format!("Open {title}")
            }
            Self::StartCamera => "Try again".into(),
        }
    }
}

/// Opens the page of a service, or its settings.
fn open(place: Place, cx: &App) {
    let services = Services::global(cx);
    services.request(match place {
        Place::Page(id) => Request::OpenPage(id.into()),
        Place::Settings(name) => {
            let settings = services.settings.all_descriptors();
            let first = settings.into_iter().find(|setting| setting.section == name);
            Request::OpenSetting(first.map(|setting| setting.id))
        }
    });
}

/// Turns the camera on, away from the main thread, because it may take seconds. The list hears of
/// the outcome by itself.
fn start_camera(cx: &App) {
    let services = Services::global(cx).clone();
    let job = cx.background_spawn(async move {
        match services.camera.start() {
            Ok(()) => {
                (services.diagnostics).clear(ServiceId::VirtualCamera, "ended");
                services.notify.success("The virtual camera is on", "");
            }
            Err(error) => {
                (services.notify).error("The virtual camera did not start", error);
            }
        }
    });
    job.detach();
}

/// The problems by service, the services with the worst first.
fn groups(list: Vec<Diagnostic>) -> Vec<(ServiceId, Vec<Diagnostic>)> {
    // The list has the worst first, so the first of each service says how bad it is.
    let mut groups: Vec<(ServiceId, Vec<Diagnostic>)> = Vec::new();
    for problem in list {
        match (groups.iter_mut()).find(|(service, _)| *service == problem.service) {
            Some((_, problems)) => problems.push(problem),
            None => groups.push((problem.service, vec![problem])),
        }
    }
    groups
}

/// The problem as text, for a report.
fn as_text(problem: &Diagnostic) -> String {
    let level = match problem.severity {
        Severity::Info => "note",
        Severity::Warning => "warning",
        Severity::Error => "error",
    };
    let fix = (problem.fix.as_ref()).map(|fix| format!("\n  {fix}"));
    format!(
        "[{level}] {}: {}{}",
        problem.service,
        problem.problem,
        fix.unwrap_or_default()
    )
}

/// Everything that is wrong, for whoever helps the user.
pub(super) fn report(list: &[Diagnostic]) -> String {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let mut lines = vec![
        format!(
            "rizzy-deck {} on {} {} {desktop}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
        )
        .trim_end()
        .to_owned(),
    ];
    lines.extend(list.iter().map(as_text));
    lines.join("\n")
}

/// The list, or nothing when there is no problem.
pub(super) fn render_list(
    list: Vec<Diagnostic>,
    on_command: impl Fn(&CommandId, &mut Window, &mut App) + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    for (index, (service, problems)) in groups(list).into_iter().enumerate() {
        let link = place(service).map(|place| {
            let label = match place {
                Place::Page(id) => {
                    let title = pages::find(id).map_or(id, |page| page.title);
                    format!("Open {title}")
                }
                Place::Settings(_) => "Open settings".to_owned(),
            };
            header_link(format!("open-{service:?}"), label, move |cx| {
                open(place, cx)
            })
        });
        rows.push(header(service.title(), link, index > 0).into_any_element());
        for (index, problem) in problems.into_iter().enumerate() {
            if index > 0 {
                let separator = cx.tokens().separator;
                rows.push(
                    div()
                        .h(px(1.0))
                        .mx(u(ROW_INSET))
                        .bg(separator)
                        .into_any_element(),
                );
            }
            let action = Action::of(&problem).map(|action| {
                let on_command = on_command.clone();
                labeled(Button::new("fix").outline().small(), action.label()).on_click(
                    move |_, window, cx| match &action {
                        Action::ShowCommand(id) => on_command(id, window, cx),
                        Action::OpenPage(id) => open(Place::Page(id), cx),
                        Action::StartCamera => start_camera(cx),
                    },
                )
            });
            rows.push(row(&problem, action, window, cx).into_any_element());
        }
    }
    rows
}

/// A [`SectionHeader`] with something at its right end.
pub(super) fn header(
    title: impl Into<SharedString>,
    trailing: Option<impl IntoElement>,
    spaced: bool,
) -> impl IntoElement {
    div()
        .when(spaced, |this| this.pt(u(12.0)))
        .flex()
        .items_end()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(SectionHeader::new(title.into())),
        )
        .children(trailing.map(|trailing| div().flex_none().px(u(4.0)).child(trailing)))
}

/// A quiet button for a [`header`].
pub(super) fn header_link(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&mut App) + 'static,
) -> Button {
    labeled(Button::new(id.into()).ghost().small(), label).on_click(move |_, _, cx| on_click(cx))
}

/// The problem and its fix. Some errors have both in one text; there the fix is what follows the
/// first sentence.
fn split(problem: &Diagnostic) -> (String, Option<String>) {
    if problem.fix.is_none()
        && has_commands(&problem.problem)
        && let Some((words, fix)) = problem.problem.split_once(". ")
    {
        return (format!("{words}."), Some(fix.to_owned()));
    }
    (problem.problem.clone(), problem.fix.clone())
}

/// One problem: how bad it is, what it is, how to fix it.
pub(super) fn row(
    problem: &Diagnostic,
    action: Option<Button>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let id = SharedString::from(format!("problem-{:?}-{}", problem.service, problem.key));
    let (name, color, level) = match problem.severity {
        Severity::Info => ("info", tokens.text_tertiary, "Note"),
        Severity::Warning => ("triangle-alert", tokens.text_secondary, "Warning"),
        Severity::Error => ("circle-alert", tokens.danger, "Error"),
    };
    let copy = copy_button(
        SharedString::from(format!("copy-{id}")),
        "Copy this problem",
        as_text(problem),
        window,
        cx,
    );
    let (words, fix) = split(problem);
    div()
        .id(id.clone())
        .role(Role::ListItem)
        .aria_label(format!("{level}: {}", problem.problem))
        .test_support()
        .flex()
        .items_start()
        .gap(u(ICON_GAP))
        .px(u(ROW_INSET))
        .py(u(8.0))
        .text_size(u(text::BODY))
        .line_height(u(20.0))
        .child(div().flex_none().pt(u(2.0)).child(icon(name, 16.0, color)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(u(4.0))
                .child(words)
                .children(
                    fix.as_deref()
                        .map(|fix| Advice::new(SharedString::from(format!("fix-{id}")), fix)),
                )
                .children(action.map(|action| div().flex().pt(u(4.0)).child(action))),
        )
        .child(copy)
}

/// Follows the problems for the sidebar.
pub struct Indicator {
    problems: usize,
    has_error: bool,
    _changes: Task<()>,
}

impl Indicator {
    /// An indicator of the current problems. Observe it to follow them.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let changes = Services::global(cx).diagnostics.subscribe();
        let mut this = Self {
            problems: 0,
            has_error: false,
            _changes: bridge::deliver(changes, cx, |this: &mut Self, _, cx| {
                this.count(cx);
                cx.notify();
            }),
        };
        this.count(cx);
        this
    }

    fn count(&mut self, cx: &App) {
        let list = Services::global(cx).diagnostics.list();
        let serious = |found: &&Diagnostic| found.severity >= Severity::Warning;
        self.problems = list.iter().filter(serious).count();
        self.has_error = list.iter().any(|found| found.severity == Severity::Error);
    }

    /// The row that opens the Diagnostics view, if something is wrong.
    pub fn row(&self, compact: bool, cx: &App) -> Option<ListRow> {
        let title = match self.problems {
            0 => return None,
            1 => "1 problem".to_owned(),
            count => format!("{count} problems"),
        };
        let name = if self.has_error {
            "circle-alert"
        } else {
            "triangle-alert"
        };
        Some(
            ListRow::new("problems", title)
                .icon(name)
                .icon_color(self.has_error.then(|| cx.tokens().danger))
                .height(32.0)
                .compact(compact)
                .role(Role::Button)
                .tab_stop()
                .on_click(|_, _, cx| super::open_diagnostics(cx)),
        )
    }
}

/// The services that could not start.
pub(super) fn failures(cx: &App) -> Vec<Diagnostic> {
    let list = Services::global(cx).diagnostics.list();
    list.into_iter()
        .filter(|found| found.severity == Severity::Error)
        .collect()
}

/// The service's failure as a problem, for a state that has not reached the diagnostics.
pub(super) fn from_failure(error: &ServiceError) -> Option<Diagnostic> {
    let ServiceError::Unavailable {
        service,
        problem,
        fix,
    } = error
    else {
        return None;
    };
    Some(Diagnostic {
        service: *service,
        key: "start".into(),
        severity: Severity::Error,
        problem: problem.clone(),
        fix: fix.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn groups_keep_the_worst_first() {
        let warning = |service, key: &str| Diagnostic::warning(service, key, "x");
        let error = Diagnostic {
            severity: Severity::Error,
            ..warning(ServiceId::Input, "start")
        };
        let found = groups(vec![
            error,
            warning(ServiceId::Shortcuts, "a"),
            warning(ServiceId::Input, "b"),
            warning(ServiceId::Shortcuts, "c"),
        ]);
        let services: Vec<_> = (found.iter())
            .map(|(service, problems)| (*service, problems.len()))
            .collect();
        assert_eq!(services, [(ServiceId::Input, 2), (ServiceId::Shortcuts, 2)]);
    }

    #[test]
    fn a_shortcut_that_does_not_work_leads_to_where_it_is_set() {
        let of = |key: &str| Action::of(&Diagnostic::warning(ServiceId::Shortcuts, key, "x"));
        assert_eq!(
            of("binding:command:recorder.toggle"),
            Some(Action::ShowCommand("recorder.toggle".into()))
        );
        assert_eq!(of("binding:macros:abc"), Some(Action::OpenPage("macros")));
        assert_eq!(of("binding:voices:robot"), Some(Action::OpenPage("mixer")));
        assert_eq!(of("slow"), None);
    }

    #[test]
    fn every_service_has_a_place_that_exists() {
        let known = [
            ServiceId::Audio,
            ServiceId::Soundpad,
            ServiceId::Capture,
            ServiceId::Recorder,
            ServiceId::VirtualCamera,
            ServiceId::Macros,
            ServiceId::Ai,
            ServiceId::Extensions,
        ];
        for service in known {
            assert!(
                matches!(place(service), Some(Place::Page(id)) if pages::find(id).is_some()),
                "{service}"
            );
        }
    }

    #[test]
    fn a_fix_inside_the_problem_is_taken_out() {
        let of = |words: &str| split(&Diagnostic::warning(ServiceId::Recorder, "x", words));
        assert_eq!(
            of("ffmpeg was not found. Install it, for example with `sudo pacman -S ffmpeg`"),
            (
                "ffmpeg was not found.".to_owned(),
                Some("Install it, for example with `sudo pacman -S ffmpeg`.".to_owned())
            )
        );
        assert_eq!(
            of("No room. Free some."),
            ("No room. Free some.".into(), None)
        );
    }

    #[test]
    fn a_report_has_the_fix() {
        let problem =
            Diagnostic::warning(ServiceId::Audio, "x", "no device").with_fix("Plug it in.");
        let report = report(&[problem]);
        assert!(report.starts_with("rizzy-deck "));
        assert!(report.ends_with("[warning] Audio mixer: No device.\n  Plug it in."));
    }
}
