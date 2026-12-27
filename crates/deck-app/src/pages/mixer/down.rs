//! What stands in place of a page that needs the mixer while the mixer does not run.

use super::MixerPage;
use super::widgets::{report, why};
use crate::pages::Page as _;
use crate::services::{AudioSettings, ServiceError, Services};
use crate::ui::{EmptyState, Unavailable, Weight, page_action};
use deck_core::APP_NAME;
use gpui_kit::*;

/// Switches the mixer on, or off and on again after it failed.
fn turn_on(cx: &App) {
    let services = Services::global(cx);
    let settings = &services.settings;
    let mut result = Ok(());
    if settings.get::<AudioSettings>().enabled {
        result = settings.update::<AudioSettings>(|audio| audio.enabled = false);
    }
    let result =
        result.and_then(|()| settings.update::<AudioSettings>(|audio| audio.enabled = true));
    report("The mixer was not switched on", result, services);
}

/// Says why there is no mixer, with a button where one helps.
pub fn render_down(error: &ServiceError, cx: &App) -> AnyElement {
    let button = |label: &'static str| {
        page_action("turn-on", label, None, Weight::Main, false, cx)
            .on_click(|_, _, cx| turn_on(cx))
    };
    let empty =
        |title: &'static str, text: SharedString| EmptyState::new(MixerPage::ICON, title, text);
    match error {
        ServiceError::Starting(_) => empty(
            "Starting the mixer\u{2026}",
            "Opening the microphone and the outputs.".into(),
        )
        .into_any_element(),
        ServiceError::Off(_) => empty(
            "The mixer is off",
            "No audio device is open. The soundboard and the virtual microphone are silent.".into(),
        )
        .action(button("Turn on the mixer"))
        .into_any_element(),
        ServiceError::Stopped(_) => empty(
            "The mixer has stopped",
            format!("{APP_NAME} is closing.").into(),
        )
        .into_any_element(),
        ServiceError::Unavailable { .. } => {
            let (title, text) = why(error);
            Unavailable::new(title, text)
                .action(button("Try again"))
                .into_any_element()
        }
    }
}
