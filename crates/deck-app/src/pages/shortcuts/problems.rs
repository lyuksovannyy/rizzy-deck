//! What does not work, from [`Diagnostics`](crate::services::Diagnostics): the list of the
//! Diagnostics view, and the row in the sidebar that leads there.

use super::editor::home;
use super::guide::{Advice, copy_button, has_commands, labeled};
use super::system::Remedy;
use super::{Shown, View};
use crate::bridge;
use crate::pages;
use crate::services::{
    Diagnostic, InputSettings, Request, ServiceError, ServiceId, Services, Severity,
};
use crate::system::permissions;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{ICON_GAP, ListRow, ROW_INSET, SectionHeader, icon};
use deck_core::command::CommandId;
use deck_core::settings::Section as _;
use deck_macos::Permission;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashSet;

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
    /// Open the desktop's list of our shortcuts.
    DesktopSettings,
    /// Turn the virtual camera on again.
    StartCamera,
    /// The page of the system's settings where the missing permission is given.
    Permission(Permission),
}

impl Action {
    /// The best first. `refused` has the bindings that can be set in the desktop's settings.
    fn of(problem: &Diagnostic, refused: &HashSet<String>) -> Vec<Self> {
        let texts = [problem.fix.as_deref(), Some(problem.problem.as_str())];
        let permission = texts
            .into_iter()
            .flatten()
            .find_map(Permission::mentioned_in);
        if let Some(permission) = permission {
            return vec![Self::Permission(permission)];
        }
        match problem.service {
            ServiceId::Shortcuts => {
                let Some(binding) = problem.key.strip_prefix("binding:") else {
                    return Vec::new();
                };
                let settings = refused.contains(binding).then_some(Self::DesktopSettings);
                let change = match binding.split_once(':') {
                    Some(("command", id)) => Some(Self::ShowCommand(id.into())),
                    Some((owner, _)) => home(owner).map(|page| Self::OpenPage(page.id)),
                    None => None,
                };
                settings.into_iter().chain(change).collect()
            }
            ServiceId::VirtualCamera => vec![Self::StartCamera],
            _ => Vec::new(),
        }
    }

