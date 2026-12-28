//! What does not work, from [`Diagnostics`](crate::services::Diagnostics), as rows of the page, and
//! the count for the sidebar.

use crate::bridge;
use crate::pages;
use crate::pages::Page as _;
use crate::pages::app_router::apps::is_of_route;
use crate::pages::app_router::{AppRouterPage, View};
use crate::pages::mixer::MixerPage;
use crate::pages::shortcuts::{Advice, copy_button, has_commands, home, labeled};
use crate::pages::voice_changer::VoiceChangerPage;
use crate::services::{
    Condition, Diagnostic, InputSettings, LayoutSettings, Request, Routing, ServiceError,
    ServiceId, ServiceReport, Services, Severity, VoiceChanger,
};
use crate::system::permissions;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EntryMenu as _, ICON_GAP, ROW_INSET, SectionHeader, icon};
use deck_core::command::CommandId;
use deck_core::settings::Section as _;
use deck_macos::Permission;
use deck_routing::RoutingConfig;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

/// Where a service is looked after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// A page, by its id.
    Page(&'static str),
    /// A part of a page, as [`Page::go_to`](crate::pages::Page::go_to) of the page knows it.
    Part(&'static str, &'static str),
    /// A section of the settings, by its name.
    Settings(&'static str),
}

pub(crate) fn place(service: ServiceId) -> Option<Place> {
    Some(match service {
        // They are everywhere.
        ServiceId::Settings => return None,
        ServiceId::Shortcuts => Place::Page("shortcuts"),
        ServiceId::Audio => Place::Page("mixer"),
        // What applications see: the devices are there, and the virtual microphone.
        ServiceId::Routing => Place::Part(AppRouterPage::ID, View::Apps.part()),
        ServiceId::Soundboard => Place::Page("soundboard"),
        ServiceId::Capture | ServiceId::VirtualCamera | ServiceId::Recorder => {
            Place::Page("recorder")
        }
        ServiceId::Discord => Place::Settings(deck_sunbird::SunbirdSettings::NAME),
        ServiceId::Input | ServiceId::Windows => Place::Settings(InputSettings::NAME),
        ServiceId::Macros => Place::Page("macros"),
        ServiceId::Clipboard => Place::Page("clipboard"),
        ServiceId::Radial => Place::Page("radial_menus"),
        ServiceId::Typing => Place::Settings(LayoutSettings::NAME),
        ServiceId::Ai => Place::Page("ai"),
        ServiceId::Emoji => Place::Page("emoji"),
        ServiceId::Files => Place::Page("media"),
        ServiceId::Scan => Place::Page("scan"),
        ServiceId::Songs => Place::Settings(deck_songs::SongSettings::NAME),
        ServiceId::Extensions => Place::Page("extensions"),
    })
}

/// Where one problem is shown again: with its service, unless a part of the service has a page of its
/// own.
fn place_of(problem: &Diagnostic, routing: &RoutingConfig) -> Option<Place> {
    Some(match problem.service {
        _ if VoiceChanger::owns(problem) => Place::Page(VoiceChangerPage::ID),
        // The Mixer has the line about it, with what can be done.
        ServiceId::Routing if Routing::is_about_system_microphone(problem) => {
            Place::Page(MixerPage::ID)
        }
        ServiceId::Routing if is_of_route(problem, routing) => {
            Place::Part(AppRouterPage::ID, View::Routes.part())
        }
        service => return place(service),
    })
}

/// What can be done about one problem right here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    /// Lead to the row of this command.
    ShowCommand(CommandId),
    /// Open the page that owns the shortcut, or that the problem is about.
    OpenPage(&'static str),
    /// Open that part of the page.
    OpenPart(&'static str, &'static str),
    /// Open the desktop's list of our shortcuts.
    DesktopSettings,
    /// Turn the virtual camera on again.
    StartCamera,
    /// Open the file that was set aside.
    OpenFile(PathBuf),
    /// The page of the system's settings where the missing permission is given.
    Permission(Permission),
}

impl Action {
    /// The best first. `refused` has the bindings that can be set in the desktop's settings.
    fn of(problem: &Diagnostic, refused: &HashSet<String>, routing: &RoutingConfig) -> Vec<Self> {
        let mut actions = Self::fixes(problem, refused);
        let place_of = place_of(problem, routing);
        // The link of the service leads somewhere else.
        if place_of != place(problem.service) {
            actions.extend(match place_of {
                Some(Place::Page(id)) => Some(Self::OpenPage(id)),
                Some(Place::Part(id, part)) => Some(Self::OpenPart(id, part)),
                Some(Place::Settings(_)) | None => None,
            });
        }
        actions
    }

    fn fixes(problem: &Diagnostic, refused: &HashSet<String>) -> Vec<Self> {
        if let Some(file) = problem.kept_file() {
            return vec![Self::OpenFile(file.to_owned())];
        }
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

    fn run(&self, cx: &mut App) {
        match self {
            Self::ShowCommand(id) => pages::shortcuts::show_command(id.clone(), cx),
            Self::OpenPage(id) => open(Place::Page(id), cx),
            Self::OpenPart(id, part) => open(Place::Part(id, part), cx),
            Self::DesktopSettings => open_desktop_settings(cx),
            Self::StartCamera => start_camera(cx),
            Self::OpenFile(path) => open_file(path.clone(), cx),
            Self::Permission(permission) => permissions::open_settings(*permission, cx),
        }
    }

    const fn id(&self) -> &'static str {
        match self {
            Self::DesktopSettings => "desktop-settings",
            Self::OpenPage(_) | Self::OpenPart(..) => "open-page",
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
            Self::OpenPart(id, _) => {
                let title = pages::find(id).map_or(*id, |page| page.title);
                format!("Show in {title}")
            }
            Self::DesktopSettings => "Open desktop shortcut settings".into(),
            Self::StartCamera => "Try again".into(),
            Self::OpenFile(_) => "Open file".into(),
            Self::Permission(permission) => permissions::button_label(*permission),
        }
    }
}

impl Place {
    /// What a link to it says.
    pub fn label(self) -> String {
        match self {
            Self::Page(id) | Self::Part(id, _) => {
                let title = pages::find(id).map_or(id, |page| page.title);
                format!("Open {title}")
            }
            Self::Settings(_) => "Open settings".to_owned(),
        }
    }
}

/// Opens the page of a service, or its settings.
pub(crate) fn open(place: Place, cx: &App) {
    let services = Services::global(cx);
    services.request(match place {
        Place::Page(id) => Request::OpenPage(id.into()),
        Place::Part(id, part) => Request::OpenAt {
            page: id.into(),
            part: part.into(),
        },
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

/// Opens a file, away from the main thread, because that starts a program.
pub(crate) fn open_file(path: PathBuf, cx: &App) {
    let services = Services::global(cx).clone();
    let job = cx.background_spawn(async move {
        if let Err(error) = services.finder.opener().open_path(&path) {
            (services.notify).error("The file did not open", error);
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

/// Everything that is wrong, and how every service is doing, for whoever helps the user.
pub(super) fn report(list: &[Diagnostic], services: &[ServiceReport]) -> String {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let mut lines = vec![
        format!(
            "Rizzy Deck {} on {} {} {desktop}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
        )
        .trim_end()
        .to_owned(),
    ];
    lines.extend(list.iter().map(as_text));
    lines.extend(services.iter().map(|found| {
        let condition = found.condition.title().to_lowercase();
        format!("{}: {condition}. {}", found.service, found.detail)
    }));
    lines.join("\n")
}

/// The list, or nothing when there is no problem.
pub(super) fn render_list(
    list: Vec<Diagnostic>,
    refused: &HashSet<String>,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let routing: RoutingConfig = Services::global(cx).settings.get();
    let mut rows = Vec::new();
    for (index, (service, problems)) in groups(list).into_iter().enumerate() {
        rows.push(header(service.title(), link_to(service), index > 0).into_any_element());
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
            let actions: Rc<[Action]> = Action::of(&problem, refused, &routing).into();
            let buttons = actions.iter().cloned().map(|action| {
                labeled(Button::new(action.id()).outline().small(), action.label())
                    .on_click(move |_, _, cx| action.run(cx))
            });
            let row = row(&problem, false, buttons.collect(), window, cx);
            let id = format!("problem-entry-{:?}-{}", problem.service, problem.key);
            let entry = div().id(SharedString::from(id)).child(row).entry_menu(
                None,
                |_, _| {},
                move |menu, _, _| {
                    let menu = actions.iter().cloned().fold(menu, |menu, action| {
                        let item = PopupMenuItem::new(action.label());
                        menu.item(item.on_click(move |_, _, cx| action.run(cx)))
                    });
                    if !can_copy(&problem) {
                        return menu;
                    }
                    let text = as_text(&problem);
                    menu.item(PopupMenuItem::new(COPY).on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    }))
                },
            );
            rows.push(entry.into_any_element());
        }
    }
    rows
}

/// The link to where a service is looked after.
fn link_to(service: ServiceId) -> Option<impl IntoElement + use<>> {
    place(service).map(|place| {
        header_link(format!("open-{service:?}"), place.label(), move |cx| {
            open(place, cx)
        })
    })
}

/// A service without a problem to report: whether it works, what for, and where it is.
pub(super) fn service_row(report: &ServiceReport, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let (name, color) = match report.condition {
        Condition::Working => ("circle-check", tokens.accent_text),
        Condition::Starting => ("loader-circle", tokens.text_tertiary),
        Condition::Off => ("circle-minus", tokens.text_tertiary),
        Condition::Limited | Condition::NeedsSetup => ("circle-dashed", tokens.text_secondary),
    };
    let title = report.service.title();
    div()
        .id(SharedString::from(format!("service-{:?}", report.service)))
        .role(Role::ListItem)
        .aria_label(format!(
            "{title}: {}. {}",
            report.condition.title(),
            report.detail
        ))
        .test_support()
        .flex()
        .items_start()
        .gap(u(ICON_GAP))
        .pl(u(ROW_INSET))
        .pr(u(4.0))
        .py(u(6.0))
        .text_size(u(text::BODY))
        .line_height(u(20.0))
        .child(div().flex_none().pt(u(2.0)).child(icon(name, 16.0, color)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(title)
                .child(
                    div()
                        .text_color(tokens.text_secondary)
                        .child(report.detail.clone()),
                ),
        )
        .children(link_to(report.service).map(|link| div().flex_none().child(link)))
}

/// A [`SectionHeader`] with something at its right end.
pub(crate) fn header(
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
pub(crate) fn header_link(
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

const COPY: &str = "Copy problem";

/// Whether a problem can be copied. A command has a button of its own for that, and one for the same
/// line would look just like it.
fn can_copy(problem: &Diagnostic) -> bool {
    !split(problem).1.as_deref().is_some_and(has_commands)
}

/// One problem: how bad it is, what it is, how to fix it. `named` says which service has it, where
/// no header does.
pub(crate) fn row(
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
    let copy = (!named && can_copy(problem)).then(|| {
        copy_button(
            SharedString::from(format!("copy-{id}")),
            COPY,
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

/// Counts the problems for the sidebar.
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

    /// How many things are wrong.
    pub fn problems(&self) -> usize {
        self.problems
    }

    /// Whether a service does not work at all.
    pub fn has_error(&self) -> bool {
        self.has_error
    }
}

/// The services that could not start.
pub(crate) fn failures(cx: &App) -> Vec<Diagnostic> {
    let list = Services::global(cx).diagnostics.list();
    list.into_iter()
        .filter(|found| found.severity == Severity::Error)
        .collect()
}

/// The service's failure as a problem, for a state that has not reached the diagnostics.
pub(crate) fn from_failure(error: &ServiceError) -> Option<Diagnostic> {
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

    fn actions(problem: &Diagnostic, refused: &[&str]) -> Vec<Action> {
        let refused = refused.iter().map(|id| (*id).to_owned()).collect();
        Action::of(problem, &refused, &RoutingConfig::default())
    }

    #[test]
    fn a_missing_permission_leads_to_the_settings_of_the_system() {
        let mut problem = Diagnostic::warning(ServiceId::Input, "start", "no permission for keys");
        let of = |problem: &Diagnostic| actions(problem, &[]);
        let wanted = [Action::Permission(Permission::Accessibility)];
        assert_ne!(of(&problem), wanted);
        problem.fix = Some(Permission::Accessibility.advice());
        assert_eq!(of(&problem), wanted);
    }

    #[test]
    fn a_shortcut_that_does_not_work_leads_to_where_it_is_set() {
        let of = |key: &str| {
            let problem = Diagnostic::warning(ServiceId::Shortcuts, key, "x");
            actions(&problem, &["command:mixer.open"])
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
        assert_eq!(
            of("binding:voices:robot"),
            [Action::OpenPage("voice_changer")]
        );
        assert_eq!(of("slow"), []);
    }

    #[test]
    fn a_problem_of_the_voice_leads_to_its_page() {
        let of = |problem: &Diagnostic| actions(problem, &[]);
        let voice = Diagnostic::warning(ServiceId::Audio, "voice", "it was not saved");
        assert_eq!(of(&voice), [Action::OpenPage("voice_changer")]);
        assert!(pages::find("voice_changer").is_some());
        let mixer = Diagnostic::warning(ServiceId::Audio, "save", "it was not saved");
        assert_eq!(of(&mixer), []);

        // The file is the first thing to look at.
        let kept = PathBuf::from("config").join("voice.broken-1.json");
        let file = deck_core::fs::SetAside {
            file: "voice.json".into(),
            kept: kept.clone(),
            reason: "no end".into(),
        };
        let damaged = Diagnostic::set_aside(ServiceId::Audio, &file, "It is new");
        let wanted = [Action::OpenFile(kept), Action::OpenPage("voice_changer")];
        assert_eq!(of(&damaged), wanted);
    }

    #[test]
    fn a_problem_of_the_routing_leads_to_where_it_is_told() {
        assert_eq!(
            place(ServiceId::Routing),
            Some(Place::Part("app_router", "apps"))
        );
        assert!(pages::find("app_router").is_some());
        let of = |key: &str| actions(&Diagnostic::warning(ServiceId::Routing, key, "x"), &[]);
        // The link of the group does it.
        assert_eq!(of("failed:create Rizzy Deck: Music"), []);
        let routes = [Action::OpenPart("app_router", "routes")];
        assert_eq!(
            of("failed:make the audio route \u{201c}Game\u{201d}"),
            routes
        );
        assert_eq!(routes[0].label(), "Show in App Router");
        assert_eq!(of("system-microphone"), [Action::OpenPage("mixer")]);
    }

    #[test]
    fn every_service_has_a_place_that_exists() {
        let known = [
            ServiceId::Audio,
            ServiceId::Soundboard,
            ServiceId::Capture,
            ServiceId::Recorder,
            ServiceId::VirtualCamera,
            ServiceId::Macros,
            ServiceId::Emoji,
            ServiceId::Files,
            ServiceId::Radial,
            ServiceId::Ai,
            ServiceId::Extensions,
            ServiceId::Shortcuts,
        ];
        for service in known {
            assert!(
                matches!(place(service), Some(Place::Page(id)) if pages::find(id).is_some()),
                "{service}"
            );
        }
        // The shortcuts of radial menus lead to their page as well.
        assert!(home("radial").is_some());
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
        let works = ServiceReport {
            service: ServiceId::Macros,
            condition: Condition::Working,
            detail: "Macros can be recorded and run.".into(),
        };
        let report = report(&[problem], &[works]);
        assert!(report.starts_with("Rizzy Deck "));
        let expected = "[warning] Audio mixer: No device.\n  Plug it in.\nMacros: working. \
                        Macros can be recorded and run.";
        assert!(report.ends_with(expected), "{report}");
    }
}
