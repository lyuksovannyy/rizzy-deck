//! [`ExtensionSurface`]: a page or panel of an extension as a GPUI view.

use std::cell::Cell;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, Theme};
use gpui_kit::prelude::*;
use gpui_kit::*;
use nsh_engine::{AppErrorKind, CacheOptions, HostChannel};
use nsh_platform_gpui::{AppOptions, AppView, Appearance};

use crate::code::{OnPanic, Program};
use crate::error::ExtError;
use crate::extension::{Connection, Extension};
use crate::host::{ExtensionHost, SurfaceKind, Target};
use crate::theme::HostTheme;

/// How much of an error's text is shown.
const MAX_ERROR_LINES: usize = 12;
const STOPPED: &str = "The extension stopped";
/// The font size of the GPUI Kit theme at which a point is a point.
const BASE_REM: f32 = 16.;

enum State {
    /// Its code is being read and compiled.
    Loading,
    Running(Running),
    Failed {
        title: SharedString,
        message: SharedString,
    },
}

struct Running {
    view: Entity<AppView>,
    extension: Arc<Extension>,
    /// The first error the extension went on after, until it is dismissed.
    warning: Option<SharedString>,
    _connection: Connection,
}

/// Shows a [`Target`]. It fills its parent, draws no background of its own, follows the GPUI Kit
/// theme, and shows a message with a button to start again when the extension fails. After an
/// error that does not stop it, the extension stays and a strip below it tells of the error.
///
/// Give it a place with a definite size. [`Focusable::focus_handle`] is the extension's view while
/// it runs, so focusing the surface moves the keyboard into it.
pub struct ExtensionSurface {
    host: ExtensionHost,
    target: Target,
    state: State,
    focus: FocusHandle,
    /// Counts starts: a load that ends after another started is dropped.
    generation: u64,
    _subscriptions: Vec<Subscription>,
    _changes: Task<()>,
}

impl ExtensionSurface {
    /// A surface of `target`, which starts at once.
    pub fn new(
        host: ExtensionHost,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        nsh_platform_gpui::set_ui_sets(crate::ui_sets());
        let theme = cx.observe_global_in::<Theme>(window, |this, _, cx| this.apply_theme(cx));
        let changes = host.changes();
        let changes = cx.spawn_in(window, async move |this, cx| {
            while changes.recv_async().await.is_ok() {
                let followed = this.update_in(cx, |this, window, cx| this.follow(window, cx));
                if followed.is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            host,
            target,
            state: State::Loading,
            focus: cx.focus_handle(),
            generation: 0,
            _subscriptions: vec![theme],
            _changes: changes,
        };
        this.reload(window, cx);
        this
    }

    /// What it shows.
    pub fn target(&self) -> &Target {
        &self.target
    }

    /// The title the manifest gives the page or panel.
    pub fn title(&self) -> SharedString {
        self.host
            .extension(&self.target.extension)
            .and_then(|info| {
                let manifest = info.manifest?;
                let view = match self.target.kind {
                    SurfaceKind::Panel => manifest.panel(&self.target.id),
                    _ => manifest.page(&self.target.id),
                }?;
                Some(view.title.clone().into())
            })
            .unwrap_or_else(|| self.target.extension.clone().into())
    }

    /// Whether the extension runs, that is, it neither loads nor failed.
    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running(_))
    }

    /// The message shown instead of the extension, if it failed.
    pub fn error(&self) -> Option<&str> {
        match &self.state {
            State::Failed { message, .. } => Some(message),
            _ => None,
        }
    }

    /// The error the running extension went on after, until the user dismisses it. Only the first
    /// one since the start: what follows is mostly its consequence, and is in the log.
    pub fn warning(&self) -> Option<&str> {
        match &self.state {
            State::Running(running) => running.warning.as_deref(),
            _ => None,
        }
    }

