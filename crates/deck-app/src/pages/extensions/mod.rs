//! Extensions: what is installed, what each one adds and may do, and the pages they draw.
//!
//! The list and every change to it are the [`ExtensionHost`]'s, reached through
//! [`Services::extensions`]. What blocks (copying, removing, reading manifests) runs on another
//! thread. A page of an extension opens in place of the list, as an [`ExtensionSurface`].

mod detail;
mod developer;
mod list;
mod review;
mod settings;

use super::Page;
use crate::services::{Request, ServiceError, ServiceId, Services, sentence, spawn};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{
    ActionTooltip as _, EmptyState, PageScaffold, Unavailable, Weight, icon, page_action, step,
};
use crate::{bridge, builtin_keys};
use deck_core::APP_NAME;
use deck_core::command::{Command, CommandError, Invocation, category};
use deck_core::flume;
use deck_ext::{
    ExtError, ExtensionHost, ExtensionInfo, ExtensionState, ExtensionSurface, Health, Target,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use review::Review;
use serde::Deserialize;
use settings::SettingsView;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The width of the page, in design pixels, below which the list and what is selected take turns
/// instead of standing side by side.
const STACKED_BELOW: f32 = 640.0;
const LIST_WIDTH: f32 = 280.0;
/// What takes longer than this shows that it goes on; for less, that would only flash.
const PATIENCE: Duration = Duration::from_millis(150);

/// Installs an extension. Takes `{"folder": "/path"}`, or asks for the folder. Nothing is installed
/// before the user has seen what the extension may do.
pub const INSTALL: &str = "extensions.install";
/// Reads the folder of extensions again.
pub const RELOAD: &str = "extensions.reload";

const CONTEXT: &str = "Extensions";
/// The context of the list, whose rows have keys of their own.
const LIST_CONTEXT: &str = "ExtensionsList";
/// Also in the context while Escape goes back. It does not on a page of an extension, which may
/// want the key itself.
const BACK_CONTEXT: &str = "ExtensionsBack";

actions!(
    extensions,
    [
        /// Goes back to the list of extensions.
        Back,
        /// Reloads the extension that is shown.
        Reload,
        /// Asks for a folder with an extension to install.
        InstallFolder,
        /// Opens the first page of the extension that is selected in the list, or goes to its
        /// detail when it has none or is off.
        OpenSelected,
        /// Turns the extension that is selected in the list on or off.
        ToggleSelected,
    ]
);

/// The arguments of [`INSTALL`].
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct InstallArgs {
    folder: Option<PathBuf>,
}

/// An installation that was asked for by a command, until the page takes it.
#[derive(Default)]
struct Asked(Option<InstallArgs>);

impl Global for Asked {}

/// What the list has selected.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    /// An extension, by its id.
    Extension(String),
    /// How to write one.
    Developer,
}

impl Choice {
    fn extension(&self) -> Option<&str> {
        match self {
            Self::Extension(id) => Some(id),
            Self::Developer => None,
        }
    }
}

/// An extension and how it is doing.
#[derive(Clone)]
struct Listed {
    info: ExtensionInfo,
    health: Health,
}

/// Why something that was asked for did not happen, and where the page says so.
enum Failure {
    /// With what it was done to.
    There(String),
    /// Over the whole page: nothing in the list has to do with it.
    NotInstalled(String),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::There(error)
    }
}

