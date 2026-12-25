//! Advice of a back end as something to act on: prose, and commands that can be copied.
//!
//! Errors carry their fix as one text. The commands in it are quoted, follow a colon or stand on
//! indented lines of their own; [`read`] takes them out, and [`Advice`] shows each with a button
//! that copies it.

use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::icon;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::*;
use std::time::Duration;

/// How long a copy button says that it has copied.
const COPIED: Duration = Duration::from_secs(2);

/// What a command in a sentence begins with.
const PROGRAMS: [&str; 9] = [
    "sudo ",
    "echo ",
    "brew ",
    "winget ",
    "systemctl ",
    "modprobe ",
    "flatpak ",
    "xdg-",
    "usermod ",
];

/// A part of an advice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    /// Something to read.
    Text(String),
    /// Something to copy: a command, or the content of a file.
    Command(String),
}

/// Takes the commands out of `advice`. In the sentence, "the command below" or a number stands for
/// each.
pub(super) fn read(advice: &str) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let total: usize = (advice.lines().filter(|line| !is_block(line)))
        .map(|line| inline(line, 0, 2).1.len())
        .sum();
    let mut count = 0;
    let mut in_block = false;
    for line in advice.lines().filter(|line| !line.trim().is_empty()) {
        if is_block(line) {
            match parts.last_mut() {
                Some(Part::Command(block)) if in_block => {
                    block.push('\n');
                    block.push_str(line.trim());
                }
                _ => parts.push(Part::Command(line.trim().to_owned())),
            }
            in_block = true;
            continue;
        }
        in_block = false;
        let (prose, commands) = inline(line, count, total);
        count += commands.len();
        parts.push(Part::Text(prose));
        parts.extend(commands.into_iter().map(Part::Command));
    }
    parts
}

/// Whether there is a command to copy in `text`.
pub(super) fn has_commands(text: &str) -> bool {
    (read(text).iter()).any(|part| matches!(part, Part::Command(_)))
}

fn is_block(line: &str) -> bool {
    line.starts_with("    ") && !line.trim().is_empty()
}

/// The sentence without its commands, of which there are `total` in the whole advice and `before`
/// before this line.
fn inline(line: &str, before: usize, total: usize) -> (String, Vec<String>) {
    let mut prose = String::new();
    let mut commands = Vec::new();
    let mut rest = line.trim();
    while let Some((start, end, after)) = next_command(rest) {
        commands.push(rest[start..end].trim().to_owned());
        let before_it = rest[..start].trim_end_matches(['"', '`']);
        // "with: the command below" reads better without the colon.
        match before_it.strip_suffix(" with: ") {
            Some(before_it) => {
                prose.push_str(before_it);
                prose.push_str(" with ");
            }
            None => prose.push_str(before_it),
        }
        if total == 1 {
            prose.push_str("the command below");
        } else {
            prose.push_str(&format!("command {}", before + commands.len()));
        }
        rest = &rest[after..];
        // The back ends leave a space there, so that the stop is not taken for a part of it.
        if let Some(stopped) = rest.strip_prefix(" .") {
            prose.push('.');
            rest = stopped;
        }
    }
    prose.push_str(rest);
    (prose, commands)
}

/// Where the first command starts and ends, and where the sentence goes on.
fn next_command(text: &str) -> Option<(usize, usize, usize)> {
    let begins = |at: usize| {
        PROGRAMS
            .iter()
            .any(|program| text[at..].starts_with(program))
    };
    for (at, found) in text.char_indices() {
        match found {
            '"' | '`' if begins(at + 1) => {
                let length = text[at + 1..].find(found)?;
                return Some((at + 1, at + 1 + length, at + 2 + length));
            }
            ':' if text[at..].starts_with(": ") && begins(at + 2) => {
                let start = at + 2;
                let end = [" . ", ", and "]
                    .iter()
                    .filter_map(|stop| text[start..].find(stop))
                    .min()
                    .map_or(text.trim_end_matches('.').len(), |length| start + length);
                return Some((start, end, end));
            }
            _ => {}
        }
    }
    None
}

/// The label of a button in the size of the text around it; the Kit's own is a little larger.
pub(super) fn labeled(button: Button, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    button
        .accessibility_label(label.clone())
        .child(div().text_size(u(text::BODY)).child(label))
}

/// A button that copies a text and says so.
pub(super) struct CopyButton {
    label: SharedString,
    value: SharedString,
    copied: Option<Task<()>>,
}

