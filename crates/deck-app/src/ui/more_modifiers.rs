use super::{Switch, icon};
use crate::pages::shortcuts::Advice;
use crate::services::{BindingId, Combinations, Services, shortcut_names};
use crate::theme::{ActiveTokens as _, u};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_hotkeys::{BackendKind, MoreModifiers as How};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::*;

type ChangeHandler = Box<dyn Fn(&bool, &mut Window, &mut App)>;

/// The modifiers in a sentence.
pub(crate) const fn modifiers(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "Control, Shift, Option or Command",
        Platform::Linux => "Ctrl, Shift, Alt or Super",
        Platform::Windows => "Ctrl, Shift, Alt or Win",
    }
}

/// How a held shortcut works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hold {
    /// Whether the app in front gets the keys, too, where the user can choose that.
    passes_keys: Option<bool>,
}

/// What there is to say below a shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Content {
    Switch {
        is_on: bool,
        about: SharedString,
        /// Whether it says that something does not work.
        is_problem: bool,
    },
    /// It works anyway.
    Always,
    /// The line for the configuration of Hyprland.
    ByHand(String),
}

/// The option of a shortcut to work also while Ctrl, Shift, Alt or Meta are held, for below its field.
/// What it shows depends on the keys and on the system.
#[derive(IntoElement)]
pub struct MoreModifiers {
    content: Content,
    on_change: Option<ChangeHandler>,
}

impl MoreModifiers {
    /// For the shortcut of this binding. `None` where there is nothing to offer: without a shortcut, for
    /// keys that cannot have it, and on a desktop that cannot do it.
    pub fn of(
        binding: &BindingId,
        shortcut: Option<Shortcut>,
        is_on: bool,
        cx: &App,
    ) -> Option<Self> {
        Self::made(binding, shortcut, is_on, None, cx)
    }

    /// The same for a shortcut that does something for as long as it is held. `passes_keys` says whether
    /// the app in front gets the keys, too, if the user can choose that.
    pub fn of_held(
        binding: &BindingId,
        shortcut: Option<Shortcut>,
        is_on: bool,
        passes_keys: Option<bool>,
        cx: &App,
    ) -> Option<Self> {
        Self::made(binding, shortcut, is_on, Some(Hold { passes_keys }), cx)
    }

    fn made(
        binding: &BindingId,
        shortcut: Option<Shortcut>,
        is_on: bool,
        hold: Option<Hold>,
        cx: &App,
    ) -> Option<Self> {
        let shortcut = shortcut?;
        let shortcuts = &Services::global(cx).shortcuts;
        let content = if shortcut.mouse().is_some() {
            if shortcuts.always_keeps_keys() {
                // There, mouse buttons do not work at all.
                return None;
            }
            Content::Always
        } else if shortcut.with_more_modifiers().is_empty() {
            return None;
        } else {
            match shortcuts.more_modifiers() {
                How::No => return None,
                How::ByHand => Content::ByHand(shortcuts.hyprland_bind(binding, shortcut)?),
                how @ (How::Quiet | How::Listed) => {
                    let found = shortcuts.combinations_of(binding);
                    let (about, is_problem) = about(shortcut, is_on, how, hold, &found);
                    Content::Switch {
                        is_on,
                        about: about.into(),
                        is_problem,
                    }
                }
            }
        };
        Some(Self {
            content,
            on_change: None,
        })
    }

    /// Called with what the user wants.
    #[must_use]
    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Box::new(handler));
        self
    }
}

/// What the switch says about itself, and whether that is a problem.
fn about(
    shortcut: Shortcut,
    is_on: bool,
    how: How,
    hold: Option<Hold>,
    found: &Combinations,
) -> (String, bool) {
    let platform = Platform::current();
    let (keys, more) = (shortcut.display_for(platform), modifiers(platform));
    if is_on && let Some(problem) = found.problem() {
        return (problem, true);
    }
    let mut text = match (is_on, hold) {
        (false, Some(_)) => format!("Does not start while you hold {more}."),
        _ => format!("For games: {keys} works while you hold them, and the game still gets them."),
    };
    let mut add = |more: String| {
        text.push(' ');
        text.push_str(&more);
    };
    if is_on && let Some(others) = found.others() {
        add(others);
    }
    let (left_out, is_one) = shortcut_names(shortcut.more_modifiers_left_out().into_iter());
    if !left_out.is_empty() {
        let which = if is_one { "that" } else { "those" };
        add(format!("Not as {left_out}: the system keeps {which}."));
    }
    if how == How::Listed {
        let count = 1 + shortcut.with_more_modifiers().len();
        add(format!(
            "GNOME lists and asks for each combination on its own: {count} for {keys}."
        ));
        if is_on {
            let then = match hold {
                Some(_) => format!("let go. Press {keys} again to end it."),
                None => "let go, and the next press may do nothing.".to_owned(),
            };
            add(format!(
                "If you press or let go of {more} while holding {keys}, GNOME may not report that you \
                 {then}"
            ));
        }
    }
    let is_grabbed = found.backend == Some(BackendKind::X11);
    let passes_keys = hold.map(|hold| hold.passes_keys);
    if is_on && is_grabbed && matches!(passes_keys, Some(None | Some(false))) {
        add(format!(
            "While you hold {keys}, the app in front gets no other keys."
        ));
        if passes_keys == Some(Some(false)) {
            add("Switch on \u{201c}Pass the keys on\u{201d} to change that.".to_owned());
        }
    }
    (text, false)
}