/// The page's view.
pub struct ExtensionsPage {
    focus: FocusHandle,
    listed: Result<Vec<Listed>, ServiceError>,
    selected: Choice,
    /// What gets the keyboard for each row of the list.
    rows: HashMap<String, FocusHandle>,
    /// Whether what is selected is in front of the list, where there is room for one of them.
    detail_open: bool,
    review: Option<Review>,
    surface: Option<Entity<ExtensionSurface>>,
    settings: Option<SettingsView>,
    /// What something is done to on another thread.
    busy: Vec<Choice>,
    /// Those of `busy` for which that takes long enough to show it.
    slow: Vec<Choice>,
    /// The id and the name of what is being installed.
    installing: Option<(String, SharedString)>,
    /// What went wrong last, and with what.
    problem: Option<(Choice, SharedString)>,
    /// Why nothing was installed the last time, until that is dismissed.
    not_installed: Option<SharedString>,
    /// Whether the files for authors are written.
    sdk: Option<Result<(), SharedString>>,
    scroll: ScrollHandle,
    list_scroll: ScrollHandle,
    /// Whether the list has to scroll to the row that is selected.
    reveal: bool,
    /// Whether what had the keyboard may be gone.
    refocus: bool,
    /// Hears of the host's changes, while there is one.
    following: Option<[Task<()>; 2]>,
    /// Looks again when an extension has rested.
    rest: Option<Task<()>>,
}

impl Page for ExtensionsPage {
    const ID: &'static str = "extensions";
    const TITLE: &'static str = "Extensions";
    const ICON: &'static str = "puzzle";

