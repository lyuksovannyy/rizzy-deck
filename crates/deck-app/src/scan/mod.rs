//! Reading a text or a code on the screen or in another picture: from the command to the result.
//!
//! [`begin`] asks for a part of the screen ([`shell::pick`]), or gets a picture that was copied or is in a
//! file, and shows what is in it, in a small window over
//! the application the user is in ([`ScanView`]). A text can go to the clipboard at once instead, if the
//! user wants that. For a code in front of a camera there is a window of its own ([`CameraView`]) that shows
//! what the camera sees until there is one. Before the screen is looked at, it makes sure that a language can be read, and leads to
//! the page Scan otherwise.
//!
//! What was read stays in the memory of this window. [`crate::services::Scan`] says what else is true of it.

mod actions;
mod camera;
mod facts;
mod render;
pub(crate) mod source;
mod view;

pub use camera::{CameraEvent, CameraView};
pub use view::{ScanEvent, ScanView, Session};

use crate::pages;
use crate::services::input::{LOOK, LOOKS};
use crate::services::{
    Delivery, Level, Notice, ScanError, ScanJob, ScanSettings, ScanSource, Services, deliver_read,
    line_count, names_of, sentence,
};
use crate::shell::{self, Wanted};
use deck_input::WindowKey;
use deck_vision::language::Tag;
use deck_vision::ocr::{LanguageState, TextResult};
use deck_vision::picture::Picture;
use gpui_kit::{App, AppContext as _, AsyncApp};
use source::Found;

/// Notices about scans take the place of each other.
const TAG: &str = "scan";
/// What to do when there was no text.
const NO_TEXT: &str = "Select a little more around it, or choose another language.";
/// And when there was no code.
const NO_CODE: &str = "Select a little more around it, or zoom in.";

pub(crate) fn bind_keys(cx: &mut App) {
    view::bind_keys(cx);
}

/// Reads something on the screen or in a picture. Returns at once.
pub fn begin(job: ScanJob, cx: &mut App) {
    shell::spawn_unseen(async move |cx| run(job, cx).await, cx);
}

async fn run(job: ScanJob, cx: &mut AsyncApp) {
    let services = cx.update(|cx| Services::global(cx).clone());
    let ScanJob {
        wanted,
        source,
        languages,
        delivery,
    } = job;
    let failed = match wanted {
        Wanted::Text => "The text was not read",
        Wanted::Code => "The code was not read",
    };
    if let Err(error) = services.scan.check() {
        return services.notify.error(failed, error);
    }
    if source == ScanSource::Camera {
        return match services.media.capture_status() {
            Ok(()) => cx.update(shell::show_camera),
            Err(error) => services.notify.error(failed, error),
        };
    }
    // Nobody should install a language for nothing.
    if source == ScanSource::Screen
        && let Err(error) = services.media.can_take_still()
    {
        return services.notify.error(failed, error);
    }
    let languages = languages.unwrap_or_else(|| services.scan.languages());
    if wanted == Wanted::Text {
        // Before the user selects something for nothing.
        let (scan, wanted) = (services.scan.clone(), languages.clone());
        let is_ready = cx.background_spawn(async move {
            let status = scan.status();
            status.is_ok_and(|status| status.is_ok_and(|status| status.is_ready_for(&wanted)))
        });
        if !is_ready.await {
            return cx.update(|cx| pages::scan::ask_for_languages(languages, cx));
        }
    }
    let settings: ScanSettings = services.settings.get();
    // Without access to the clipboard from the background, only a window of ours can copy.
    let at_once = (wanted == Wanted::Text && services.clipboard.backend().is_ok())
        .then(|| delivery.or_else(|| (!settings.show_first).then_some(settings.delivery)))
        .flatten();
    let before = match at_once {
        Some(Delivery::Paste | Delivery::CopyAndPaste) => window_in_front(&services, cx).await,
        _ => None,
    };
    let entry = match source {
        ScanSource::Entry(id) => Some(id),
        _ => None,
    };
    let found = match source {
        ScanSource::Screen => {
            let picked = cx.update(|cx| shell::pick(wanted, cx)).await;
            let found = |picture: Option<Picture>| picture.map_or(Found::Nothing, Found::Picture);
            picked.map(found).map_err(|error| error.to_string())
        }
        source => source::find(source, &services, cx).await,
    };
    let picture = match found {
        Ok(Found::Picture(picture)) => Some(picture),
        // The window with the result finds it.
        Ok(Found::OnClipboard) => None,
        // Somebody has changed their mind.
        Ok(Found::Nothing) => return,
        Err(error) => return tell(&services, Level::Error, failed, error),
    };
    match (at_once, picture) {
        (Some(delivery), Some(picture)) => {
            read_and_deliver(&services, picture, languages, delivery, before, cx).await;
        }
        (_, picture) => {
            let session = match picture {
                Some(picture) => Session::new(wanted, picture, languages, delivery),
                None => Session::of_clipboard(wanted, languages, delivery),
            };
            cx.update(|cx| shell::show_scan(session.of_entry(entry), cx));
        }
    }
}

