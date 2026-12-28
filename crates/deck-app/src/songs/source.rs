//! The button that says what is listened to, with the list to choose something else from.

use crate::services::Services;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::icon;
use crate::ui::picker::{Choice, Picker, PickerEvent, picker_button};
use deck_core::media::{SourceInfo, SourceKind};
use deck_songs::WHAT_I_HEAR;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::*;

/// The user chose the source with this id.
pub(crate) struct SourceChosen(pub String);

/// The button. Its owner sets what is chosen.
pub(crate) struct SourceButton {
    chosen: String,
    picker: Option<Entity<Picker>>,
    /// The most room for the name, in design pixels.
    room: f32,
}

impl EventEmitter<SourceChosen> for SourceButton {}

impl SourceButton {
    pub fn new(chosen: String, cx: &mut Context<Self>) -> Self {
        let this = Self {
            chosen,
            picker: None,
            room: 180.0,
        };
        // Its name is known only from the list.
        if this.chosen != WHAT_I_HEAR {
            let songs = Services::global(cx).songs.clone();
            let sources = cx.background_spawn(async move { songs.sources() });
            cx.spawn(async move |this, cx| {
                sources.await;
                // Fails when the button is gone.
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        this
    }

    /// Leaves room for what is beside it.
    pub fn narrow(mut self) -> Self {
        self.room = 120.0;
        self
    }

    pub fn set_chosen(&mut self, chosen: String, cx: &mut Context<Self>) {
        if self.chosen != chosen {
            self.chosen = chosen;
            cx.notify();
        }
    }

    /// The id of what is chosen.
    pub fn chosen(&self) -> &str {
        &self.chosen
    }

    /// Whether the list is open, which has keys of its own.
    pub fn is_open(&self) -> bool {
        self.picker.is_some()
    }

    fn open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if !open {
            self.picker = None;
            return;
        }
        let picker = cx.new(|cx| {
            Picker::new("Search sources", choices(&[]), window, cx)
                .with_note(Some("Looking for what else there is\u{2026}".into()))
        });
        cx.subscribe_in(&picker, window, |this, _, event, _, cx| {
            this.picker = None;
            if let PickerEvent::Chosen(id) = event {
                let id = id.strip_prefix(ID).unwrap_or(id).to_owned();
                cx.emit(SourceChosen(id));
            }
            cx.notify();
        })
        .detach();
        let songs = Services::global(cx).songs.clone();
        let mixer = Services::global(cx).audio.clone();
        let sources = cx.background_spawn(async move { songs.sources() });
        let list = picker.downgrade();
        cx.spawn(async move |_, cx| {
            let sources = sources.await;
            // Fails when the list was closed meanwhile.
            let _ = list.update(cx, |list, cx| {
                list.set_choices(choices(&sources), cx);
                let note = match mixer.mixer() {
                    Ok(_) => "",
                    Err(_) => "While the mixer is off, there are only microphones.",
                };
                list.set_note(note, cx);
            });
        })
        .detach();
        self.picker = Some(picker);
    }
}

/// In front of the ids in the list, as that of [`WHAT_I_HEAR`] is empty.
const ID: &str = "source:";

/// Where a source is in the list, and under which title.
fn section(kind: SourceKind) -> (usize, &'static str) {
    match kind {
        SourceKind::Microphone => (3, "Microphones and inputs"),
        SourceKind::DiscordUserAudio => (2, "Voices"),
        _ => (1, "Mixer and applications"),
    }
}

fn choices(sources: &[SourceInfo]) -> Vec<Choice> {
    let heard = Choice {
        id: ID.to_owned(),
        title: "What I hear".into(),
        detail: "Everything that plays".into(),
        icon: "headphones".into(),
        ..Choice::default()
    };
    let mut sources: Vec<_> = sources.iter().collect();
    sources.sort_by_key(|source| section(source.kind).0);
    let sources = sources.into_iter().map(|source| Choice {
        id: format!("{ID}{}", source.id.as_str()),
        title: source.name.clone().into(),
        detail: source.detail.clone().into(),
        icon: match source.kind {
            SourceKind::Microphone => "mic",
            SourceKind::DiscordUserAudio => "user",
            SourceKind::Mix => "sliders-vertical",
            _ => "audio-lines",
        }
        .into(),
        section: section(source.kind).1.into(),
        ..Choice::default()
    });
    std::iter::once(heard).chain(sources).collect()
}

impl Render for SourceButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = Services::global(cx).songs.name_of(&self.chosen);
        let tokens = cx.tokens();
        let this = cx.weak_entity();
        let trigger = Button::new("song-source")
            .outline()
            .small()
            .accessibility_label(format!("Listen to: {name}"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .text_size(u(text::BODY))
                    .child(div().max_w(u(self.room)).truncate().child(name))
                    .child(icon("chevron-down", 12.0, tokens.text_tertiary)),
            );
        picker_button(
            "song-sources",
            trigger,
            self.picker.clone(),
            move |open, window, cx| {
                // Fails when the button is gone.
                let _ = this.update(cx, |this, cx| this.open(open, window, cx));
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_microphone_is_never_the_first_to_be_offered() {
        let sources = [
            SourceInfo::new("mic", SourceKind::Microphone, "Microphone"),
            SourceInfo::new("app", SourceKind::AppAudio, "Firefox"),
            SourceInfo::new("mix", SourceKind::Mix, "Stream Mix"),
        ];
        let choices = choices(&sources);
        let ids: Vec<_> = choices.iter().map(|choice| choice.id.as_str()).collect();
        assert_eq!(ids, ["source:", "source:app", "source:mix", "source:mic"]);
    }
}