impl CopyButton {
    fn copy(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.value.to_string()));
        self.copied = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            // Fails when the button is gone.
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for CopyButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let (name, color, tooltip) = if self.copied.is_some() {
            ("check", tokens.accent_text, "Copied")
        } else {
            ("copy", tokens.text_secondary, "Copy")
        };
        Button::new("copy")
            .ghost()
            .small()
            .icon(icon(name, 14.0, color))
            .tooltip(tooltip)
            .accessibility_label(self.label.clone())
            .on_click(cx.listener(|this, _, _, cx| this.copy(cx)))
    }
}

/// A [`CopyButton`] for `value`. The label is for screen readers.
pub(super) fn copy_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let (id, label, value) = (id.into(), label.into(), value.into());
    let button = window.use_keyed_state(id.clone(), cx, |_, _| CopyButton {
        label: label.clone(),
        value: value.clone(),
        copied: None,
    });
    button.update(cx, |button, _| {
        button.label = label;
        button.value = value;
    });
    div().id(id).flex_none().child(button)
}

/// Shows an advice: sentences, and commands to copy.
#[derive(IntoElement)]
pub(super) struct Advice {
    id: SharedString,
    parts: Vec<Part>,
}

impl Advice {
    /// The id must be the only one of its kind in the view.
    pub fn new(id: impl Into<SharedString>, advice: &str) -> Self {
        Self {
            id: id.into(),
            parts: read(advice),
        }
    }
}

impl RenderOnce for Advice {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let parts: Vec<AnyElement> = (self.parts.into_iter().enumerate())
            .map(|(index, part)| match part {
                Part::Text(prose) => div()
                    .id(("text", index))
                    .role(Role::Label)
                    .aria_label(prose.clone())
                    .test_support()
                    .child(prose)
                    .into_any_element(),
                Part::Command(command) => {
                    let copy = copy_button(
                        SharedString::from(format!("copy-{id}-{index}")),
                        "Copy the command",
                        command.clone(),
                        window,
                        cx,
                    );
                    command_line(command, copy, cx).into_any_element()
                }
            })
            .collect();
        div()
            .id(id)
            .flex()
            .flex_col()
            .gap(u(4.0))
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .text_color(cx.tokens().text_secondary)
            .children(parts)
    }
}

fn command_line(command: String, copy: impl IntoElement, cx: &App) -> impl IntoElement {
    let tokens = cx.tokens();
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(u(8.0))
        .my(u(2.0))
        .pl(u(12.0))
        .pr(u(4.0))
        .py(u(4.0))
        .rounded(px(radius::CONTROL))
        .bg(tokens.raised)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py(u(2.0))
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(u(text::SMALL))
                .text_color(tokens.text)
                .child(command),
        )
        .child(copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn prose(text: &str) -> Part {
        Part::Text(text.into())
    }

    fn command(text: &str) -> Part {
        Part::Command(text.into())
    }

    #[test]
    fn takes_a_quoted_command_out_of_a_sentence() {
        let advice =
            "Run \"sudo usermod -aG input $USER\", then log out and in again. Say \"yes\" there.";
        assert_eq!(
            read(advice),
            [
                prose("Run the command below, then log out and in again. Say \"yes\" there."),
                command("sudo usermod -aG input $USER"),
            ]
        );
    }

    #[test]
    fn numbers_several_commands() {
        assert_eq!(
            read("For example `sudo pacman -S ffmpeg` or `sudo apt install ffmpeg`."),
            [
                prose("For example command 1 or command 2."),
                command("sudo pacman -S ffmpeg"),
                command("sudo apt install ffmpeg"),
            ]
        );
    }

    #[test]
    fn a_command_after_a_colon_ends_with_the_sentence() {
        let advice = "Allow it with: echo 'KERNEL==\"uinput\"' | sudo tee /etc/a.rules && \
                      sudo udevadm trigger /dev/uinput . Or add yourself with: \
                      sudo usermod -aG input \"$USER\", and log in again.";
        assert_eq!(
            read(advice),
            [
                prose("Allow it with command 1. Or add yourself with command 2, and log in again."),
                command(
                    "echo 'KERNEL==\"uinput\"' | sudo tee /etc/a.rules && \
                     sudo udevadm trigger /dev/uinput"
                ),
                command("sudo usermod -aG input \"$USER\""),
            ]
        );
        assert_eq!(
            read("Load it with: sudo modprobe uinput."),
            [
                prose("Load it with the command below."),
                command("sudo modprobe uinput"),
            ]
        );
    }

    #[test]
    fn indented_lines_are_blocks() {
        let advice = "Load the module:\n    sudo modprobe -r a\n    sudo modprobe a\n  /etc/a.conf:\n    options a";
        assert_eq!(
            read(advice),
            [
                prose("Load the module:"),
                command("sudo modprobe -r a\nsudo modprobe a"),
                prose("/etc/a.conf:"),
                command("options a"),
            ]
        );
        assert_eq!(read("Choose other keys."), [prose("Choose other keys.")]);
    }
}
