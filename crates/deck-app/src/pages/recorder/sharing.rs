//! What the user has not chosen or does not share, and the buttons that ask for it. The desktop asks only
//! after one of these was pressed; [`crate::services::Media`] sees to that.

use super::RecorderPage;
use super::text::{item_name, sentence, source_icon};
use crate::services::{Media, Sharing, Use, pictures_of};
use deck_capture::NotShared;
use deck_macos::Permission;
use deck_recorder::{ItemId, SceneItem, SourceSpec};
use gpui_kit::*;

/// What the button says while the dialog of the desktop is open.
pub const WAITING: &str = "Waiting for your answer\u{2026}";

/// What is said about a source without a picture, and the button for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub sharing: Sharing,
    /// In two words, for a list: "Not shared".
    pub state: &'static str,
    /// Why, in a sentence.
    pub reason: String,
    /// The button.
    pub button: SharedString,
    /// The same where there is little room.
    pub short: &'static str,
    /// The button for a screen reader, with the name of the source.
    pub label: SharedString,
    /// The user is being asked right now.
    pub is_waiting: bool,
}

impl Offer {
    fn new(
        sharing: Sharing,
        lacking: Option<&deck_capture::CaptureError>,
        source: &SourceSpec,
        name: &str,
        is_waiting: bool,
    ) -> Option<Self> {
        let what = match source {
            SourceSpec::Window { .. } => "window",
            SourceSpec::Camera { .. } => "camera",
            _ => "screen",
        };
        let (reason, button, short): (_, SharedString, _) = match sharing {
            Sharing::Ready => return None,
            Sharing::NotChosen => (
                format!("Your desktop asks which {what} it may show, and remembers the answer."),
                format!("Choose a {what}\u{2026}").into(),
                "Choose\u{2026}",
            ),
            Sharing::NotShared(why) => {
                let reason = match why {
                    NotShared::Declined => format!(
                        "You closed the desktop\u{2019}s question without choosing a {what}."
                    ),
                    NotShared::Dismissed => {
                        format!("The desktop closed its question before you chose a {what}.")
                    }
                    NotShared::Unanswered => {
                        "The desktop\u{2019}s question was not answered.".to_owned()
                    }
                    NotShared::Stopped => "Sharing was stopped.".to_owned(),
                    NotShared::Skipped => "You closed the question for another source, so this \
                                           one was not asked for."
                        .to_owned(),
                    NotShared::NoPermission => match lacking {
                        Some(error) => sentence(&error.to_string()),
                        None => "The system does not allow it.".to_owned(),
                    },
                };
                match why {
                    NotShared::NoPermission if is_of_macos(lacking) => {
                        (reason, "Allow screen recording".into(), "Allow\u{2026}")
                    }
                    NotShared::NoPermission => (reason, "Try again".into(), "Try again"),
                    _ => (reason, "Ask again".into(), "Ask again"),
                }
            }
        };
        let label = format!("{} for {name}", button.trim_end_matches('\u{2026}'));
        Some(Self {
            sharing,
            state: match sharing {
                Sharing::NotChosen => "Not chosen",
                _ => "Not shared",
            },
            reason,
            button: if is_waiting { WAITING.into() } else { button },
            short: if is_waiting { "Waiting\u{2026}" } else { short },
            label: label.into(),
            is_waiting,
        })
    }

    pub fn is_not_shared(&self) -> bool {
        matches!(self.sharing, Sharing::NotShared(_))
    }
}

/// Whether macOS hides all screens, which only its settings change.
fn is_of_macos(lacking: Option<&deck_capture::CaptureError>) -> bool {
    let text = lacking.map(ToString::to_string).unwrap_or_default();
    Permission::mentioned_in(&text) == Some(Permission::ScreenRecording)
}

impl RecorderPage {
    /// What to say about a source that is not chosen or not shared; `None` if it can be shown.
    pub(super) fn offer(&self, source: &SourceSpec, name: &str) -> Option<Offer> {
        let id = Media::shared_id(source)?;
        let media = self.media();
        let sharing = media.sharing(id);
        let lacking = media.lacking_permission(id);
        Offer::new(sharing, lacking.as_ref(), source, name, media.is_asking(id))
    }

    pub(super) fn offer_of(&self, item: &SceneItem) -> Option<Offer> {
        self.offer(&item.source, &item_name(item))
    }

    /// Whether a scene has nothing to show for this item before the user does something.
    pub(super) fn is_unchosen(&self, item: &SceneItem) -> bool {
        self.offer_of(item).is_some()
    }

    /// Lets the desktop ask what a source shows. Only for a button that says so.
    pub(super) fn ask_for(&mut self, source: &SourceSpec, cx: &mut Context<Self>) {
        let Some(id) = Media::shared_id(source) else {
            return;
        };
        let media = self.media().clone();
        if is_of_macos(media.lacking_permission(id).as_ref()) {
            self.allow_screens(cx);
            return;
        }
        if media.sharing(id) == Sharing::Ready {
            return;
        }
        media.ask(id);
        if let Ok(recorder) = &self.recorder {
            recorder.retry_source(source);
        }
        self.renew_thumb(id, cx);
        cx.notify();
    }

