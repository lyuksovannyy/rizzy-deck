//! Advice of a back end as something to act on: prose, and commands that can be copied.
//!
//! Errors carry their fix as one text. The commands in it are quoted, follow a colon or stand on
//! indented lines of their own; [`read`] takes them out, and [`Advice`] shows each with a button
//! that copies it. Of the commands of several package managers, only the one of this system is
//! shown.

use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::icon;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::*;
use std::sync::LazyLock;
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

/// A family of Linux distributions with the same package manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Distro {
    Arch,
    Debian,
    Fedora,
    Suse,
}

impl Distro {
    const ALL: [Self; 4] = [Self::Arch, Self::Debian, Self::Fedora, Self::Suse];

    const fn name(self) -> &'static str {
        match self {
            Self::Arch => "Arch",
            Self::Debian => "Debian or Ubuntu",
            Self::Fedora => "Fedora",
            Self::Suse => "openSUSE",
        }
    }

    /// The names in `/etc/os-release`.
    const fn ids(self) -> &'static [&'static str] {
        match self {
            Self::Arch => &["arch"],
            Self::Debian => &["debian", "ubuntu"],
            Self::Fedora => &["fedora", "rhel"],
            Self::Suse => &["suse", "opensuse"],
        }
    }

    /// The distribution whose package manager this command calls.
    fn of_command(command: &str) -> Option<Self> {
        let command = command.strip_prefix("sudo ").unwrap_or(command);
        Some(match command.split_whitespace().next()? {
            "pacman" => Self::Arch,
            "apt" | "apt-get" => Self::Debian,
            "dnf" | "yum" => Self::Fedora,
            "zypper" => Self::Suse,
            _ => return None,
        })
    }

    /// Reads the content of `/etc/os-release`.
    fn of_release(content: &str) -> Option<Self> {
        let value = |name: &str| {
            let line = content.lines().find_map(|line| line.strip_prefix(name))?;
            Some(line.trim_matches(['"', '\'']).to_owned())
        };
        // The names of the relatives come after the own one, the nearest first.
        let names = [value("ID="), value("ID_LIKE=")].map(Option::unwrap_or_default);
        (names.iter().flat_map(|names| names.split_whitespace())).find_map(|name| {
            let mut all = Self::ALL.into_iter();
            all.find(|distro| distro.ids().contains(&name))
        })
    }

    /// The one that runs here.
    fn current() -> Option<Self> {
        static CURRENT: LazyLock<Option<Distro>> = LazyLock::new(|| {
            // Missing on other systems.
            let content = std::fs::read_to_string("/etc/os-release").ok()?;
            Distro::of_release(&content)
        });
        *CURRENT
    }
}

/// A part of an advice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    /// Something to read.
    Text(String),
    /// Something to copy: a command, or the content of a file.
    Command {
        /// The command.
        text: String,
        /// Which of several it is, or what it is for.
        name: Option<String>,
    },
}

/// Takes the commands out of `advice`. In the sentence, "the command below" or its name stands for
/// each.
pub(super) fn read(advice: &str) -> Vec<Part> {
    read_on(advice, Distro::current())
}

fn read_on(advice: &str, distro: Option<Distro>) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let total: usize = (advice.lines().filter(|line| !is_block(line)))
        .map(|line| inline(line, 0, 2).1.len())
        .sum();
    let mut count = 0;
    let mut in_block = false;
    for line in advice.lines().filter(|line| !line.trim().is_empty()) {
        if is_block(line) {
            match parts.last_mut() {
                Some(Part::Command { text, .. }) if in_block => {
                    text.push('\n');
                    text.push_str(line.trim());
                }
                _ => parts.push(Part::Command {
                    text: line.trim().to_owned(),
                    name: None,
                }),
            }
            in_block = true;
            continue;
        }
        in_block = false;
        if let Some(found) = alternatives(line, distro) {
            parts.extend(found);
            continue;
        }
        let (prose, commands) = inline(line, count, total);
        parts.push(Part::Text(prose));
        for text in commands {
            count += 1;
            let name = (total > 1).then(|| format!("Command {count}"));
            parts.push(Part::Command { text, name });
        }
    }
    parts
}

