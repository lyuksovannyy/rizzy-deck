//! How actions are shown in a list.

use crate::services::Services;
use crate::theme::{text, u};
use deck_macros::{Action, ActionKind};
use gpui_kit::component::button::Button;
use gpui_kit::{App, ParentElement as _, SharedString, Styled as _, div};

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
            let title = command.map_or_else(|| id.to_owned(), |command| command.title);
            // Its title is a sentence already.
            title.into()
        }
        Action::IfFocused { apps, .. } if apps.is_empty() => missing("If an app is focused"),
        Action::RunProgram { program, .. } if program.is_empty() => missing("Run a program"),
        Action::OpenUrl { url } if url.is_empty() => missing("Open a link"),
        Action::TypeText { text, .. } if text.is_empty() => missing("Type text"),
        Action::SetClipboard { text } if text.is_empty() => missing("Copy text"),
        Action::Comment { text } if text.trim().is_empty() => missing("Comment"),
        Action::MicRules(rules) if rules.rules.is_empty() => {
            missing("Everyone hears the microphone")
        }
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
    fn every_action_has_an_icon() {
        for kind in ActionKind::all() {
            let icon = Assets.load(&icon_path(icon_of(kind))).unwrap();
            assert!(icon.is_some(), "{kind:?}");
        }
    }
}
