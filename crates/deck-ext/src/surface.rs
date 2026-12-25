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

/// How much of a compiler's message is shown.
const MAX_ERROR_LINES: usize = 12;
/// The font size of the GPUI Kit theme at which a point is a point.
const BASE_REM: f32 = 16.;
/// The size of all text here, in points.
const TEXT: f32 = 13.;

/// A length in points, which follows the interface scale of the app.
fn u(points: f32) -> Rems {
    rems(points / BASE_REM)
}

enum State {
    /// Its code is being read and compiled.
    Loading,
    Running(Running),
    Failed(Failure),
}

/// What is shown in place of an extension that does not run.
struct Failure {
    title: SharedString,
    /// What happened, in a sentence.
    message: SharedString,
    /// Where in the code it is, as a compiler draws it.
    frame: Option<SharedString>,
    /// All that is known, for the author of the extension.
    details: SharedString,
    /// Whether the extension is off, which starting the view again does not change.
    off: bool,
}

/// `text` as a person writes it: without the "Error:" of JavaScript, with a capital and a full
/// stop.
fn sentence(text: &str) -> String {
    let text = text.trim();
    let text = text.strip_prefix("Error:").unwrap_or(text);
    let text = text.trim().trim_end_matches(':');
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut result: String = first.to_uppercase().chain(chars).collect();
    if !result.ends_with(['.', '!', '?', '\u{2026}']) {
        result.push('.');
    }
    result
}

/// How a view of an extension ended.
#[derive(Clone, Copy)]
enum Ended {
    /// Its code never ran to the end.
    Load,
    /// It ran before.
    Stopped,
}

