//! What is on the stage when there is nothing to see or to hear.

use super::menu::{Act, Goal};
use super::{State, ViewerView};
use crate::pages::recorder::widgets::{commands, copy_button};
use crate::services::viewer::ViewError;
use crate::services::{PlaybackError, StillFailed};
use crate::services::{ffmpeg_command, sentence};
use crate::theme::{ActiveTokens as _, u};
use crate::ui::{EmptyState, Named as _};
use deck_core::APP_NAME;
use deck_media::PictureError;
use deck_media::kind::Kind;
use deck_recorder::RecorderError;
use deck_recorder::takes::StillError;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::*;

/// Why nothing is shown, and what to do about it.
struct Words {
    sign: &'static str,
    title: String,
    text: String,
    act: Option<(&'static str, Act)>,
    /// It helps to install ffmpeg, or a newer one.
    needs_ffmpeg: bool,
}

const SHOW: Option<(&str, Act)> = Some(("Show in Folder", Act::ShowInFolder));
const AGAIN: Option<(&str, Act)> = Some(("Try Again", Act::Again));

/// `path` is that of the file, if it is one.
fn words(error: &ViewError, path: Option<String>, has_more: bool) -> Words {
    match error {
        ViewError::Picture(error) => of_picture(error, path, has_more),
        ViewError::Still(_, StillFailed::Still(StillError::OnlyAPart)) => Words {
            sign: "image-off",
            title: "This picture needs a newer ffmpeg".into(),
            text: "The installed one reads only a part of it.".into(),
            act: AGAIN,
            needs_ffmpeg: true,
        },
        ViewError::Still(..) => {
            let what = match error {
                ViewError::Still(found, _) => format!("{} pictures need ffmpeg", found.name),
                _ => String::new(),
            };
            let other = match error {
                ViewError::Still(_, StillFailed::Service(error)) => Some(error.to_string()),
                _ => None,
            };
            of_ffmpeg(error, "image-off", "picture", &what, other)
        }
        ViewError::Clip(kind, why) => {
            let (sign, name) = match kind {
                Kind::Sound => ("volume-x", "sound"),
                _ => ("video-off", "video"),
            };
            let other = match &**why {
                PlaybackError::Recorder(_) => None,
                other => Some(other.to_string()),
            };
            let what = "Playing videos and sounds needs ffmpeg";
            of_ffmpeg(error, sign, name, what, other)
        }
        ViewError::NoPictures(why) => Words {
            sign: "video-off",
            title: "This video cannot be played".into(),
            text: sentence(why),
            act: SHOW,
            needs_ffmpeg: false,
        },
    }
}

/// What ffmpeg could not do. `name` is what it is about, `needs` what is said if there is no ffmpeg, and `other` what
/// else went wrong.
fn of_ffmpeg(
    error: &ViewError,
    sign: &'static str,
    name: &str,
    needs: &str,
    other: Option<String>,
) -> Words {
    let words = |title: String, text: String, needs_ffmpeg: bool| Words {
        sign,
        title,
        text,
        act: if needs_ffmpeg { AGAIN } else { SHOW },
        needs_ffmpeg,
    };
    let cannot = format!(
        "This {name} cannot be {}",
        match name {
            "picture" => "read",
            _ => "played",
        }
    );
    match error.of_ffmpeg() {
        Some(RecorderError::FfmpegMissing { .. }) => words(
            needs.to_owned(),
            "Install it, and try again.".to_owned(),
            true,
        ),
        Some(RecorderError::FfmpegTooOld { version, .. }) => words(
            format!("{needs} 5.1 or newer"),
            format!("Version {version} is installed."),
            true,
        ),
        Some(RecorderError::NoDecoder(codec)) => words(
            "Your ffmpeg cannot read this format".to_owned(),
            format!("It has no decoder for {codec}."),
            false,
        ),
        // The rest of it names the file.
        Some(RecorderError::Ffmpeg { message, .. }) => {
            words(format!("This {name} is damaged"), sentence(message), false)
        }
        Some(RecorderError::Io { source, .. }) => {
            words(cannot, sentence(&source.to_string()), false)
        }
        Some(error) => words(cannot, sentence(&error.to_string()), false),
        None => words(cannot, sentence(&other.unwrap_or_default()), false),
    }
}

/// `path` is that of the file, if it is one.
fn of_picture(error: &PictureError, path: Option<String>, has_more: bool) -> Words {
    let words = |sign, title: &str, text: String, act| Words {
        sign,
        title: title.to_owned(),
        text,
        act,
        needs_ffmpeg: false,
    };
    let is_file = path.is_some();
    let show = SHOW.filter(|_| is_file);
    match error {
        PictureError::Gone => words(
            "file-x",
            "This file is not there any more",
            path.unwrap_or_default(),
            has_more.then_some(("Next File", Act::Go(Goal::Next))),
        ),
        PictureError::NotAllowed => words(
            "lock",
            "This file cannot be read",
            "You have no permission to read it.".into(),
            show,
        ),
        PictureError::Unknown => words(
            "file-question-mark",
            &format!("{APP_NAME} cannot show this file"),
            "It is not a picture, video or sound that it knows.".into(),
            show,
        ),
        // Only for something in memory, where there is no file for ffmpeg.
        PictureError::NotHere(found) => words(
            "file-question-mark",
            &format!("{APP_NAME} cannot show this file"),
            format!("{} is only read from files.", found.name),
            show,
        ),
        PictureError::TooLarge { width, height } => {
            let bytes = u64::from(*width) * u64::from(*height) * 4;
            let needed = bytes as f64 / f64::from(1 << 30);
            words(
                "image-off",
                "This picture is too large",
                format!("{width} \u{d7} {height} pixels need {needed:.1} GB."),
                show,
            )
        }
        PictureError::TooLong => words(
            "image-off",
            "This picture is too large",
            "The file is too long to be read.".into(),
            show,
        ),
        PictureError::Damaged(why) => {
            words("image-off", "This picture is damaged", sentence(why), show)
        }
        PictureError::Io(error) => words(
            "file-x",
            "This file cannot be read",
            sentence(&error.to_string()),
            show,
        ),
    }
}

impl ViewerView {
    /// What there is in place of a picture.
    pub(super) fn render_state(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let words = match &self.state {
            State::Picture | State::Clip | State::Loading { is_late: false } => return None,
            State::Loading { is_late: true } => {
                let color = cx.tokens().text_secondary;
                return Some(
                    div()
                        .id("viewer-loading")
                        .role(Role::Status)
                        .aria_label("Loading")
                        .test_support()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Spinner::new().color(color))
                        .into_any_element(),
                );
            }
            State::Empty => Words {
                sign: "image",
                title: "Open a picture, video or sound".into(),
                text: "Or drop one here.".into(),
                act: Some(("Open File\u{2026}", Act::Open)),
                needs_ffmpeg: false,
            },
            State::NothingInFolder => Words {
                sign: "folder-open",
                title: "There is nothing to show in this folder".into(),
                text: "Drop one here, or open another file.".into(),
                act: Some(("Open File\u{2026}", Act::Open)),
                needs_ffmpeg: false,
            },
            State::Failed(error) => {
                let path = self.file().map(|file| file.display().to_string());
                words(error, path, self.has_next())
            }
        };
        let command = ffmpeg_command().filter(|_| words.needs_ffmpeg);
        let button = words.act.map(|(title, act)| {
            Button::new("viewer-help")
                .outline()
                .small()
                .named(title)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.perform(act, window, cx);
                }))
        });
        let state = EmptyState::new(words.sign, words.title, words.text);
        let state = match (button, command) {
            (Some(button), Some(command)) => {
                let copy = copy_button("copy-ffmpeg", "Copy command", command.to_owned(), cx);
                let buttons = div().flex().justify_center().gap(u(8.0));
                let help = div()
                    .flex()
                    .flex_col()
                    .gap(u(12.0))
                    .child(commands([command.into()], cx).text_center())
                    .child(buttons.child(copy).child(button));
                state.action(help)
            }
            (Some(button), None) => state.action(button),
            (None, _) => state,
        };
        let whole = div().absolute().inset_0().child(state);
        Some(whole.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::assert_icon_exists;
    use std::sync::Arc;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn every_problem_says_what_can_be_done() {
        let too_large = PictureError::TooLarge {
            width: 30_000,
            height: 20_000,
        };
        let all = [
            (PictureError::Gone, "/home/you/a.png"),
            (
                PictureError::NotAllowed,
                "You have no permission to read it.",
            ),
            (
                PictureError::Unknown,
                "It is not a picture, video or sound that it knows.",
            ),
            (too_large, "30000 × 20000 pixels need 2.2 GB."),
            (PictureError::TooLong, "The file is too long to be read."),
            (PictureError::Damaged("no end".into()), "No end."),
            (
                PictureError::Io(std::io::Error::other("a bad disk")),
                "A bad disk.",
            ),
        ];
        for (error, text) in all {
            let said = words(&error.into(), Some("/home/you/a.png".into()), true);
            assert_eq!(said.text, text);
            assert!(said.act.is_some(), "{text}");
            assert_icon_exists(said.sign);
        }
        // There is nothing else, and no folder.
        assert!(words(&PictureError::Gone.into(), None, false).act.is_none());
        assert!(
            words(&PictureError::Unknown.into(), None, true)
                .act
                .is_none()
        );
    }

    #[test]
    fn what_ffmpeg_lacks_is_said_with_what_helps() {
        let heic = deck_media::kind::by_name("a.heic".as_ref()).unwrap();
        let of_still = |error: RecorderError| {
            ViewError::Still(heic, StillFailed::Still(StillError::Recorder(error)))
        };
        let of_film = |error: RecorderError| ViewError::Clip(Kind::Video, Arc::new(error.into()));
        let missing = || RecorderError::FfmpegMissing {
            hint: String::new(),
        };
        let old = RecorderError::FfmpegTooOld {
            version: "4.4".into(),
            path: "/home/you/ffmpeg".into(),
            hint: String::new(),
        };
        let damaged = RecorderError::Ffmpeg {
            what: "reading /home/you/a.mp4".into(),
            message: "moov atom not found".into(),
        };
        let part = ViewError::Still(heic, StillFailed::Still(StillError::OnlyAPart));
        let all = [
            (of_still(missing()), "HEIC pictures need ffmpeg", true),
            (
                of_film(missing()),
                "Playing videos and sounds needs ffmpeg",
                true,
            ),
            (
                of_film(old),
                "Playing videos and sounds needs ffmpeg 5.1 or newer",
                true,
            ),
            (part, "This picture needs a newer ffmpeg", true),
            (
                of_film(RecorderError::NoDecoder("HEVC".into())),
                "Your ffmpeg cannot read this format",
                false,
            ),
            (of_film(damaged), "This video is damaged", false),
        ];
        for (error, title, needs_ffmpeg) in all {
            let said = words(&error, None, false);
            assert_eq!(
                (said.title.as_str(), said.needs_ffmpeg),
                (title, needs_ffmpeg)
            );
            assert!(!said.text.contains("/home/you"), "{}", said.text);
            assert!(said.act.is_some(), "{title}");
            assert_icon_exists(said.sign);
        }
    }
}