    /// Takes the warning away. The next one shows after a reload.
    pub fn dismiss_warning(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Running(running) = &mut self.state else {
            return;
        };
        running.warning = None;
        if self.focus.contains_focused(window, cx) {
            self.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// Starts the extension's view anew, from its files.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.keep_focus(window, cx);
        self.state = State::Loading;
        cx.notify();
        let extension = match self.resolve() {
            Ok(extension) => extension,
            Err(error) => return self.fail("This view is not available", error.to_string(), cx),
        };
        let generation = self.generation;
        let loading = extension.clone();
        let program = cx
            .background_executor()
            .spawn(async move { loading.source.load(&loading.manifest) });
        cx.spawn_in(window, async move |this, cx| {
            let program = program.await;
            // Closed meanwhile: nobody is left to tell.
            let _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                match program {
                    Ok(program) => this.start(extension, program, window, cx),
                    Err(error) => this.fail("The extension did not load", error.to_string(), cx),
                }
            });
        })
        .detach();
    }

    /// Before what is shown is replaced: if the keyboard is in it, it stays with the surface.
    fn keep_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        // `focus` is also around the strip below a running view.
        if self.focus_handle(cx).contains_focused(window, cx)
            || self.focus.contains_focused(window, cx)
        {
            self.focus.focus(window, cx);
        }
    }

    fn resolve(&self) -> Result<Arc<Extension>, ExtError> {
        let extension = self.host.loaded(&self.target.extension)?;
        let (kind, view) = match self.target.kind {
            SurfaceKind::Page => ("page", extension.manifest.page(&self.target.id)),
            SurfaceKind::Panel => ("panel", extension.manifest.panel(&self.target.id)),
            SurfaceKind::Background => ("view", None),
        };
        if view.is_none() {
            return Err(ExtError::NoSuchContribution {
                extension: self.target.extension.clone(),
                kind,
                id: self.target.id.clone(),
            });
        }
        Ok(extension)
    }

    fn start(
        &mut self,
        extension: Arc<Extension>,
        program: Program,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let look = HostTheme::from_kit(cx.theme(), cx.reduce_motion());
        self.host.set_theme(look.clone());

        let channel = HostChannel::new();
        let Target {
            kind, id, params, ..
        } = &self.target;
        let params = extension.params(*kind, id, params);
        let connection = extension.connect(Arc::new(channel.clone()), params.clone());
        let (panicked, panics) = flume::bounded(1);
        let on_panic = OnPanic::new(move |message| {
            // Full: the view is about to be replaced for an earlier one.
            let _ = panicked.try_send(message);
        });
        let (app, context) = program.launch(&extension.manifest, params, on_panic);
        let options = AppOptions {
            app_id: extension.manifest.command_prefix(),
            title: extension.manifest.name.clone(),
            appearance: appearance(&look),
            data_dir: Some(extension.data.storage_dir()),
            storage: Some(extension.data.clone()),
            // By default images it downloads are kept in the system's cache directory, where they
            // would outlive the extension.
            cache: CacheOptions::off(),
            context,
            inline_root: true,
            transparent: true,
            host: channel,
            ..AppOptions::default()
        };
        let had_focus = self.focus.is_focused(window);
        let view = cx.new(|cx| AppView::new(options, window, cx));
        dress(&view, &look, cx);

        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            // An error: the engine ended without a panic.
            if let Ok(message) = panics.recv_async().await {
                // Closed meanwhile: nobody is left to tell.
                let _ = this.update_in(cx, |this, window, cx| {
                    this.stop(generation, STOPPED, message, window, cx);
                });
            }
        })
        .detach();

        let surface = cx.weak_entity();
        let async_cx = cx.to_async();
        let handle = window.window_handle();
        let warned = Cell::new(false);
        view.read(cx).on_app_error(move |error| {
            let title = match error.kind {
                AppErrorKind::Load => "The extension did not load",
                _ => STOPPED,
            };
            let fatal = error.is_fatal();
            // The extension goes on after the others. Native Shell logs each; one is shown, and
            // a picture that is missing can be seen anyway.
            if !fatal && (error.kind == AppErrorKind::Asset || warned.replace(true)) {
                return;
            }
            let message = match &error.stack {
                Some(stack) => format!("{}\n{stack}", error.message),
                None => error.message.clone(),
            };
            let surface = surface.clone();
            // The view is in the middle of an update: replace it after.
            async_cx
                .spawn(async move |cx| {
                    // The window or the surface may be closed by now: nobody is left to tell.
                    let _ = handle.update(cx, |_, window, cx| {
                        surface.update(cx, |this, cx| {
                            if fatal {
                                this.stop(generation, title, message, window, cx);
                            } else {
                                this.warn(generation, message, cx);
                            }
                        })
                    });
                })
                .detach();
        });
        view.read(cx).load(app);
        if had_focus {
            view.focus_handle(cx).focus(window, cx);
        }
        self.state = State::Running(Running {
            view,
            extension,
            warning: None,
            _connection: connection,
        });
        cx.notify();
    }

    /// Replaces the view of start `generation` with an error.
    fn stop(
        &mut self,
        generation: u64,
        title: &'static str,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.generation == generation {
            self.keep_focus(window, cx);
            self.fail(title, message, cx);
        }
    }

    fn warn(&mut self, generation: u64, message: String, cx: &mut Context<Self>) {
        if self.generation == generation
            && let State::Running(running) = &mut self.state
        {
            running.warning = Some(message.into());
            cx.notify();
        }
    }

    fn fail(&mut self, title: &'static str, message: String, cx: &mut Context<Self>) {
        log::warn!("extension {}: {title}: {message}", self.target.extension);
        let lines: Vec<_> = message.lines().take(MAX_ERROR_LINES).collect();
        self.state = State::Failed {
            title: title.into(),
            message: lines.join("\n").into(),
        };
        cx.notify();
    }

    /// Extensions changed: starts the view again if its extension is another one now.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.host.loaded(&self.target.extension).ok();
        let same = match (&self.state, &current) {
            (State::Running(running), Some(current)) => Arc::ptr_eq(&running.extension, current),
            // A failed one is tried again when its extension runs (again).
            (State::Failed { .. }, None) => true,
            _ => false,
        };
        if !same {
            self.reload(window, cx);
        }
    }

    fn apply_theme(&mut self, cx: &mut Context<Self>) {
        let look = HostTheme::from_kit(cx.theme(), cx.reduce_motion());
        self.host.set_theme(look.clone());
        if let State::Running(running) = &self.state {
            dress(&running.view.clone(), &look, cx);
        }
        cx.notify();
    }
}