type Manage = Box<dyn Fn(&mut Window, &mut App)>;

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
    manage: Option<Manage>,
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
            manage: None,
            _subscriptions: vec![theme],
            _changes: changes,
        };
        this.reload(window, cx);
        this
    }

    /// Leads to where the extension is turned on and off. A button for it shows while the extension
    /// is off.
    pub fn on_manage(mut self, manage: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.manage = Some(Box::new(manage));
        self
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

    /// Why there is a message instead of the extension, if it failed: all that is known, of which
    /// the message is a part.
    pub fn error(&self) -> Option<&str> {
        match &self.state {
            State::Failed(failure) => Some(&failure.details),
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
            Err(error) => return self.unavailable(&error, cx),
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
                    Err(error) => this.fail(Ended::Load, error.to_string(), true, cx),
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
                    this.stop(generation, Ended::Stopped, message, window, cx);
                });
            }
        })
        .detach();

        let surface = cx.weak_entity();
        let async_cx = cx.to_async();
        let handle = window.window_handle();
        let warned = Cell::new(false);
        view.read(cx).on_app_error(move |error| {
            let ended = match error.kind {
                AppErrorKind::Load => Ended::Load,
                _ => Ended::Stopped,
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
                                this.stop(generation, ended, message, window, cx);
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
        ended: Ended,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.generation == generation {
            self.keep_focus(window, cx);
            self.fail(ended, message, false, cx);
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

    /// The extension's name, if it is there.
    fn name(&self) -> Option<String> {
        let info = self.host.extension(&self.target.extension)?;
        Some(info.name().to_owned())
    }

    /// Shows what went wrong. The lines after the first are the code when there is a `frame`, and a
    /// stack otherwise, which says nothing to most people.
    fn fail(&mut self, ended: Ended, details: String, frame: bool, cx: &mut Context<Self>) {
        let name = self.name().unwrap_or_else(|| "The extension".to_owned());
        let title = match ended {
            Ended::Load => format!("{name} did not start"),
            Ended::Stopped => format!("{name} stopped"),
        };
        log::warn!("extension {}: {title}: {details}", self.target.extension);
        let mut lines = details.lines();
        let message = sentence(lines.next().unwrap_or_default()).into();
        let frame: Vec<_> = lines
            .take(if frame { MAX_ERROR_LINES } else { 0 })
            .collect();
        self.state = State::Failed(Failure {
            title: title.into(),
            message,
            frame: (!frame.is_empty()).then(|| frame.join("\n").into()),
            details: details.into(),
            off: false,
        });
        cx.notify();
    }

    /// Shows that there is nothing to start.
    fn unavailable(&mut self, error: &ExtError, cx: &mut Context<Self>) {
        log::info!("extension {}: {error}", self.target.extension);
        let what = match self.target.kind {
            SurfaceKind::Panel => "panel",
            _ => "page",
        };
        let (title, message) = match (error, self.name()) {
            (ExtError::NotEnabled(_), Some(name)) => (
                format!("{name} is off"),
                format!("Turn it on to open this {what}."),
            ),
            (ExtError::NotEnabled(_), None) => (
                "The extension is not installed".to_owned(),
                format!("Install it again to open this {what}."),
            ),
            (_, name) => (
                format!("There is no such {what}"),
                format!(
                    "{} does not have it any more.",
                    name.unwrap_or_else(|| "The extension".to_owned())
                ),
            ),
        };
        self.state = State::Failed(Failure {
            title: title.into(),
            message: message.into(),
            frame: None,
            details: error.to_string().into(),
            off: true,
        });
        cx.notify();
    }

    /// Extensions changed: starts the view again if its extension is another one now.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.host.loaded(&self.target.extension).ok();
        let same = match (&self.state, &current) {
            (State::Running(running), Some(current)) => Arc::ptr_eq(&running.extension, current),
            // A failed one is tried again when its extension runs (again).
            (State::Failed(failure), None) => failure.off,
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

/// The text of a button, as large as the text beside it. A label of the Kit's has its own size.
fn button(id: &'static str, label: &'static str) -> Button {
    Button::new(id)
        .small()
        .accessibility_label(label)
        .child(div().text_size(u(TEXT)).whitespace_nowrap().child(label))
}

impl ExtensionSurface {
    /// The strip below a view that went on after an error.
    fn render_warning(&self, warning: &str, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // The rest of the text, with the stack, is for the log.
        let line = sentence(warning.lines().next().unwrap_or_default());
        div()
            .track_focus(&self.focus)
            .flex_none()
            .flex()
            .items_center()
            .gap(u(8.))
            .px(u(20.))
            .py(u(8.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(u(TEXT))
            .line_height(u(20.))
            .child(
                // One line high: the reason wraps out of sight where there is no room for it.
                div()
                    .flex_1()
                    .min_w_0()
                    .h(u(20.))
                    .overflow_hidden()
                    .flex()
                    .flex_wrap()
                    .content_start()
                    .gap_x(u(8.))
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_color(theme.foreground)
                            .child("An error occurred"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(u(96.))
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(line),
                    ),
            )
            .child(
                button("reload", "Reload")
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
            )
            .child(button("dismiss", "Dismiss").ghost().on_click(cx.listener(
                |this, _, window, cx| {
                    this.dismiss_warning(window, cx);
                },
            )))
    }

    fn render_failure(&self, failure: &Failure, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let details = failure.details.clone();
        let more = details.lines().nth(1).is_some();
        let actions = if failure.off {
            let manage = self.manage.as_ref().map(|_| {
                button("manage", "Show the extension")
                    .outline()
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(manage) = &this.manage {
                            manage(window, cx);
                        }
                    }))
            });
            manage.into_iter().collect()
        } else {
            let mut actions = vec![
                button("reload", "Reload")
                    .outline()
                    .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
            ];
            if more {
                actions.push(button("copy-details", "Copy details").outline().on_click(
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(details.to_string()));
                    },
                ));
            }
            actions
        };
        div()
            .id("failure")
            .size_full()
            .overflow_y_scroll()
            .p(u(20.))
            .text_size(u(TEXT))
            .line_height(u(20.))
            .child(
                div()
                    .min_h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .text_center()
                            .child(failure.title.clone()),
                    )
                    .child(
                        div()
                            .max_w(u(480.))
                            .pt(u(4.))
                            .text_color(theme.muted_foreground)
                            .text_center()
                            .child(failure.message.clone()),
                    )
                    .children(failure.frame.clone().map(|frame| {
                        div()
                            .id("frame")
                            .mt(u(12.))
                            .max_w_full()
                            .overflow_x_scroll()
                            .p(u(12.))
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .font_family(theme.mono_font_family.clone())
                            .whitespace_nowrap()
                            .text_color(theme.foreground)
                            .child(frame)
                    }))
                    .child(
                        div()
                            .pt(u(16.))
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .gap(u(8.))
                            .children(actions),
                    ),
            )
    }
}

impl Render for ExtensionSurface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div().size_full().overflow_hidden();
        match &self.state {
            State::Running(running) => {
                let warning = running.warning.as_ref();
                body.flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(running.view.clone()))
                    .children(warning.map(|warning| self.render_warning(warning, cx)))
            }
            // Loading takes milliseconds: a message would only flash.
            State::Loading => body.track_focus(&self.focus),
            State::Failed(failure) => body
                .track_focus(&self.focus)
                .child(self.render_failure(failure, cx)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sentence;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn errors_read_like_sentences() {
        assert_eq!(sentence("Error: no tiles here"), "No tiles here.");
        assert_eq!(
            sentence("App.tsx does not compile:"),
            "App.tsx does not compile."
        );
        assert_eq!(sentence("What now?"), "What now?");
        assert_eq!(sentence(" "), "");
    }
}