    /// Asks for one item, which the user has pressed the button of.
    pub(super) fn choose(&mut self, item: &ItemId, cx: &mut Context<Self>) {
        let scenes = self.scene().into_iter().chain(self.camera_scene());
        let mut items = scenes.flat_map(|scene| &scene.items);
        if let Some(source) = items.find(|other| other.id == *item) {
            let source = source.source.clone();
            self.ask_for(&source, cx);
        }
        self.statuses.remove(item);
        self.sync_stage(cx);
        cx.notify();
    }

    /// What a button is about to use that nobody has chosen anything for yet.
    fn unanswered(&self, what: Use) -> Vec<SourceSpec> {
        let scene = match what {
            Use::Camera => self.camera_scene(),
            Use::Recording | Use::Replay => self.scene(),
        };
        let used = pictures_of(what, &self.setup, scene, &self.settings).into_iter();
        used.map(|(_, source)| source)
            .filter(|source| {
                Media::shared_id(source).is_some_and(|id| {
                    self.media().sharing(id) == Sharing::NotChosen && !self.media().is_asking(id)
                })
            })
            .collect()
    }

    /// Asks once for everything that a button uses and nobody has chosen anything for. Never for what is
    /// not shared: that has a button of its own.
    pub(super) fn ask_for_unanswered(&mut self, what: Use, cx: &mut Context<Self>) {
        let wanted = self.unanswered(what);
        for source in &wanted {
            self.ask_for(source, cx);
        }
        if !wanted.is_empty() {
            self.sync_stage(cx);
        }
    }

    /// What a button that uses something says about the question that comes first; empty if there is none.
    pub(super) fn asks_first(&self, what: Use) -> &'static str {
        match self.unanswered(what).as_slice() {
            [] => "",
            [SourceSpec::Window { .. }] => "Your desktop first asks which window it may show.",
            [_] => "Your desktop first asks which screen it may show.",
            _ => "Your desktop first asks what it may show.",
        }
    }

    /// What stands on the canvas when its only source shows nothing.
    pub(super) fn offer_message(&self, item: &SceneItem) -> Option<super::stage::Message> {
        let offer = self.offer_of(item)?;
        let name = item_name(item);
        let (title, text) = match offer.sharing {
            Sharing::NotShared(NotShared::NoPermission) => (
                format!("\u{201c}{name}\u{201d} is not shared"),
                offer.reason,
            ),
            Sharing::NotShared(_) => (
                format!("\u{201c}{name}\u{201d} is not shared"),
                format!("{} It stays empty until you ask again.", offer.reason),
            ),
            _ => (
                format!("\u{201c}{name}\u{201d} shows nothing yet"),
                offer.reason,
            ),
        };
        Some(super::stage::Message {
            icon: source_icon(&item.source),
            title: title.into(),
            text: text.into(),
            action: Some(offer.button),
            label: Some(offer.label),
            is_waiting: offer.is_waiting,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn offer(sharing: Sharing, is_waiting: bool) -> Option<Offer> {
        let window = SourceSpec::Window {
            id: "portal:window:1".into(),
            title: String::new(),
        };
        Offer::new(sharing, None, &window, "Chat", is_waiting)
    }

    #[test]
    fn every_reason_has_words_and_a_button() {
        assert_eq!(offer(Sharing::Ready, false), None);
        let new = offer(Sharing::NotChosen, false).unwrap();
        assert_eq!(
            (new.state, &*new.button),
            ("Not chosen", "Choose a window\u{2026}")
        );
        assert_eq!(&*new.label, "Choose a window for Chat");
        for why in [
            NotShared::Declined,
            NotShared::Dismissed,
            NotShared::Unanswered,
            NotShared::Stopped,
            NotShared::Skipped,
        ] {
            let offer = offer(Sharing::NotShared(why), false).unwrap();
            assert!(offer.is_not_shared() && offer.reason.ends_with('.'));
            assert_eq!((offer.state, &*offer.button), ("Not shared", "Ask again"));
            assert_eq!(&*offer.label, "Ask again for Chat");
        }
        let waiting = offer(Sharing::NotShared(NotShared::Declined), true).unwrap();
        assert_eq!(&*waiting.button, WAITING);
        assert_eq!(&*waiting.label, "Ask again for Chat");
    }

    #[test]
    fn a_lacking_permission_says_where_to_get_it() {
        let lacking = |what: &str, hint: &str| deck_capture::CaptureError::PermissionDenied {
            what: what.into(),
            hint: hint.into(),
        };
        let camera = SourceSpec::Camera { id: "cam".into() };
        let sharing = Sharing::NotShared(NotShared::NoPermission);
        let error = lacking("the camera", "add your user to the group");
        let offer = Offer::new(sharing, Some(&error), &camera, "Cam", false).unwrap();
        assert!(offer.reason.ends_with("add your user to the group."));
        assert_eq!(&*offer.button, "Try again");
    }
}