fn appearance(look: &HostTheme) -> Appearance {
    if look.dark {
        Appearance::Dark
    } else {
        Appearance::Light
    }
}

/// Gives the view the app's look, at once and in place.
fn dress(view: &Entity<AppView>, look: &HostTheme, cx: &mut App) {
    let overrides = look.overrides();
    // The Kit draws everything in rems, so this is the app's interface scale.
    let scale = f32::from(cx.theme().font_size) / BASE_REM;
    view.update(cx, |view, cx| {
        view.set_ui_scale(scale, cx);
        view.set_appearance(appearance(look), cx);
        if let Err(error) = view.set_theme_overrides(Some(&overrides), cx) {
            log::error!("the theme does not fit extensions: {error}");
        }
    });
}

impl Focusable for ExtensionSurface {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.state {
            State::Running(running) => running.view.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

impl Render for ExtensionSurface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cx = &*cx;
        let theme = cx.theme();
        let body = div().size_full().overflow_hidden();
        let reload = Button::new("reload")
            .label("Reload")
            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)));
        match &self.state {
            State::Running(running) => {
                let strip = running.warning.as_ref().map(|warning| {
                    // The rest of the text, with the stack, is for the log.
                    let line = warning.lines().next().unwrap_or_default().to_owned();
                    div()
                        .track_focus(&self.focus)
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_size(px(12.))
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme.foreground)
                                .child("An error occurred"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(line),
                        )
                        .child(reload.ghost().small())
                        .child(
                            Button::new("dismiss")
                                .ghost()
                                .small()
                                .label("Dismiss")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.dismiss_warning(window, cx);
                                })),
                        )
                });
                body.flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(running.view.clone()))
                    .children(strip)
            }
            // Loading takes milliseconds: a message would only flash.
            State::Loading => body.track_focus(&self.focus),
            State::Failed { title, message } => body
                .track_focus(&self.focus)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_4()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(title.clone()),
                )
                .child(
                    div()
                        .max_w(px(560.))
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(message.clone()),
                )
                .child(reload.primary()),
        }
    }
}
