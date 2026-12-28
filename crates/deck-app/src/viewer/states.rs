//! What is on the stage when there is no picture.

use super::menu::{Act, Goal};
use super::{State, ViewerView};
use crate::theme::ActiveTokens as _;
use crate::ui::{EmptyState, Named as _};
use deck_core::APP_NAME;
use deck_media::PictureError;
use deck_media::kind::Kind;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::*;

/// Why there is no picture, and what to do about it.
struct Words {
    sign: &'static str,
    title: String,
    text: String,
    act: Option<(&'static str, Act)>,
}

const SHOW: Option<(&str, Act)> = Some(("Show in Folder", Act::ShowInFolder));

/// `path` is that of the file, if it is one.
fn words(error: &PictureError, path: Option<String>, has_more: bool) -> Words {
    let words = |sign, title: &str, text: String, act| Words {
        sign,
        title: title.to_owned(),
        text,
        act,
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
            "It is not a picture that it knows.".into(),
            show,
        ),
        PictureError::NotHere(found) => {
            let what = match found.kind {
                Kind::Picture | Kind::Animation => format!("{} pictures", found.name),
                Kind::Video => "Videos".to_owned(),
                Kind::Sound => "Sounds".to_owned(),
            };
            words(
                "file-question-mark",
                &format!("{APP_NAME} cannot show this file"),
                format!("{what} cannot be opened here yet."),
                show,
            )
        }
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
        PictureError::Damaged(why) => words(
            "image-off",
            "This picture is damaged",
            crate::services::sentence(why),
            show,
        ),
        PictureError::Io(error) => words(
            "file-x",
            "This file cannot be read",
            crate::services::sentence(&error.to_string()),
            show,
        ),
    }
}

impl ViewerView {
    /// What there is in place of a picture.
    pub(super) fn render_state(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let words = match &self.state {
            State::Picture | State::Loading { is_late: false } => return None,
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
                title: "Open a picture".into(),
                text: "Or drop one here.".into(),
                act: Some(("Open File\u{2026}", Act::Open)),
            },
            State::NothingInFolder => Words {
                sign: "folder-open",
                title: "There is no picture in this folder".into(),
                text: "Drop one here, or open another file.".into(),
                act: Some(("Open File\u{2026}", Act::Open)),
            },
            State::Failed(error) => {
                let path = self.file().map(|file| file.display().to_string());
                words(error, path, self.has_next())
            }
        };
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
        let state = match button {
            Some(button) => state.action(button),
            None => state,
        };
        let whole = div().absolute().inset_0().child(state);
        Some(whole.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::assert_icon_exists;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn every_problem_says_what_can_be_done() {
        let video = deck_media::kind::by_name("a.mp4".as_ref()).unwrap();
        let heic = deck_media::kind::by_name("a.heic".as_ref()).unwrap();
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
            (PictureError::Unknown, "It is not a picture that it knows."),
            (
                PictureError::NotHere(video),
                "Videos cannot be opened here yet.",
            ),
            (
                PictureError::NotHere(heic),
                "HEIC pictures cannot be opened here yet.",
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
            let said = words(&error, Some("/home/you/a.png".into()), true);
            assert_eq!(said.text, text);
            assert!(said.act.is_some(), "{text}");
            assert_icon_exists(said.sign);
        }
        // There is nothing else, and no folder.
        assert!(words(&PictureError::Gone, None, false).act.is_none());
        assert!(words(&PictureError::Unknown, None, true).act.is_none());
    }
}