/// The window that the user is in, once the one of ours is gone in which the command was run.
async fn window_in_front(services: &Services, cx: &mut AsyncApp) -> Option<WindowKey> {
    for _ in 0..LOOKS {
        if services.input.focus().is_settled() {
            break;
        }
        cx.background_executor().timer(LOOK).await;
    }
    services.input.focused_window().ok()??.key()
}

async fn read_and_deliver(
    services: &Services,
    picture: Picture,
    languages: Vec<Tag>,
    delivery: Delivery,
    before: Option<WindowKey>,
    cx: &mut AsyncApp,
) {
    let read = match services.scan.read_text(picture, languages) {
        Ok(reading) => reading.wait().await,
        Err(error) => Err(error.into()),
    };
    let read = match read {
        Ok(read) => read,
        Err(error) if error.is_cancelled() => return,
        Err(error) => return tell(services, Level::Error, "The text was not read", why(&error)),
    };
    if read.is_empty() {
        return tell(services, Level::Info, "No text found", NO_TEXT.to_owned());
    }
    let keep_lines = services.settings.get::<ScanSettings>().keep_lines;
    let text = read.text(keep_lines);
    let lines = line_count(&text);
    let left_out = left_out(&read);
    let mut delivery = delivery;
    // Said once it is true.
    let mut said = None;
    if delivery != Delivery::Copy {
        // Reading takes seconds, and the user may be in another window by now.
        let now = window_in_front(services, cx).await;
        if before.is_none() || now != before {
            delivery = Delivery::Copy;
            let why = match services.input.watcher_status() {
                Ok(()) => "Another window has the keyboard.",
                Err(_) => "This desktop does not tell which window has the keyboard.",
            };
            let body = format!("{why} {left_out}");
            let body = body.trim_end().to_owned();
            said = Some((Level::Info, "Copied, not pasted".to_owned(), body));
        } else if !left_out.is_empty() {
            said = Some((Level::Info, format!("Read {lines}"), left_out));
        }
    } else {
        said = Some((Level::Success, format!("Copied {lines}"), left_out));
    }
    let services = services.clone();
    let done = said.map(|(level, title, body)| -> Box<dyn FnOnce() + Send> {
        Box::new(move || tell(&services, level, title, body))
    });
    cx.update(|cx| deliver_read(text, delivery, done, cx));
}

fn tell(services: &Services, level: Level, title: impl Into<String>, body: String) {
    let notice = Notice::new(level, title, body);
    services.notify.show(notice.with_tag(TAG));
}

/// An error as a sentence. It does not quote what is in the picture.
fn why(error: &ScanError) -> String {
    sentence(&error.to_string())
}

/// Which languages were not looked for, and why; empty if all were.
fn left_out(read: &TextResult) -> String {
    let of = |wanted: LanguageState| {
        let of = read.left_out.iter().filter(|(_, state)| *state == wanted);
        of.map(|(tag, _)| tag.clone()).collect::<Vec<_>>()
    };
    let say = |tags: Vec<Tag>, why_one: &str, why_more: &str| match &tags[..] {
        [] => None,
        [one] => Some(format!("{} was not used: {why_one}.", one.name())),
        more => Some(format!("{} were not used: {why_more}.", names_of(more))),
    };
    let missing = say(
        of(LanguageState::Missing),
        "its data is not installed",
        "their data is not installed",
    );
    let unsupported = say(
        of(LanguageState::Unsupported),
        "there is no data for it",
        "there is no data for them",
    );
    let all: Vec<String> = missing.into_iter().chain(unsupported).collect();
    all.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_vision::ocr::Engine;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn languages_that_were_left_out_are_named() {
        let read = |left_out: &[(&str, LanguageState)]| TextResult {
            engines: vec![Engine::Tesseract],
            lines: Vec::new(),
            used: Vec::new(),
            left_out: (left_out.iter())
                .map(|(tag, state)| (Tag::new(tag), *state))
                .collect(),
        };
        use LanguageState::{Missing, Unsupported};
        assert_eq!(left_out(&read(&[])), "");
        assert_eq!(
            left_out(&read(&[("uk", Missing)])),
            "Ukrainian was not used: its data is not installed."
        );
        assert_eq!(
            left_out(&read(&[
                ("uk", Missing),
                ("de", Missing),
                ("xx", Unsupported)
            ])),
            "Ukrainian and German were not used: their data is not installed. xx was not used: \
             there is no data for it."
        );
    }
}
