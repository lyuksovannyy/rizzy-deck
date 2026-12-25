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
use crate::bridge;
use crate::mod_key;
use crate::services::{Request, ServiceError, ServiceId, Services, sentence};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EmptyState, PageScaffold, icon, step};
use deck_core::command::{Command, CommandError, Invocation};
use deck_core::flume;
use deck_ext::{
    ExtError, ExtensionHost, ExtensionInfo, ExtensionState, ExtensionSurface, Health, Target,
};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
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

/// Installs an extension. Takes `{"folder": "/path"}`, or asks for the folder. Nothing is installed
/// before the user has seen what the extension may do.
pub const INSTALL: &str = "extensions.install";
/// Reads the folder of extensions again.
pub const RELOAD: &str = "extensions.reload";

const CONTEXT: &str = "Extensions";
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
    /// What went wrong last, and with what.
    problem: Option<(Choice, SharedString)>,
    /// Whether the files for authors are written.
    sdk: Option<Result<(), SharedString>>,
    scroll: ScrollHandle,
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
            KeyBinding::new("alt-left", Back, context),
            KeyBinding::new(mod_key!("r"), Reload, context),
            KeyBinding::new(mod_key!("o"), InstallFolder, context),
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
            problem: None,
            sdk: None,
            scroll: ScrollHandle::new(),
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
            .with_category(ExtensionsPage::TITLE)
            .with_icon("folder-plus")
            .with_keywords(["add", "plugin", "load"]),
        Arc::new(move |invocation: &Invocation| {
            let args: InstallArgs = if invocation.args.is_null() {
                InstallArgs::default()
            } else {
                invocation.parse_args()?
            };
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
    let extensions = services.extensions.clone();
    services.commands.register(
        Command::new(RELOAD, "Reload Extensions")
            .with_category(ExtensionsPage::TITLE)
            .with_icon("refresh-cw")
            .with_keywords(["refresh", "plugins"]),
        Arc::new(move |_: &Invocation| {
            let host = extensions.host().map_err(CommandError::failed)?;
            host.reload().map_err(CommandError::failed)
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
        self.problem.as_ref().map(|(_, text)| text.clone())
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
        if self.selected != choice {
            self.problem = None;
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
            self.row_focus(&selected, cx).focus(window, cx);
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
        }
        let same = |surface: &Entity<ExtensionSurface>| *surface.read(cx).target() == target;
        if !self.surface.as_ref().is_some_and(same) {
            self.surface = Some(cx.new(|cx| ExtensionSurface::new(host, target, window, cx)));
        }
        // The page may be on its way to the screen, whose focus it gets then; see `new`.
        self.focus_content(window, cx);
        cx.notify();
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
                .map_err(|error| format!("The folder could not be read: {error}"))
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
            job(host).map_err(|error| format!("{name} could not be {done}: {error}"))
        });
    }

    fn work_for(
        &mut self,
        choice: Choice,
        cx: &mut Context<Self>,
        job: impl FnOnce(&ExtensionHost) -> Result<(), String> + Send + 'static,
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
        cx.spawn(async move |this, cx| {
            let result = result.await;
            // Fails when the window was closed: the list shows what came of it the next time.
            let _ = this.update(cx, |this, cx| {
                this.busy.retain(|busy| *busy != choice);
                let shown = this.selected == choice;
                this.refresh(cx);
                if let Err(error) = result {
                    log::warn!("{error}");
                    // Tell it even when there is nothing of the extension to select.
                    let choice = if shown { this.selected.clone() } else { choice };
                    this.problem = Some((choice, sentence(&error).into()));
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
            self.start_review(Review::to_enable(manifest, cx), window, cx);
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
            if let Err(error) = opened.await {
                // Fails when the window was closed, and with it whoever wanted to see the folder.
                let _ = this.update(cx, |this, cx| {
                    this.problem = Some((choice, sentence(&error.to_string()).into()));
                    cx.notify();
                });
            }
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
                            .tooltip_with_action("Back to extensions", &Back, Some(CONTEXT))
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(u(8.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(u(text::TITLE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .children(owner.map(|owner| {
                                div()
                                    .flex_none()
                                    .text_color(tokens.text_tertiary)
                                    .child(owner)
                            })),
                    )
                    .child(
                        Button::new("reload-page")
                            .ghost()
                            .icon(icon("refresh-cw", 14.0, tokens.text_secondary))
                            .accessibility_label("Reload this page")
                            .tooltip_with_action("Reload this page", &Reload, Some(CONTEXT))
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
fn unavailable(error: &ServiceError) -> EmptyState {
    match error {
        ServiceError::Starting(_) => EmptyState::new(
            "puzzle",
            "Starting extensions\u{2026}",
            "They are listed here in a moment.",
        ),
        ServiceError::Off(_) => EmptyState::new(
            "puzzle",
            "Extensions are switched off",
            "This rizzy-deck was started without them.",
        ),
        ServiceError::Stopped(_) => EmptyState::new(
            "puzzle",
            "Extensions have stopped",
            "rizzy-deck is quitting. Start it again to use them.",
        ),
        ServiceError::Unavailable { problem, fix, .. } => EmptyState::new(
            "triangle-alert",
            "Extensions do not work",
            match fix {
                Some(fix) => format!("{problem} {fix}"),
                None => problem.clone(),
            },
        ),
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
        let text_color = cx.tokens().text;
        let content = if let Some(surface) = self.surface.clone() {
            self.render_surface(&surface, cx).into_any_element()
        } else {
            let content = match &self.listed {
                Ok(_) => self.render_list_and_detail(window, cx),
                Err(error) => unavailable(error).into_any_element(),
            };
            PageScaffold::new(Self::TITLE)
                .when(self.listed.is_ok(), |this| {
                    this.action(
                        button("install", "Install from folder\u{2026}")
                            .tooltip_with_action(
                                "Choose a folder with a manifest.json",
                                &InstallFolder,
                                Some(CONTEXT),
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