    const fn id(&self) -> &'static str {
        match self {
            Self::DesktopSettings => "desktop-settings",
            _ => "fix",
        }
    }

    fn label(&self) -> String {
        match self {
            Self::ShowCommand(_) => "Change shortcut".into(),
            Self::OpenPage(id) => {
                let title = pages::find(id).map_or(*id, |page| page.title);
                format!("Open {title}")
            }
            Self::DesktopSettings => Remedy::DesktopSettings.label().into(),
            Self::StartCamera => "Try again".into(),
            Self::Permission(permission) => permissions::button_label(*permission),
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

/// Opens the desktop's list of our shortcuts, away from the main thread.
fn open_desktop_settings(cx: &App) {
    let services = Services::global(cx).clone();
    let job = cx.background_spawn(async move {
        if let Err(error) = services.shortcuts.open_desktop_settings() {
            (services.notify).error("The desktop settings did not open", error);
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
    refused: &HashSet<String>,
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
            let actions = Action::of(&problem, refused).into_iter().map(|action| {
                let on_command = on_command.clone();
                labeled(Button::new(action.id()).outline().small(), action.label()).on_click(
                    move |_, window, cx| match &action {
                        Action::ShowCommand(id) => on_command(id, window, cx),
                        Action::OpenPage(id) => open(Place::Page(id), cx),
                        Action::DesktopSettings => open_desktop_settings(cx),
                        Action::StartCamera => start_camera(cx),
                        Action::Permission(permission) => {
                            permissions::open_settings(*permission, cx);
                        }
                    },
                )
            });
            let actions = actions.collect();
            rows.push(row(&problem, false, actions, window, cx).into_any_element());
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

/// A link for a [`header`]: as quiet as the header, with an arrow that says that it leads away.
pub(super) fn header_link(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    HeaderLink {
        id: id.into(),
        label: label.into(),
        on_click: Box::new(on_click),
    }
}

#[derive(IntoElement)]
struct HeaderLink {
    id: SharedString,
    label: SharedString,
    on_click: Box<dyn Fn(&mut App)>,
}

impl RenderOnce for HeaderLink {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        let (rest, hovered) = (tokens.text_secondary, tokens.text);
        let group = SharedString::from(format!("link-{}", self.id));
        let on_click = self.on_click;
        let label = div()
            .flex()
            .items_center()
            .gap(u(4.0))
            .text_size(u(text::BODY))
            .text_color(rest)
            .group_hover(group.clone(), |style| style.text_color(hovered))
            .child(self.label.clone())
            .child(icon("chevron-right", 12.0, tokens.text_tertiary));
        div().group(group).child(
            Button::new(self.id)
                .ghost()
                .small()
                .accessibility_label(self.label)
                .child(label)
                .on_click(move |_, _, cx| on_click(cx)),
        )
    }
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

/// One problem: how bad it is, what it is, how to fix it. `named` says which service has it, where
/// no header does.
pub(super) fn row(
    problem: &Diagnostic,
    named: bool,
    actions: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let words_color = if named {
        tokens.text_secondary
    } else {
        tokens.text
    };
    let id = SharedString::from(format!("problem-{:?}-{}", problem.service, problem.key));
    let (name, color, level) = match problem.severity {
        Severity::Info => ("info", tokens.text_tertiary, "Note"),
        Severity::Warning => ("triangle-alert", tokens.text_secondary, "Warning"),
        Severity::Error => ("circle-alert", tokens.danger, "Error"),
    };
    let (words, fix) = split(problem);
    // A command has a button of its own, and one for the same line would look just like it.
    let copy = (!named && !fix.as_deref().is_some_and(has_commands)).then(|| {
        copy_button(
            SharedString::from(format!("copy-{id}")),
            "Copy problem",
            as_text(problem),
            window,
            cx,
        )
    });
    let service = problem.service.title();
    div()
        .id(id.clone())
        .role(Role::ListItem)
        .aria_label(if named {
            format!("{level}: {service}: {}", problem.problem)
        } else {
            format!("{level}: {}", problem.problem)
        })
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
                .when(named, |this| this.child(service))
                .child(div().text_color(words_color).child(words))
                .children(
                    fix.as_deref()
                        .map(|fix| Advice::new(SharedString::from(format!("fix-{id}")), fix)),
                )
                .when(!actions.is_empty(), |this| {
                    this.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(u(8.0))
                            .pt(u(4.0))
                            .children(actions),
                    )
                }),
        )
        // Under the buttons in the command blocks.
        .children(copy.map(|copy| copy.mr(u(4.0))))
}

/// Follows the problems for the sidebar.
pub struct Indicator {
    problems: usize,
    has_error: bool,
    _changes: Task<()>,
    _view: Subscription,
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
            _view: cx.observe_global::<Shown>(|_, cx| cx.notify()),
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

    /// Whether the Shortcuts page shows the Diagnostics view, so that [`Self::row`] is the one to
    /// mark in the sidebar while that page is open. Without a problem there is no such row.
    pub fn is_open(&self, cx: &App) -> bool {
        self.problems > 0
            && (cx.try_global::<Shown>()).is_some_and(|shown| shown.0 == View::Diagnostics)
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
    fn a_missing_permission_leads_to_the_settings_of_the_system() {
        let mut problem = Diagnostic::warning(ServiceId::Input, "start", "no permission for keys");
        let of = |problem: &Diagnostic| Action::of(problem, &HashSet::new());
        let wanted = [Action::Permission(Permission::Accessibility)];
        assert_ne!(of(&problem), wanted);
        problem.fix = Some(Permission::Accessibility.advice());
        assert_eq!(of(&problem), wanted);
    }

    #[test]
    fn a_shortcut_that_does_not_work_leads_to_where_it_is_set() {
        let refused = HashSet::from(["command:mixer.open".to_owned()]);
        let of = |key: &str| {
            let problem = Diagnostic::warning(ServiceId::Shortcuts, key, "x");
            Action::of(&problem, &refused)
        };
        assert_eq!(
            of("binding:command:recorder.toggle"),
            [Action::ShowCommand("recorder.toggle".into())]
        );
        assert_eq!(
            of("binding:command:mixer.open"),
            [
                Action::DesktopSettings,
                Action::ShowCommand("mixer.open".into())
            ]
        );
        assert_eq!(of("binding:macros:abc"), [Action::OpenPage("macros")]);
        assert_eq!(of("binding:voices:robot"), [Action::OpenPage("mixer")]);
        assert_eq!(of("slow"), []);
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