    fn install(cx: &mut App) {
        cx.default_global::<Asked>();
        let context = Some(CONTEXT);
        cx.bind_keys([
            KeyBinding::new("escape", Back, Some(BACK_CONTEXT)),
            builtin_keys::BACK_TO_EXTENSIONS.bind(Back, context, cx),
            builtin_keys::RELOAD_EXTENSION.bind(Reload, context, cx),
            builtin_keys::INSTALL_EXTENSION.bind(InstallFolder, context, cx),
            KeyBinding::new("enter", OpenSelected, Some(LIST_CONTEXT)),
            KeyBinding::new("space", ToggleSelected, Some(LIST_CONTEXT)),
        ]);
        register_commands(cx);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let focus = cx.focus_handle();
        cx.on_focus(&focus, window, |this, window, cx| {
            this.focus_content(window, cx);
        })
        .detach();
        bridge::deliver(services.changes(), cx, |this: &mut Self, changed, cx| {
            if changed.contains(&ServiceId::Extensions) {
                this.following = None;
                this.refresh(cx);
            }
        })
        .detach();
        // It shows files that were damaged.
        let problems = services.diagnostics.subscribe();
        bridge::deliver(problems, cx, |_: &mut Self, _, cx| cx.notify()).detach();
        // These need the window, which the bridge does not have.
        let pages = services.extensions.pages();
        cx.spawn_in(window, async move |this, cx| {
            while pages.recv_async().await.is_ok() {
                let taken = this.update_in(cx, |this, window, cx| this.take_page(window, cx));
                if taken.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.observe_global_in::<Asked>(window, |this, window, cx| this.take_asked(window, cx))
            .detach();

        let mut this = Self {
            focus,
            listed: Err(ServiceError::Off(ServiceId::Extensions)),
            selected: Choice::Developer,
            rows: HashMap::new(),
            detail_open: false,
            review: None,
            surface: None,
            settings: None,
            busy: Vec::new(),
            slow: Vec::new(),
            installing: None,
            problem: None,
            not_installed: None,
            sdk: None,
            scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            reveal: false,
            refocus: false,
            following: None,
            rest: None,
        };
        this.refresh(cx);
        this.take_page(window, cx);
        this.take_asked(window, cx);
        this
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

fn register_commands(cx: &App) {
    let services = Services::global(cx).clone();
    let (asked, asks) = flume::unbounded();
    let requests = services.requests();
    services.commands.register(
        Command::new(INSTALL, "Install Extension from Folder")
            .with_category(category::EXTENSIONS)
            .with_icon("folder-plus")
            .with_keywords(["add", "plugin", "load"]),
        Arc::new(move |invocation: &Invocation| {
            let args: InstallArgs = if invocation.args.is_null() {
                InstallArgs::default()
            } else {
                invocation.parse_args()?
            };
            // Relative to what? Whoever types the command is in another folder than this process.
            if args.folder.as_ref().is_some_and(|f| !f.is_absolute()) {
                return Err(invocation.invalid_args("folder must be an absolute path"));
            }
            // Both fail only while quitting.
            let _ = asked.send(args);
            let _ = requests.send(Request::OpenPage(ExtensionsPage::ID.into()));
            Ok(())
        }),
    );
    bridge::deliver_to_app(asks, cx, |mut asks, cx| {
        cx.set_global(Asked(asks.pop()));
    })
    .detach();
    let (extensions, notify) = (services.extensions.clone(), services.notify.clone());
    services.commands.register(
        Command::new(RELOAD, "Reload Extensions")
            .with_category(category::EXTENSIONS)
            .with_icon("refresh-cw")
            .with_keywords(["refresh", "plugins"]),
        Arc::new(move |_: &Invocation| {
            let host = extensions.host().map_err(CommandError::failed)?;
            let notify = notify.clone();
            // Commands run on the main thread, and this waits for the disk and for whatever else is
            // done to extensions.
            spawn("reload extensions", move || {
                if let Err(error) = host.reload() {
                    notify.error("Extensions were not reloaded", error);
                }
            })
        }),
    );
}

impl ExtensionsPage {
    /// The page of an extension that is open, if one is.
    pub fn surface(&self) -> Option<&Entity<ExtensionSurface>> {
        self.surface.as_ref()
    }

    /// What went wrong last, as the page says it.
    pub fn problem(&self) -> Option<SharedString> {
        let problem = self.problem.as_ref().map(|(_, text)| text);
        self.not_installed.as_ref().or(problem).cloned()
    }

    fn extensions(&self) -> &[Listed] {
        self.listed.as_deref().unwrap_or_default()
    }

    fn find(&self, id: &str) -> Option<&Listed> {
        self.extensions().iter().find(|listed| listed.info.id == id)
    }

    /// Everything the list has, in its order.
    fn choices(&self) -> Vec<Choice> {
        let extensions = self.extensions().iter();
        extensions
            .map(|listed| Choice::Extension(listed.info.id.clone()))
            .chain([Choice::Developer])
            .collect()
    }

    /// Reads the list again, and follows the host if that is new.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.rest = None;
        let host = Services::global(cx).extensions.host();
        if let (Ok(host), None) = (&host, &self.following) {
            self.following = Some([
                bridge::deliver(host.changes(), cx, |this: &mut Self, _, cx| {
                    this.refresh(cx);
                    this.forget_pictures(cx);
                }),
                bridge::deliver(host.activity(), cx, |this: &mut Self, _, cx| {
                    if let Some(settings) = &this.settings {
                        settings.redraw(cx);
                    }
                    this.refresh(cx);
                }),
            ]);
        }
        let had_none = self.listed.is_err();
        self.listed = host.map(|host| {
            let extensions = host.extensions().into_iter();
            extensions
                .map(|info| Listed {
                    health: host.health(&info.id),
                    info,
                })
                .collect()
        });
        // One that is being installed is not in the list yet.
        let is_gone = |id| !self.busy.contains(&self.selected) && self.find(id).is_none();
        if self.listed.is_ok() && (had_none || self.selected.extension().is_some_and(is_gone)) {
            self.selected = (self.choices().into_iter().next()).unwrap_or(Choice::Developer);
            self.detail_open = false;
            self.reveal = true;
            self.refocus = true;
            if self.selected == Choice::Developer {
                self.write_sdk(cx);
            }
        }
        let rests = self.extensions().iter();
        if let Some(rest) = rests.filter_map(|listed| listed.health.rests_for).min() {
            self.rest = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(rest + Duration::from_millis(50))
                    .await;
                // Fails when the window was closed, and then nobody looks.
                let _ = this.update(cx, |this, cx| this.refresh(cx));
            }));
        }
        cx.notify();
    }

    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.problem = None;
        self.reveal = true;
        if self.selected != choice {
            self.scroll.set_offset(point(px(0.0), px(0.0)));
        }
        if choice == Choice::Developer {
            self.write_sdk(cx);
        }
        self.selected = choice;
        self.review = None;
        self.surface = None;
        cx.notify();
    }

