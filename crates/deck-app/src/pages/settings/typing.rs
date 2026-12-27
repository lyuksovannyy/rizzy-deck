//! What is below the switch "Fix what I just typed": whether it works, and if not, what is missing and
//! how to get it. Nothing here changes the system. Commands are there to be copied, and the pages of the
//! system's settings are opened.

use crate::pages::shortcuts::{Advice, labeled};
use crate::services::{FIX, ServiceId, Services};
use crate::system::permissions;
use crate::theme::{ActiveTokens as _, u};
use deck_core::command::CommandId;
use deck_core::platform::Platform;
use deck_macos::Permission;
use deck_typing::{Pause, Setup, Status, leave_command};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::*;
use std::time::Duration;

/// The switch that this belongs to.
pub(super) const SWITCH: &str = "keyboard_layout.fix_typed";
/// How often it looks while it is on the screen. The reader itself looks for a missing step every two
/// seconds.
const LOOK: Duration = Duration::from_secs(1);

/// The state of the reader in words.
pub(super) struct TypingSetup {
    status: Status,
    /// The group that is of no use any more once the switch is off.
    left_over: Option<String>,
    has_shortcut: bool,
    _looking: Task<()>,
}

/// One thing to say.
struct Part {
    heading: String,
    /// Sentences, and commands on indented lines.
    text: String,
    permission: Option<Permission>,
}

impl TypingSetup {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let looking = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                // Fails when the page is gone.
                if this
                    .update(cx, |this: &mut Self, cx| this.look(cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        let changes = Services::global(cx).changes();
        crate::bridge::deliver(changes, cx, |this: &mut Self, changed, cx| {
            if changed.contains(&ServiceId::Typing) {
                this.look(cx);
            }
        })
        .detach();
        let mut this = Self {
            status: Status::Off,
            left_over: None,
            has_shortcut: false,
            _looking: looking,
        };
        this.look(cx);
        this
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let services = Services::global(cx);
        let status = services.typing.status();
        let left_over = services.typing.left_over_group();
        let has_shortcut = services.shortcuts.of(&CommandId::from(FIX)).is_some();
        if (&status, &left_over, has_shortcut) != (&self.status, &self.left_over, self.has_shortcut)
        {
            self.status = status;
            self.left_over = left_over;
            self.has_shortcut = has_shortcut;
            cx.notify();
        }
    }

    /// Whether there is anything to say.
    pub fn is_empty(&self) -> bool {
        self.status == Status::Off && self.left_over.is_none()
    }

    fn parts(&self) -> Vec<Part> {
        let mut parts = match &self.status {
            Status::Off => {
                let part = |group: &String| Part {
                    heading: format!("You are still in the \u{201c}{group}\u{201d} group."),
                    text: format!(
                        "Every program you run can read your keyboard through it. Radial menus use \
                         it, too, to keep the mouse from games. To leave it, run this and log out \
                         and in again:\n    {}",
                        leave_command(group)
                    ),
                    permission: None,
                };
                return self.left_over.iter().map(part).collect();
            }
            // One thing after the other: the shortcut can wait until it works.
            Status::NeedsSetup(missing) => return missing.iter().map(part_of).collect(),
            Status::Reading => vec![ready("Reading what you type.")],
            Status::Paused(pause) => vec![ready(&format!("{}.", pause.text()))],
        };
        if !self.has_shortcut {
            parts.push(Part {
                heading: "Choose a shortcut above.".into(),
                text: "Without one, only the palette, menus and macros can run it.".into(),
                permission: None,
            });
        }
        parts
    }

    /// Whether looking again can change something at once.
    fn can_check(&self) -> bool {
        matches!(
            self.status,
            Status::NeedsSetup(_) | Status::Paused(Pause::Stopped)
        )
    }
}

fn ready(now: &str) -> Part {
    let more = match Platform::current() {
        Platform::Windows => " Programs that run as administrator are not seen.",
        // Another app can leave it on, and then nothing seems to work.
        Platform::MacOs if now.contains("protects") => {
            " If this stays, an app has left the secure keyboard entry on: quit the one that asked \
             for a password last."
        }
        Platform::Linux | Platform::MacOs => "",
    };
    Part {
        heading: "Ready.".into(),
        text: format!("{now}{more}"),
        permission: None,
    }
}

fn part_of(setup: &Setup) -> Part {
    let mut text = setup.text();
    if let Some(command) = setup.command() {
        text.push_str(&format!("\n    {command}"));
    }
    if let Some(command) = setup.undo_command() {
        text.push_str(&format!("\nTo undo it:\n    {command}"));
    }
    Part {
        heading: setup.heading().into(),
        text,
        permission: setup.permission(),
    }
}

impl Render for TypingSetup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.tokens().text;
        let parts = self.parts().into_iter().enumerate().map(|(index, part)| {
            let heading = SharedString::from(part.heading);
            div()
                .flex()
                .flex_col()
                .gap(u(4.0))
                .child(
                    div()
                        .id(("typing-heading", index))
                        .role(Role::Label)
                        .aria_label(heading.clone())
                        .test_support()
                        .text_color(color)
                        .font_weight(FontWeight::MEDIUM)
                        .child(heading),
                )
                .child(Advice::new(format!("typing-setup-{index}"), &part.text))
                .children(part.permission.map(|permission| {
                    let button = Button::new(("typing-permission", index)).outline().small();
                    let button = labeled(button, permissions::button_label(permission));
                    let open = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        permissions::open_settings(permission, cx);
                    };
                    div().flex().child(button.on_click(open))
                }))
        });
        div()
            .id("typing-setup")
            .w_full()
            .flex()
            .flex_col()
            .gap(u(12.0))
            .line_height(u(20.0))
            .children(parts)
            .children(self.can_check().then(|| {
                let button = Button::new("typing-check").outline().small();
                let button = labeled(button, "Check Again");
                div()
                    .flex()
                    .child(button.on_click(cx.listener(|this, _, _, cx| {
                        Services::global(cx).typing.check_again();
                        this.look(cx);
                    })))
            }))
    }
}
