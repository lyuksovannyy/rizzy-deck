//! How actions are shown in a list.

use crate::services::Services;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{DISABLED, Keycaps, icon, percent};
use deck_macros::{Action, ActionKind, IssueKind, MicRules, MicTarget};
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Hsla, ParentElement as _, SharedString, Styled as _, div};

/// Buttons with words in the size of the text around them; the Kit's own labels are larger.
pub trait Words {
    /// Puts words on the button, which are its name as well unless another one comes later.
    fn words(self, words: impl Into<SharedString>) -> Self;
}

impl Words for Button {
    fn words(self, words: impl Into<SharedString>) -> Self {
        let words = words.into();
        self.accessibility_label(words.clone())
            .child(div().text_size(u(text::BODY)).child(words))
    }
}

/// An entry of a menu that shows the keys that do the same in the list. `keys` is empty if there
/// are none, and `can` says whether it can be chosen.
pub fn menu_item(
    label: &'static str,
    icon_name: &'static str,
    keys: &'static str,
    is_danger: bool,
    can: bool,
) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        let tokens = cx.tokens();
        let (color, text_color): (Hsla, Hsla) = if is_danger {
            (tokens.danger, tokens.danger)
        } else {
            (tokens.text_secondary, tokens.text)
        };
        let caps = (!keys.is_empty()).then(|| Keycaps::parse(keys));
        div()
            .flex_1()
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .text_color(text_color)
            .when(!can, |this| this.opacity(DISABLED))
            .child(icon(icon_name, 14.0, color).flex_none())
            .child(div().flex_1().whitespace_nowrap().pr(u(16.0)).child(label))
            .children(caps)
    })
    .accessibility_label(label)
    .disabled(!can)
}

/// The name of an action in the menu: the one of the catalog, written like a sentence.
pub fn title_of(kind: ActionKind) -> String {
    let (first, rest) = kind.info().title.split_at(1);
    format!("{first}{}", rest.to_lowercase())
}

/// What an action does, in the few words that fit next to its name.
pub fn detail_of(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::KeyTap => "Press and release",
        ActionKind::KeyDown | ActionKind::MouseDown => "Holds it down",
        ActionKind::KeyUp | ActionKind::MouseUp => "Lets it go",
        ActionKind::TypeText => "Into the focused app",
        ActionKind::MouseClick => "Where the pointer is",
        ActionKind::MouseMove => "To a place, or by a distance",
        ActionKind::Scroll => "Turns the mouse wheel",
        ActionKind::Delay => "Fixed or random",
        ActionKind::Repeat => "A few times, or until stopped",
        ActionKind::IfFocused => "Other steps in other apps",
        ActionKind::Stop => "Ends it here",
        ActionKind::InvokeCommand => "Anything Rizzy Deck can do",
        ActionKind::MicMute => "Or unmute it",
        ActionKind::MicRules => "App by app",
        ActionKind::RunProgram => "With arguments",
        ActionKind::OpenUrl => "In your browser",
        ActionKind::SetClipboard => "To the clipboard",
        ActionKind::Paste => "From the clipboard",
        ActionKind::Comment => "A note for yourself",
    }
}

/// What is wrong with an action or a macro, and what to do about it.
pub fn issue_text(kind: &IssueKind) -> String {
    let stays = |what: &str, release: ActionKind| {
        format!(
            "{what} stays down until the macro ends. Add {} to let it go sooner.",
            title_of(release)
        )
    };
    match kind {
        IssueKind::KeyNotReleased(key) => stays(key.label(), ActionKind::KeyUp),
        IssueKind::ButtonNotReleased(button) => {
            let button = format!("The {} mouse button", button.label().to_lowercase());
            stays(&button, ActionKind::MouseUp)
        }
        IssueKind::UnusedRelease => {
            "The actions under \u{201c}When released\u{201d} never run in this mode. Choose \
             \u{201c}While held\u{201d} or \u{201c}Toggle\u{201d}."
                .into()
        }
        IssueKind::UnknownCommand(_) => "This command no longer exists. Choose another one.".into(),
        // Sentences already, which begin with the name of a key.
        IssueKind::OwnShortcut(found) => found.to_string(),
        kind => crate::services::sentence(&kind.to_string()),
    }
}