    /// The handle of a row of the list. Only the selected one is a stop for Tab; the arrow keys
    /// lead to the others.
    fn row_focus(&mut self, choice: &Choice, cx: &mut Context<Self>) -> FocusHandle {
        let key = match choice {
            Choice::Extension(id) => id.clone(),
            // No id of an extension is empty.
            Choice::Developer => String::new(),
        };
        let handle = self.rows.entry(key).or_insert_with(|| cx.focus_handle());
        handle
            .clone()
            .tab_index(0)
            .tab_stop(self.selected == *choice)
    }

    fn is_stacked(window: &Window) -> bool {
        page_width(window) < STACKED_BELOW
    }

    /// Hands the keyboard to what the page is about right now.
    fn focus_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(surface) = &self.surface {
            surface.focus_handle(cx).focus(window, cx);
        } else if let Some(review) = &self.review {
            review.focus.focus(window, cx);
        } else if self.listed.is_ok() && !(Self::is_stacked(window) && self.detail_open) {
            let selected = self.selected.clone();
            // One that is being installed has no row yet, and a handle that is not drawn would take
            // the keyboard out of the page.
            let handle = if self.choices().contains(&selected) {
                self.row_focus(&selected, cx)
            } else {
                self.focus.clone()
            };
            handle.focus(window, cx);
        }
    }

    /// Does what Enter does on a row of the list.
    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Self::is_stacked(window) {
            self.detail_open = true;
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        let listed = self.selected.extension().and_then(|id| self.find(id));
        let page = listed
            .filter(|listed| listed.info.state == ExtensionState::Enabled)
            .and_then(|listed| {
                let page = listed.info.manifest.as_ref()?.pages.first()?;
                Some(Target::page(&listed.info.id, &page.id))
            });
        match page {
            Some(page) => self.open(page, window, cx),
            // Into the detail, which starts with the switch.
            None => window.focus_next(cx),
        }
    }

    fn toggle_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let listed = self.selected.extension().and_then(|id| self.find(id));
        let Some(info) = listed.map(|listed| listed.info.clone()) else {
            return;
        };
        if can_toggle(&info.state) && !self.busy.contains(&self.selected) {
            let on = info.state != ExtensionState::Enabled;
            self.set_enabled(&info.id, on, window, cx);
        }
    }

    fn on_list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let choices = self.choices();
        let current = choices.iter().position(|choice| *choice == self.selected);
        // The arrows to the sides mean nothing in a list.
        let key = event.keystroke.key.as_str();
        if matches!(key, "left" | "right") {
            return;
        }
        if let Some(next) = step(key, current, choices.len()) {
            cx.stop_propagation();
            self.choose(choices[next].clone(), cx);
            self.row_focus(&choices[next], cx).focus(window, cx);
        }
    }

    /// Opens the page an extension asked for, if one did.
    fn take_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = Services::global(cx).extensions.take_page() {
            self.open(target, window, cx);
        }
    }

    /// Opens a page of an extension in place of the list.
    pub fn open(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let host = match Services::global(cx).extensions.host() {
            Ok(host) => host,
            Err(error) => {
                log::warn!("a page of an extension was not opened: {error}");
                return;
            }
        };
        self.problem = None;
        self.review = None;
        if self.find(&target.extension).is_some() {
            self.selected = Choice::Extension(target.extension.clone());
            self.reveal = true;
        }
        let same = |surface: &Entity<ExtensionSurface>| *surface.read(cx).target() == target;
        if !self.surface.as_ref().is_some_and(same) {
            let page = cx.weak_entity();
            let manage = move |window: &mut Window, cx: &mut App| {
                // Fails when the window is closing.
                let _ = page.update(cx, |page, cx| {
                    page.detail_open = true;
                    page.back(window, cx);
                });
            };
            self.surface = Some(
                cx.new(|cx| ExtensionSurface::new(host, target, window, cx).on_manage(manage)),
            );
        }
        // The page may be on its way to the screen, whose focus it gets then; see `new`.
        self.focus_content(window, cx);
        cx.notify();
    }

    /// Moves the keyboard to what is selected now, if it may have been with something that is gone.
    /// A dialog keeps it until it is closed.
    fn keep_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.refocus || window.has_active_dialog(cx) {
            return;
        }
        self.refocus = false;
        let elsewhere = window
            .focused(cx)
            .is_some_and(|focused| focused.is_rendered(window));
        if elsewhere && !self.focus.contains_focused(window, cx) {
            return;
        }
        // Not while drawing.
        cx.defer_in(window, |this, window, cx| {
            if this.surface.is_none() && this.review.is_none() {
                this.focus_content(window, cx);
            }
        });
    }

    /// Makes the pictures of extensions be read again: another version has its own at the same
    /// path.
    fn forget_pictures(&self, cx: &mut App) {
        for listed in self.extensions() {
            if let Some(path) = listed.info.icon_path() {
                ImageSource::from(path).remove_asset(cx);
            }
        }
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.surface.take().is_none() && self.review.take().is_none() {
            self.detail_open = false;
        }
        self.focus.focus(window, cx);
        self.focus_content(window, cx);
        cx.notify();
    }

    /// Reloads what is shown: the page of an extension, or the extension that is selected.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(surface) = &self.surface {
            surface.update(cx, |surface, cx| surface.reload(window, cx));
            return;
        }
        if self.review.is_some() {
            return;
        }
        match self.selected.clone() {
            Choice::Extension(id) => {
                let named = id.clone();
                self.work(&id, "reloaded", cx, move |host| host.restart(&named));
            }
            Choice::Developer => self.reload_all(cx),
        }
    }

    fn reload_all(&mut self, cx: &mut Context<Self>) {
        self.work_for(Choice::Developer, cx, |host| {
            host.reload()
                .map_err(|error| format!("The folder could not be read: {error}").into())
        });
    }

    /// Does something to an extension on another thread, and says so if it fails: "Color Tools
    /// could not be {done}".
    fn work(
        &mut self,
        id: &str,
        done: &'static str,
        cx: &mut Context<Self>,
        job: impl FnOnce(&ExtensionHost) -> Result<(), ExtError> + Send + 'static,
    ) {
        let name = self
            .find(id)
            .map_or_else(|| id.to_owned(), |listed| listed.info.name().to_owned());
        self.work_for(Choice::Extension(id.to_owned()), cx, move |host| {
            job(host).map_err(|error| format!("{name} could not be {done}: {error}").into())
        });
    }

    fn work_for(
        &mut self,
        choice: Choice,
        cx: &mut Context<Self>,
        job: impl FnOnce(&ExtensionHost) -> Result<(), Failure> + Send + 'static,
    ) {
        if self.busy.contains(&choice) {
            return;
        }
        self.problem = None;
        self.busy.push(choice.clone());
        let extensions = Services::global(cx).extensions.clone();
        let result = cx.background_executor().spawn(async move {
            let host = extensions.host().map_err(|error| error.to_string())?;
            job(&host)
        });
        let waiting = choice.clone();
        let patience = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            // Fails when the window was closed, and then nobody waits.
            let _ = this.update(cx, |this, cx| {
                this.slow.push(waiting);
                cx.notify();
            });
        });
        cx.spawn(async move |this, cx| {
            let result = result.await;
            drop(patience);
            // Fails when the window was closed: the list shows what came of it the next time.
            let _ = this.update(cx, |this, cx| {
                this.busy.retain(|busy| *busy != choice);
                this.slow.retain(|slow| *slow != choice);
                if this.installing.take().is_some() {
                    // The keyboard waited for its row.
                    this.refocus = true;
                }
                let shown = this.selected == choice;
                this.refresh(cx);
                match result {
                    Ok(()) => this.not_installed = None,
                    Err(Failure::There(error)) => {
                        log::warn!("{error}");
                        // Tell it even when there is nothing of the extension to select.
                        let choice = if shown { this.selected.clone() } else { choice };
                        this.problem = Some((choice, sentence(&error).into()));
                    }
                    Err(Failure::NotInstalled(error)) => this.fail_install(error, cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Turns the selected extension on or off. One that was installed shows what it may do first.
    fn set_enabled(&mut self, id: &str, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.find(id).map(|listed| listed.info.clone()) else {
            return;
        };
        let named = id.to_owned();
        if !on {
            self.work(id, "disabled", cx, move |host| host.disable(&named));
        } else if info.is_builtin() {
            self.work(id, "enabled", cx, move |host| host.enable(&named));
        } else if let Some(manifest) = info.manifest {
            let review = Review::to_enable(manifest, info.approved, cx);
            self.start_review(review, window, cx);
        }
    }

    /// Opens a file or folder with the program the system has for it.
    fn open_path(&self, path: PathBuf, reveal: bool, cx: &mut Context<Self>) {
        let opener = Services::global(cx).finder.opener().clone();
        let choice = self.selected.clone();
        // Waits for the program to start.
        let opened = cx.background_executor().spawn(async move {
            if reveal {
                opener.reveal_path(&path)
            } else {
                opener.open_path(&path)
            }
        });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            // Fails when the window was closed, and with it whoever wanted to see the folder.
            let _ = this.update(cx, |this, cx| {
                match opened {
                    Ok(()) => this.problem = None,
                    Err(error) if this.listed.is_ok() => {
                        this.problem = Some((choice, sentence(&error.to_string()).into()));
                    }
                    Err(error) => {
                        let notify = &Services::global(cx).notify;
                        notify.error("The folder was not opened", error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_surface(
        &self,
        surface: &Entity<ExtensionSurface>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let view = surface.read(cx);
        let title = view.title();
        let owner = self
            .find(&view.target().extension)
            .map(|listed| SharedString::from(listed.info.name().to_owned()))
            .filter(|name| *name != title);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                // As high as the header of every page.
                div()
                    .h(u(52.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .pl(u(12.0))
                    .pr(u(20.0))
                    .child(
                        Button::new("back")
                            .ghost()
                            .icon(icon("arrow-left", 16.0, tokens.text_secondary))
                            .accessibility_label("Back to extensions")
                            .tooltip_with_keys("Back to extensions", &Back, CONTEXT, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(
                        // One line high: the owner wraps out of sight where there is no room for
                        // it beside the title.
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(u(24.0))
                            .line_height(u(24.0))
                            .overflow_hidden()
                            .flex()
                            .flex_wrap()
                            .content_start()
                            .gap_x(u(8.0))
                            .child(
                                div()
                                    .id("page-title")
                                    .test_support()
                                    .flex_none()
                                    .max_w_full()
                                    .truncate()
                                    .text_size(u(text::TITLE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .children(owner.map(|owner| {
                                div()
                                    .id("page-owner")
                                    .test_support()
                                    .flex_1()
                                    .min_w(u(64.0))
                                    // On the baseline of the title.
                                    .pt(u(1.0))
                                    .truncate()
                                    .text_color(tokens.text_tertiary)
                                    .child(owner)
                            })),
                    )
                    .child(
                        Button::new("reload-page")
                            .ghost()
                            .icon(icon("refresh-cw", 14.0, tokens.text_secondary))
                            .accessibility_label("Reload this page")
                            .tooltip_with_keys("Reload this page", &Reload, CONTEXT, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                    ),
            )
            .child(div().h(px(1.0)).flex_none().bg(tokens.separator))
            .child(div().flex_1().min_h_0().child(surface.clone()))
    }

    fn render_list_and_detail(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stacked = Self::is_stacked(window);
        let detail_only = stacked && (self.detail_open || self.review.is_some());
        let separator = cx.tokens().separator;
        let list = (!detail_only).then(|| self.render_list(stacked, cx));
        let detail = (!stacked || detail_only).then(|| self.render_detail(stacked, window, cx));
        let both = list.is_some() && detail.is_some();
        div()
            .size_full()
            .flex()
            .children(list)
            .when(both, |this| {
                this.child(div().w(px(1.0)).h_full().flex_none().bg(separator))
            })
            .children(detail.map(|detail| div().flex_1().min_w_0().h_full().child(detail)))
            .into_any_element()
    }
}

/// What the page shows while there are no extensions to list.
fn unavailable(error: &ServiceError, cx: &Context<ExtensionsPage>) -> AnyElement {
    match error {
        ServiceError::Starting(_) => EmptyState::new(
            "puzzle",
            "Starting extensions\u{2026}",
            "They are listed here in a moment.",
        )
        .into_any_element(),
        ServiceError::Off(_) => Unavailable::new(
            "Extensions are switched off",
            format!("This run of {APP_NAME} was started without them."),
        )
        .into_any_element(),
        ServiceError::Stopped(_) => Unavailable::new(
            "Extensions have stopped",
            format!("{APP_NAME} is quitting."),
        )
        .into_any_element(),
        ServiceError::Unavailable { problem, fix, .. } => {
            let data = Services::global(cx).paths.data_dir.clone();
            Unavailable::new("Extensions do not work", problem.clone())
                .fix(fix.clone())
                .action(
                    page_action(
                        "open-data",
                        "Open data folder",
                        None,
                        Weight::Side,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_path(data.clone(), false, cx);
                    })),
                )
                .into_any_element()
        }
    }
}

/// Whether the extension can be turned on or off. A broken one cannot.
fn can_toggle(state: &ExtensionState) -> bool {
    !matches!(state, ExtensionState::Broken(_))
}

/// A button in the size this page has them.
fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    Button::new(id)
        .outline()
        .small()
        .accessibility_label(label.clone())
        .child(button_text(label))
}

/// The text of a button in the size of the text around it. A label of the Kit's has its own.
fn button_text(label: SharedString) -> impl IntoElement {
    div()
        .text_size(u(text::BODY))
        .whitespace_nowrap()
        .child(label)
}

impl Render for ExtensionsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_focus(window, cx);
        let text_color = cx.tokens().text;
        let content = if let Some(surface) = self.surface.clone() {
            self.render_surface(&surface, cx).into_any_element()
        } else {
            let content = match &self.listed {
                Ok(_) => self.render_list_and_detail(window, cx),
                Err(error) => unavailable(error, cx),
            };
            let content = div()
                .size_full()
                .flex()
                .flex_col()
                .children(self.render_not_installed(cx))
                .children(Self::render_damaged(cx))
                .child(div().flex_1().min_h_0().child(content));
            PageScaffold::new(Self::TITLE)
                .when(self.listed.is_ok(), |this| {
                    this.action(
                        page_action(
                            "install",
                            "Install from folder\u{2026}",
                            None,
                            Weight::Main,
                            false,
                            cx,
                        )
                        .tooltip_with_keys(
                            "Choose a folder with a manifest.json",
                            &InstallFolder,
                            CONTEXT,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.ask_folder(window, cx);
                        })),
                    )
                })
                .content(content)
                .into_any_element()
        };
        let goes_back = self.surface.is_none()
            && (self.review.is_some() || Self::is_stacked(window) && self.detail_open);
        let context = if goes_back {
            format!("{CONTEXT} {BACK_CONTEXT}")
        } else {
            CONTEXT.to_owned()
        };
        div()
            .key_context(context.as_str())
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .on_action(cx.listener(|this, _: &Reload, window, cx| this.reload(window, cx)))
            .on_action(cx.listener(|this, _: &InstallFolder, window, cx| {
                this.ask_folder(window, cx);
            }))
            .size_full()
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .text_color(text_color)
            .child(content)
    }
}
