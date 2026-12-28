//! The note that ffmpeg is missing, with the ways to get it, for every page that needs it.

use super::widgets::{Titled as _, Tone, commands, copy_button, note};
use crate::services::{Diagnostic, ServiceId, Services, ffmpeg_command};
use crate::theme::u;
use deck_recorder::RecorderSettings;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;

/// Whether this problem is that ffmpeg is missing or too old.
pub fn is_about_ffmpeg(problem: &Diagnostic) -> bool {
    problem.service == ServiceId::Recorder && problem.key == "ffmpeg"
}

/// What is wrong with ffmpeg, if something is.
pub fn problem_with_ffmpeg(services: &Services) -> Option<Diagnostic> {
    let mut problems = services.diagnostics.of(ServiceId::Recorder).into_iter();
    problems.find(is_about_ffmpeg)
}

/// What is wrong with the recorder and with what it records from, as notes above a page.
pub fn problem_notes(
    problems: &[Diagnostic],
    ffmpeg: &Entity<FfmpegNote>,
    cx: &App,
) -> Vec<AnyElement> {
    let concerns = |service| matches!(service, ServiceId::Recorder | ServiceId::Capture);
    let problems = problems.iter().filter(|p| concerns(p.service));
    let shown = problems.map(|problem| {
        if is_about_ffmpeg(problem) {
            return ffmpeg.clone().into_any_element();
        }
        let id = SharedString::from(format!("problem-{}", problem.key));
        let text = problem.problem.clone();
        let fix = problem.fix.clone().map(SharedString::from);
        note(id, Tone::Problem, text, fix, None, cx)
    });
    shown.collect()
}

/// The user had it looked for, and it is there now.
pub struct FfmpegFound;

/// The note. The page shows it while there is a [problem](problem_with_ffmpeg).
pub struct FfmpegNote {
    services: Services,
    /// Somebody looks for ffmpeg right now.
    is_checking: bool,
}

impl EventEmitter<FfmpegFound> for FfmpegNote {}

impl FfmpegNote {
    pub fn new(services: Services) -> Self {
        Self {
            services,
            is_checking: false,
        }
    }

    /// Looks for ffmpeg again, after the user has installed it.
    fn check(&mut self, cx: &mut Context<Self>) {
        self.is_checking = true;
        let recorder = self.services.recorder.clone();
        let done = cx.background_spawn(async move { recorder.check_ffmpeg() });
        cx.spawn(async move |this, cx| {
            done.await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.is_checking = false;
                if problem_with_ffmpeg(&this.services).is_some() {
                    this.services.notify.error(
                        "ffmpeg still does not work",
                        "If it was installed a moment ago, restart Rizzy Deck.",
                    );
                } else {
                    cx.emit(FfmpegFound);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use this ffmpeg".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| {
                let notify = &this.services.notify;
                match result {
                    Ok(Ok(Some(paths))) => {
                        let Some(path) = paths.first() else { return };
                        let path = path.to_string_lossy().into_owned();
                        let settings = &this.services.settings;
                        // The pages hear of it from the store.
                        if let Err(error) = settings
                            .update(|settings: &mut RecorderSettings| settings.ffmpeg_path = path)
                        {
                            notify.error("The setting was not saved", error);
                        }
                        this.check(cx);
                    }
                    Ok(Err(error)) => {
                        notify.error("The file dialog could not be opened", error);
                    }
                    Ok(Ok(None)) | Err(_) => {}
                }
            });
        })
        .detach();
    }
}

impl Render for FfmpegNote {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(problem) = problem_with_ffmpeg(&self.services) else {
            return div().into_any_element();
        };
        let command = ffmpeg_command();
        let fix = if command.is_some() {
            "Install it with this command in a terminal, or choose the program if you have it."
        } else {
            "Install it with your package manager, or choose the program if you have it."
        };
        let is_checking = self.is_checking;
        let actions = div()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .children(command.map(|command| commands([command.into()], cx)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(8.0))
                    .children(command.map(|command| {
                        copy_button("copy-ffmpeg", "Copy command", command.to_owned(), cx)
                    }))
                    .child(
                        Button::new("choose-ffmpeg")
                            .outline()
                            .small()
                            .title("Choose ffmpeg\u{2026}")
                            .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
                    )
                    .child(
                        Button::new("check-ffmpeg")
                            .outline()
                            .small()
                            .title(if is_checking {
                                "Checking\u{2026}"
                            } else {
                                "Check again"
                            })
                            .disabled(is_checking)
                            .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
                    ),
            );
        let actions = Some(actions.into_any_element());
        note(
            "problem-ffmpeg",
            Tone::Problem,
            problem.problem,
            Some(fix.into()),
            actions,
            cx,
        )
    }
}