/// Who hears the microphone, in words.
fn hears(rules: &MicRules) -> String {
    let apps = |mute: bool| -> Vec<&str> {
        let rules = rules.rules.iter().filter(|rule| rule.mute == mute);
        rules
            .filter_map(|rule| match &rule.target {
                MicTarget::App(name) => Some(name.as_str()),
                MicTarget::All => None,
            })
            .collect()
    };
    let silent = apps(true);
    let mut heard = apps(false);
    // Silence wins.
    heard.retain(|app| !silent.iter().any(|other| other.eq_ignore_ascii_case(app)));
    let is_all_silent = rules
        .rules
        .iter()
        .any(|rule| rule.mute && rule.target == MicTarget::All);
    let who = match (is_all_silent, heard.as_slice(), silent.as_slice()) {
        (true, [], _) => "Nobody hears".to_owned(),
        (true, [app], _) => format!("Only {app} hears"),
        (true, apps, _) => format!("Only {} hear", listed(apps)),
        (false, _, []) => "Everyone hears".to_owned(),
        (false, _, apps) => format!("Everyone but {} hears", listed(apps)),
    };
    let volume = (rules.volume * 100.0).round();
    if volume == 100.0 || who.starts_with("Nobody") {
        format!("{who} the microphone")
    } else {
        format!("{who} the microphone, at {}", percent(rules.volume))
    }
}

/// "a, b and c"
pub fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [name] => (*name).to_owned(),
        [names @ .., last] => format!("{} and {last}", names.join(", ")),
    }
}

/// The icon of an action.
pub fn icon_of(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::KeyTap => "keyboard",
        ActionKind::KeyDown | ActionKind::MouseDown => "arrow-down-to-line",
        ActionKind::KeyUp | ActionKind::MouseUp => "arrow-up-from-line",
        ActionKind::TypeText => "text-cursor-input",
        ActionKind::MouseClick => "mouse-pointer-click",
        ActionKind::MouseMove => "move",
        ActionKind::Scroll => "mouse",
        ActionKind::Delay => "timer",
        ActionKind::Repeat => "repeat",
        ActionKind::IfFocused => "split",
        ActionKind::Stop => "circle-stop",
        ActionKind::InvokeCommand => "square-terminal",
        ActionKind::MicMute => "mic-off",
        ActionKind::MicRules => "mic",
        ActionKind::RunProgram => "app-window",
        ActionKind::OpenUrl => "link",
        ActionKind::SetClipboard => "clipboard-copy",
        ActionKind::Paste => "clipboard-paste",
        ActionKind::Comment => "message-square",
    }
}

/// What an action does in a line, also while it is not complete.
pub fn summary(action: &Action, cx: &App) -> SharedString {
    let missing = |what: &str| SharedString::from(what.to_owned());
    match action {
        Action::InvokeCommand(invocation) => {
            let id = invocation.command.as_str();
            if id.is_empty() {
                return missing("Run a command");
            }
            let command = Services::global(cx).commands.get(id);
            // Its title is a sentence already.
            command.map_or_else(|| missing("Unknown command"), |found| found.title.into())
        }
        Action::IfFocused { apps, .. } if apps.is_empty() => missing("If an app is focused"),
        Action::RunProgram { program, .. } if program.is_empty() => missing("Run a program"),
        Action::OpenUrl { url } if url.is_empty() => missing("Open a link"),
        Action::TypeText { text, .. } if text.is_empty() => missing("Type text"),
        Action::SetClipboard { text } if text.is_empty() => missing("Copy text"),
        Action::Comment { text } if text.trim().is_empty() => missing("Comment"),
        Action::MicRules(rules) => hears(rules).into(),
        Action::Repeat {
            count: deck_macros::RepeatCount::Times(1),
            ..
        } => missing("Repeat once"),
        action => action.summary().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{Assets, icon_path};
    use gpui_kit::AssetSource as _;

    #[test]
    fn microphone_rules_are_said_in_words() {
        let said = |rules: &[&str], volume| hears(&MicRules::parse(rules, volume).unwrap());
        assert_eq!(said(&[], 1.0), "Everyone hears the microphone");
        assert_eq!(
            said(&["discord", "!obs", "!all"], 1.0),
            "Only discord hears the microphone"
        );
        assert_eq!(
            said(&["a", "b", "c", "!all"], 0.8),
            "Only a, b and c hear the microphone, at 80 %"
        );
        assert_eq!(
            said(&["all", "!obs"], 1.0),
            "Everyone but obs hears the microphone"
        );
        assert_eq!(
            said(&["obs", "!OBS", "!all"], 2.0),
            "Nobody hears the microphone"
        );
    }

    #[test]
    fn names_are_sentences_and_problems_say_what_to_do() {
        assert_eq!(title_of(ActionKind::KeyUp), "Release key");
        assert_eq!(title_of(ActionKind::MouseClick), "Click");
        let text = issue_text(&IssueKind::KeyNotReleased(deck_core::keys::Key::ShiftLeft));
        assert_eq!(
            text,
            "Left Shift stays down until the macro ends. Add Release key to let it go sooner."
        );
        assert_eq!(issue_text(&IssueKind::EmptyRepeat), "This repeats nothing.");
    }

    #[test]
    fn every_action_has_an_icon() {
        for kind in ActionKind::all() {
            let icon = Assets.load(&icon_path(icon_of(kind))).unwrap();
            assert!(icon.is_some(), "{kind:?}");
        }
    }
}