impl RenderOnce for MoreModifiers {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens().clone();
        let more = modifiers(Platform::current());
        let quiet = |text: SharedString| {
            div()
                .id("more-modifiers-about")
                .role(Role::Label)
                .aria_label(text.clone())
                .test_support()
                .line_height(u(20.0))
                .text_color(tokens.text_secondary)
        };
        match self.content {
            Content::Always => {
                let text = SharedString::from(format!("Also works with {more} held."));
                quiet(text.clone()).child(text).into_any_element()
            }
            Content::ByHand(line) => {
                let text = format!(
                    "Hyprland decides in its own configuration whether it also works with {more} held. \
                     This line does it:"
                );
                let advice = format!("{text}\n    {line}");
                div()
                    .id("more-modifiers-by-hand")
                    .test_support()
                    .line_height(u(20.0))
                    .text_color(tokens.text_secondary)
                    .child(Advice::new("more-modifiers-advice", &advice))
                    .into_any_element()
            }
            Content::Switch {
                is_on,
                about,
                is_problem,
            } => {
                let label = SharedString::from(format!("Also with {more} held"));
                let mut switch = Switch::new("more-modifiers")
                    .checked(is_on)
                    .accessibility_label(label.clone());
                if let Some(handler) = self.on_change {
                    switch = switch.on_click(handler);
                }
                let mark = is_problem.then(|| {
                    let mark = icon("triangle-alert", 14.0, tokens.warning);
                    div().flex_none().pt(u(3.0)).child(mark)
                });
                let about = quiet(about.clone())
                    .flex()
                    .items_start()
                    .gap(u(6.0))
                    .children(mark)
                    .child(div().min_w_0().child(about));
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(16.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .line_height(u(20.0))
                            .child(label)
                            .child(about),
                    )
                    .child(div().flex_none().child(switch))
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn say(
        is_on: bool,
        how: How,
        hold: Option<Option<bool>>,
        found: &Combinations,
    ) -> (String, bool) {
        let hold = hold.map(|passes_keys| Hold { passes_keys });
        about("F13".parse().unwrap(), is_on, how, hold, found)
    }

    #[test]
    fn the_switch_says_what_it_does_here() {
        let fine = Combinations::default();
        let (text, _) = say(false, How::Quiet, None, &fine);
        assert_eq!(
            text,
            "For games: F13 works while you hold them, and the game still gets them."
        );
        assert_eq!(say(true, How::Quiet, Some(None), &fine).0, text);
        let (text, _) = say(false, How::Quiet, Some(None), &fine);
        assert!(text.starts_with("Does not start while you hold"), "{text}");
        let (text, _) = say(true, How::Listed, Some(None), &fine);
        assert!(text.contains("on its own: 16 for F13."), "{text}");
        assert!(text.ends_with("Press F13 again to end it."), "{text}");
        // What runs once, too: the press after it is taken for a part of the one before.
        let (text, _) = say(true, How::Listed, None, &fine);
        assert!(text.ends_with("the next press may do nothing."), "{text}");
        let (text, _) = say(false, How::Listed, None, &fine);
        assert!(!text.contains("may not report"), "{text}");
        let (text, _) = say(true, How::Quiet, None, &fine);
        assert!(!text.contains("GNOME"), "{text}");
        let grabbed = Combinations {
            backend: Some(BackendKind::X11),
            ..Combinations::default()
        };
        let (text, _) = say(true, How::Quiet, Some(None), &grabbed);
        assert!(text.ends_with("gets no other keys."), "{text}");
        let (text, _) = say(true, How::Quiet, Some(Some(false)), &grabbed);
        assert!(text.contains("Pass the keys on"), "{text}");
        let (text, _) = say(true, How::Quiet, Some(Some(true)), &grabbed);
        assert!(!text.contains("no other keys"), "{text}");
    }

    #[test]
    fn the_modifiers_have_the_names_of_the_system() {
        for platform in [Platform::Linux, Platform::Windows, Platform::MacOs] {
            let text = modifiers(platform);
            let meta = match platform {
                Platform::Linux => "Super",
                Platform::Windows => "Win",
                Platform::MacOs => "Command",
            };
            assert!(text.ends_with(&format!(" or {meta}")), "{text}");
        }
        let (text, _) = say(true, How::Listed, None, &Combinations::default());
        let more = modifiers(Platform::current());
        assert!(text.contains(&format!("let go of {more} while")), "{text}");
    }

    #[test]
    fn it_says_which_keys_the_system_keeps() {
        let of = |keys: &str| {
            let fine = Combinations::default();
            about(keys.parse().unwrap(), false, How::Quiet, None, &fine).0
        };
        assert!(!of("F13").contains("keeps"));
        let closes: Shortcut = "Alt+F4".parse().unwrap();
        let closes = closes.display_for(Platform::current());
        let text = of("F4");
        assert!(text.contains(&format!("Not as {closes}")), "{text}");
        assert!(text.contains(": the system keeps th"), "{text}");
    }

    #[test]
    fn a_problem_goes_first() {
        let keys: Shortcut = "Ctrl+F13".parse().unwrap();
        let found = Combinations {
            missing: vec![(keys, "another program has it".into())],
            ..Combinations::default()
        };
        let (text, is_problem) = say(true, How::Quiet, None, &found);
        assert!(is_problem && text.starts_with("Works, but not as"));
        // Old news, once it is off.
        assert!(!say(false, How::Quiet, None, &found).1);
    }
}