/// Reads a line that ends with the same command for several package managers, such as "Install it,
/// for example with `sudo pacman -S a` or `sudo apt install a`." Of these, the one of `distro` is
/// enough; if it is not among them, each says what it is for.
fn alternatives(line: &str, distro: Option<Distro>) -> Option<Vec<Part>> {
    let (_, commands) = inline(line, 0, 2);
    let named: Vec<(Distro, String)> = (commands.into_iter())
        .map(|command| Some((Distro::of_command(&command)?, command)))
        .collect::<Option<_>>()?;
    if named.len() < 2 {
        return None;
    }
    let (start, ..) = next_command(line)?;
    let before = &line[..start];
    let lead = (before.to_lowercase().rfind("for example")).map_or(before, |at| &before[..at]);
    let lead = lead.trim_end_matches([' ', ',', ':', '"', '`']);
    let lead = lead.strip_suffix(" with").unwrap_or(lead);
    let mut parts = Vec::new();
    if !lead.is_empty() {
        parts.push(Part::Text(crate::services::sentence(lead)));
    }
    let ours = named.iter().find(|(found, _)| Some(*found) == distro);
    if let Some((_, command)) = ours {
        parts.push(Part::Command {
            text: command.clone(),
            name: None,
        });
    } else {
        parts.extend(named.into_iter().map(|(distro, text)| Part::Command {
            text,
            name: Some(distro.name().to_owned()),
        }));
    }
    Some(parts)
}

/// Whether there is a command to copy in `text`.
pub(crate) fn has_commands(text: &str) -> bool {
    (read(text).iter()).any(|part| matches!(part, Part::Command { .. }))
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
pub(crate) fn labeled(button: Button, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    button
        .accessibility_label(label.clone())
        .child(div().text_size(u(text::BODY)).child(label))
}

/// A button that copies a text and says so.
pub(crate) struct CopyButton {
    /// What it copies, as in "Copy command".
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
            ("check", tokens.accent_text, "Copied".into())
        } else {
            ("copy", tokens.text_secondary, self.label.clone())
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

/// A [`CopyButton`] for `value`. The label says what that is, as in "Copy command".
pub(crate) fn copy_button(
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
pub(crate) struct Advice {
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
                Part::Command {
                    text: command,
                    name,
                } => {
                    let copy = copy_button(
                        SharedString::from(format!("copy-{id}-{index}")),
                        "Copy command",
                        command.clone(),
                        window,
                        cx,
                    );
                    command_line(command, name, copy, cx).into_any_element()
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

fn command_line(
    command: String,
    name: Option<String>,
    copy: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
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
                .text_size(u(text::SMALL))
                .children(name.map(|name| div().text_color(tokens.text_tertiary).child(name)))
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(tokens.text)
                        .child(command),
                ),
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
        Part::Command {
            text: text.into(),
            name: None,
        }
    }

    fn named(name: &str, text: &str) -> Part {
        Part::Command {
            text: text.into(),
            name: Some(name.into()),
        }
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
    fn only_the_package_manager_of_this_system_is_named() {
        // The real text for a missing ffmpeg.
        let hint = deck_recorder::ffmpeg_install_hint(deck_core::platform::Platform::Linux);
        let lead = prose("Install it with your package manager.");
        assert_eq!(
            read_on(hint, Some(Distro::Fedora)),
            [lead.clone(), command("sudo dnf install ffmpeg")]
        );
        for unknown in [None, Some(Distro::Suse)] {
            assert_eq!(
                read_on(hint, unknown),
                [
                    lead.clone(),
                    named("Arch", "sudo pacman -S ffmpeg"),
                    named("Debian or Ubuntu", "sudo apt install ffmpeg"),
                    named("Fedora", "sudo dnf install ffmpeg"),
                ]
            );
        }
        assert_eq!(
            read_on(
                "For example `sudo pacman -S a` or `sudo dnf install a`.",
                None
            )
            .len(),
            2
        );
    }

    #[test]
    fn a_distribution_is_known_by_its_relatives() {
        let of = Distro::of_release;
        assert_eq!(of("NAME=\"Arch Linux\"\nID=arch\n"), Some(Distro::Arch));
        let mint = "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\nVERSION_ID=\"22\"";
        assert_eq!(of(mint), Some(Distro::Debian));
        let leap = "ID=\"opensuse-leap\"\nID_LIKE=\"suse opensuse\"";
        assert_eq!(of(leap), Some(Distro::Suse));
        assert_eq!(of("ID=nixos"), None);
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
                named(
                    "Command 1",
                    "echo 'KERNEL==\"uinput\"' | sudo tee /etc/a.rules && \
                     sudo udevadm trigger /dev/uinput"
                ),
                named("Command 2", "sudo usermod -aG input \"$USER\""),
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
