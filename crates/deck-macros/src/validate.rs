//! Finding mistakes in a macro before it runs.
//!
//! Nothing here stops a macro from running: the engine copes with everything validation complains
//! about. It is for the editor, which shows the issues next to the actions they are about.

use crate::model::{
    Action, ActionPath, Macro, MacroId, MoveTarget, PathSegment, Phase, RepeatCount,
};
use deck_core::command::{CommandId, CommandRegistry};
use deck_core::keys::{Key, MouseButton};
use deck_core::shortcut::InvalidGlobalShortcut;

/// How deep repeats and conditions can be nested before validation complains. Much deeper ones can
/// not be read back from a file.
pub const MAX_DEPTH: usize = 32;

/// How bad an [`Issue`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    /// The macro runs, but maybe not as intended.
    Warning,
    /// Something in it cannot work.
    Error,
}

/// A mistake in a macro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// The action it is about; `None` for the macro as a whole.
    pub path: Option<ActionPath>,
    /// What is wrong. Its text is for the user.
    pub kind: IssueKind,
}

impl Issue {
    /// How bad it is.
    pub fn severity(&self) -> Severity {
        self.kind.severity()
    }
}

/// What can be wrong with a macro.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IssueKind {
    /// The library cannot store it.
    #[error("{0:?} cannot be a file name; use lowercase letters, digits, - and _")]
    InvalidId(MacroId),
    /// There is nothing to run.
    #[error("the macro has no actions")]
    NoActions,
    /// The shortcut would get in the way.
    #[error("{0}")]
    Shortcut(#[from] InvalidGlobalShortcut),
    /// The mode has no release phase.
    #[error("release actions never run in this mode; use hold or toggle")]
    UnusedRelease,
    /// An app name that matches nothing.
    #[error("the list of apps has an empty name")]
    EmptyAppName,
    /// No name to compare with.
    #[error("no app is listed, so this is never true")]
    NoApps,
    /// A key that stays down.
    #[error("{} is never released; it goes up when this phase of the macro ends", .0.label())]
    KeyNotReleased(Key),
    /// A button that stays down.
    #[error("{} is never released; it goes up when this phase of the macro ends", .0.label())]
    ButtonNotReleased(MouseButton),
    /// A release without a press.
    #[error("{} is released but was never pressed", .0.label())]
    KeyNotPressed(Key),
    /// A release without a press.
    #[error("{} is released but was never pressed", .0.label())]
    ButtonNotPressed(MouseButton),
    /// An endless loop at full speed.
    #[error("this repeats without a delay, hundreds of times per second; add a wait")]
    LoopWithoutDelay,
    /// An endless loop in the release actions, which [`stop`](crate::MacroEngine::stop) lets finish.
    #[error("release actions should come to an end; this repeats until the macro is stopped")]
    EndlessRelease,
    /// Actions behind an endless loop or a stop.
    #[error("this never runs, because the action before it does not go on")]
    Unreachable,
    /// A repeat of nothing, or zero times.
    #[error("this repeats nothing")]
    EmptyRepeat,
    /// Nesting beyond [`MAX_DEPTH`].
    #[error("the actions are nested too deeply")]
    TooDeep,
    /// The command is not registered.
    #[error("there is no command {0}")]
    UnknownCommand(CommandId),
    /// A field that must not be empty is.
    #[error("{0} is missing")]
    Missing(&'static str),
    /// A random delay whose end is before its start.
    #[error("the longest wait ({max} ms) is shorter than the shortest ({min} ms)")]
    ReversedDelay {
        /// The start of the range.
        min: u64,
        /// Its end.
        max: u64,
    },
    /// A click that does not happen.
    #[error("the button is clicked 0 times")]
    NoClicks,
    /// A place that is not on the display.
    #[error("the position is outside the display; use fractions from 0 to 1")]
    OutsideDisplay,
    /// Not a usable number.
    #[error("{0} is not a valid number here")]
    BadNumber(&'static str),
    /// The link does not say what to open it with.
    #[error("{0:?} is not a complete link; it should start with a scheme such as https://")]
    BadUrl(String),
}

impl IssueKind {
    /// How bad it is.
    pub fn severity(&self) -> Severity {
        match self {
            Self::InvalidId(_)
            | Self::TooDeep
            | Self::UnknownCommand(_)
            | Self::Missing(_)
            | Self::ReversedDelay { .. }
            | Self::BadNumber(_)
            | Self::BadUrl(_) => Severity::Error,
            Self::NoActions
            | Self::Shortcut(_)
            | Self::UnusedRelease
            | Self::EmptyAppName
            | Self::NoApps
            | Self::KeyNotReleased(_)
            | Self::ButtonNotReleased(_)
            | Self::KeyNotPressed(_)
            | Self::ButtonNotPressed(_)
            | Self::LoopWithoutDelay
            | Self::EndlessRelease
            | Self::Unreachable
            | Self::EmptyRepeat
            | Self::NoClicks
            | Self::OutsideDisplay => Severity::Warning,
        }
    }
}

/// Finds mistakes in a macro. With a registry, also commands that do not exist.
///
/// The issues of the macro as a whole come first, then those of its actions in order.
pub fn validate(makro: &Macro, commands: Option<&CommandRegistry>) -> Vec<Issue> {
    let mut validator = Validator {
        commands,
        issues: Vec::new(),
        path: ActionPath::root(Phase::Press),
    };
    validator.check_macro(makro);
    // Problems that only show after the walk, such as keys left down, go where their action is.
    validator.issues.sort_by(|a, b| a.path.cmp(&b.path));
    validator.issues
}

#[derive(Clone, Copy, PartialEq)]
enum Input {
    Key(Key),
    Button(MouseButton),
}

/// The inputs that are down, with the actions that pressed them.
type Down = Vec<(Input, ActionPath)>;

struct Validator<'a> {
    commands: Option<&'a CommandRegistry>,
    issues: Vec<Issue>,
    path: ActionPath,
}

impl Validator<'_> {
    fn check_macro(&mut self, makro: &Macro) {
        let mode = makro.trigger.mode;
        if !makro.id.is_valid() {
            self.about_macro(IssueKind::InvalidId(makro.id.clone()));
        }
        let runs_release = mode.has_release_phase();
        if makro.press.is_empty() && (makro.release.is_empty() || !runs_release) {
            self.about_macro(IssueKind::NoActions);
        }
        if let Some(Err(error)) = makro.trigger.shortcut.map(|s| s.is_valid_global()) {
            self.about_macro(error.into());
        }
        if !runs_release && !makro.release.is_empty() {
            self.about_macro(IssueKind::UnusedRelease);
        }
        let apps = &makro.target_apps;
        if [&apps.allow, &apps.deny].iter().any(|apps| has_blank(apps)) {
            self.about_macro(IssueKind::EmptyAppName);
        }
        if mode.repeats() && !makro.press.is_empty() && !takes_time(&makro.press) {
            self.about_macro(IssueKind::LoopWithoutDelay);
        }

        let mut down = Down::new();
        self.check_list(&makro.press, &mut down);
        if runs_release {
            self.path = ActionPath::root(Phase::Release);
            self.check_list(&makro.release, &mut down);
        }
        for (input, path) in down {
            let kind = match input {
                Input::Key(key) => IssueKind::KeyNotReleased(key),
                Input::Button(button) => IssueKind::ButtonNotReleased(button),
            };
            self.issues.push(Issue {
                path: Some(path),
                kind,
            });
        }
    }

    fn about_macro(&mut self, kind: IssueKind) {
        self.issues.push(Issue { path: None, kind });
    }

    fn report(&mut self, kind: IssueKind) {
        self.issues.push(Issue {
            path: Some(self.path.clone()),
            kind,
        });
    }

    fn check_list(&mut self, actions: &[Action], down: &mut Down) {
        let mut ended = false;
        for (index, action) in actions.iter().enumerate() {
            self.path.segments.push(PathSegment::Index(index));
            if ended && !matches!(action, Action::Comment { .. }) {
                self.report(IssueKind::Unreachable);
                // Once is enough.
                ended = false;
            }
            self.check_action(action, down);
            ended |= matches!(
                action,
                Action::Stop
                    | Action::Repeat {
                        count: RepeatCount::Forever,
                        ..
                    }
            );
            self.path.segments.pop();
        }
    }

    fn check_action(&mut self, action: &Action, down: &mut Down) {
        match action {
            Action::KeyDown { key } => self.press(Input::Key(*key), down),
            Action::MouseDown { button } => self.press(Input::Button(*button), down),
            Action::KeyUp { key } => {
                if !release(Input::Key(*key), down) {
                    self.report(IssueKind::KeyNotPressed(*key));
                }
            }
            Action::MouseUp { button } => {
                if !release(Input::Button(*button), down) {
                    self.report(IssueKind::ButtonNotPressed(*button));
                }
            }
            Action::TypeText { text, .. } | Action::SetClipboard { text } if text.is_empty() => {
                self.report(IssueKind::Missing("the text"));
            }
            Action::MouseClick { count: 0, .. } => self.report(IssueKind::NoClicks),
            Action::MouseMove(MoveTarget::Fraction { x, y, .. }) => {
                if !x.is_finite() || !y.is_finite() {
                    self.report(IssueKind::BadNumber("the position"));
                } else if ![x, y].iter().all(|v| (0.0..=1.0).contains(*v)) {
                    self.report(IssueKind::OutsideDisplay);
                }
            }
            Action::Scroll { dx, dy } if !dx.is_finite() || !dy.is_finite() => {
                self.report(IssueKind::BadNumber("the distance"));
            }
            Action::Delay {
                ms,
                max_ms: Some(max),
            } if max < ms => self.report(IssueKind::ReversedDelay {
                min: *ms,
                max: *max,
            }),
            Action::Repeat { count, actions } => {
                if actions.is_empty() || *count == RepeatCount::Times(0) {
                    self.report(IssueKind::EmptyRepeat);
                } else if *count == RepeatCount::Forever && !takes_time(actions) {
                    self.report(IssueKind::LoopWithoutDelay);
                }
                if *count == RepeatCount::Forever && self.path.phase == Phase::Release {
                    self.report(IssueKind::EndlessRelease);
                }
                self.nested(None, actions, down);
            }
            Action::IfFocused {
                apps,
                then,
                otherwise,
            } => {
                if apps.is_empty() {
                    self.report(IssueKind::NoApps);
                } else if has_blank(apps) {
                    self.report(IssueKind::EmptyAppName);
                }
                let mut other = down.clone();
                self.nested(Some(PathSegment::Then), then, down);
                self.nested(Some(PathSegment::Otherwise), otherwise, &mut other);
                // What either branch leaves down may be down.
                for entry in other {
                    if !down.iter().any(|(input, _)| *input == entry.0) {
                        down.push(entry);
                    }
                }
            }
            Action::InvokeCommand(invocation) => {
                let id = &invocation.command;
                if id.as_str().trim().is_empty() {
                    self.report(IssueKind::Missing("the command"));
                } else if self.commands.is_some_and(|c| c.get(id.as_str()).is_none()) {
                    self.report(IssueKind::UnknownCommand(id.clone()));
                }
            }
            Action::RunProgram { program, .. } if program.trim().is_empty() => {
                self.report(IssueKind::Missing("the program"));
            }
            Action::OpenUrl { url } if url.trim().is_empty() => {
                self.report(IssueKind::Missing("the link"));
            }
            Action::OpenUrl { url } if !has_scheme(url) => {
                self.report(IssueKind::BadUrl(url.clone()));
            }
            Action::MicRules(rules) if !(rules.volume.is_finite() && rules.volume >= 0.0) => {
                self.report(IssueKind::BadNumber("the volume"));
            }
            _ => {}
        }
    }

    fn press(&self, input: Input, down: &mut Down) {
        if !down.iter().any(|(held, _)| *held == input) {
            down.push((input, self.path.clone()));
        }
    }

    fn nested(&mut self, branch: Option<PathSegment>, actions: &[Action], down: &mut Down) {
        let depth = self
            .path
            .segments
            .iter()
            .filter(|segment| matches!(segment, PathSegment::Index(_)))
            .count();
        if depth > MAX_DEPTH {
            if !actions.is_empty() {
                self.report(IssueKind::TooDeep);
            }
            return;
        }
        self.path.segments.extend(branch);
        self.check_list(actions, down);
        if branch.is_some() {
            self.path.segments.pop();
        }
    }
}

fn release(input: Input, down: &mut Down) -> bool {
    let before = down.len();
    down.retain(|(held, _)| *held != input);
    down.len() < before
}

fn has_blank(apps: &[String]) -> bool {
    apps.iter().any(|app| app.trim().is_empty())
}

/// Whether running the list always waits somewhere, or ends the loop it is in.
fn takes_time(actions: &[Action]) -> bool {
    actions.iter().any(|action| match action {
        Action::Delay { ms, max_ms } => *ms > 0 || max_ms.is_some_and(|max| max > 0),
        Action::KeyTap { hold_ms, .. } => hold_ms.is_some_and(|ms| ms > 0),
        Action::TypeText { text, interval_ms } => *interval_ms > 0 && text.chars().nth(1).is_some(),
        Action::RunProgram { wait, .. } => *wait,
        Action::Repeat { count, actions } => {
            *count != RepeatCount::Times(0) && takes_time(actions)
                // An endless loop inside is reported by itself.
                || *count == RepeatCount::Forever
        }
        Action::IfFocused {
            then, otherwise, ..
        } => takes_time(then) && takes_time(otherwise),
        Action::Stop => true,
        _ => false,
    })
}

/// Whether a text starts like "https:" or "mailto:".
fn has_scheme(url: &str) -> bool {
    url.trim().split_once(':').is_some_and(|(scheme, rest)| {
        !rest.is_empty()
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::ActionKind;
    use crate::model::{Trigger, TriggerMode};
    use deck_core::command::{Command, Invocation};
    use std::sync::Arc;

    fn hold(press: Vec<Action>, release: Vec<Action>) -> Macro {
        Macro {
            trigger: Trigger {
                mode: TriggerMode::Hold { repeat: false },
                ..Trigger::default()
            },
            press,
            release,
            ..Macro::new("test")
        }
    }

    fn found(makro: &Macro) -> Vec<(Option<String>, IssueKind)> {
        validate(makro, None)
            .into_iter()
            .map(|issue| (issue.path.map(|path| path.to_string()), issue.kind))
            .collect()
    }

    fn in_press(action: Action) -> Vec<IssueKind> {
        let mut makro = Macro::new("test");
        makro.press = vec![action];
        found(&makro).into_iter().map(|(_, kind)| kind).collect()
    }

    const DOWN: Action = Action::KeyDown { key: Key::A };
    const UP: Action = Action::KeyUp { key: Key::A };
    const WAIT: Action = Action::Delay {
        ms: 5,
        max_ms: None,
    };

    #[test]
    fn keys_are_balanced_across_phases() {
        assert_eq!(found(&hold(vec![DOWN], vec![UP])), []);
        assert_eq!(
            found(&hold(vec![DOWN, WAIT], vec![WAIT])),
            [(
                Some("press action 1".into()),
                IssueKind::KeyNotReleased(Key::A)
            )]
        );
        assert_eq!(
            found(&hold(vec![WAIT, UP], vec![])),
            [(
                Some("press action 2".into()),
                IssueKind::KeyNotPressed(Key::A)
            )]
        );
        let message = IssueKind::KeyNotReleased(Key::ShiftLeft).to_string();
        assert!(
            message.contains("Shift") && message.contains("never released"),
            "{message}"
        );
        // The release list of a one-shot macro does not run, so it cannot release anything.
        let mut once = hold(vec![DOWN], vec![UP]);
        once.trigger.mode = TriggerMode::default();
        let kinds: Vec<_> = found(&once).into_iter().map(|(_, kind)| kind).collect();
        assert_eq!(
            kinds,
            [IssueKind::UnusedRelease, IssueKind::KeyNotReleased(Key::A)]
        );
    }

    #[test]
    fn branches_are_followed_separately() {
        let branch = |then, otherwise| Action::IfFocused {
            apps: vec!["code".into()],
            then,
            otherwise,
        };
        assert_eq!(
            found(&hold(vec![DOWN, branch(vec![UP], vec![UP])], vec![])),
            []
        );
        assert_eq!(
            found(&hold(vec![DOWN, branch(vec![UP], vec![])], vec![])),
            [(
                Some("press action 1".into()),
                IssueKind::KeyNotReleased(Key::A)
            )]
        );
        assert_eq!(
            found(&hold(vec![branch(vec![], vec![WAIT, DOWN])], vec![])),
            [(
                Some("press action 1, otherwise 2".into()),
                IssueKind::KeyNotReleased(Key::A)
            )]
        );
    }

    #[test]
    fn endless_loops_need_a_wait() {
        let forever = |actions| Action::Repeat {
            count: RepeatCount::Forever,
            actions,
        };
        let tap = ActionKind::KeyTap.template();
        assert_eq!(
            in_press(forever(vec![tap.clone()])),
            [IssueKind::LoopWithoutDelay]
        );
        assert_eq!(in_press(forever(vec![tap.clone(), WAIT])), []);
        assert_eq!(in_press(forever(vec![])), [IssueKind::EmptyRepeat]);
        let sometimes = Action::IfFocused {
            apps: vec!["a".into()],
            then: vec![WAIT],
            otherwise: vec![],
        };
        assert_eq!(
            in_press(forever(vec![sometimes])),
            [IssueKind::LoopWithoutDelay]
        );

        let mut toggle = hold(vec![tap.clone()], vec![]);
        toggle.trigger.mode = TriggerMode::Toggle;
        assert_eq!(found(&toggle), [(None, IssueKind::LoopWithoutDelay)]);

        assert_eq!(
            found(&hold(vec![WAIT], vec![forever(vec![WAIT])])),
            [(Some("release action 1".into()), IssueKind::EndlessRelease)]
        );

        let after = hold(vec![forever(vec![WAIT]), tap.clone(), tap], vec![]);
        assert_eq!(
            found(&after),
            [(Some("press action 2".into()), IssueKind::Unreachable)]
        );
    }

    #[test]
    fn commands_are_looked_up_when_a_registry_is_given() {
        let registry = CommandRegistry::new();
        registry.register(
            Command::new("soundboard.stop", "Stop"),
            Arc::new(|_| Ok(())),
        );
        let mut makro = Macro::new("test");
        makro.press = ["soundboard.stop", "soundboard.stopp"]
            .map(|id| Action::InvokeCommand(Invocation::new(id)))
            .to_vec();
        assert_eq!(validate(&makro, None), []);
        let issues = validate(&makro, Some(&registry));
        assert_eq!(issues.len(), 1);
        assert_eq!(
            issues[0].kind.to_string(),
            "there is no command soundboard.stopp"
        );
        assert_eq!(issues[0].severity(), Severity::Error);
        assert_eq!(issues[0].path, Some(ActionPath::top(Phase::Press, 1)));
    }

    #[test]
    fn incomplete_actions_are_reported() {
        for (kind, missing) in [
            (ActionKind::TypeText, "the text"),
            (ActionKind::SetClipboard, "the text"),
            (ActionKind::InvokeCommand, "the command"),
            (ActionKind::RunProgram, "the program"),
            (ActionKind::OpenUrl, "the link"),
        ] {
            assert_eq!(in_press(kind.template()), [IssueKind::Missing(missing)]);
        }
        let url = |url: &str| in_press(Action::OpenUrl { url: url.into() });
        assert_eq!(
            url("example.com"),
            [IssueKind::BadUrl("example.com".into())]
        );
        assert_eq!(url("https://example.com"), []);
        assert_eq!(url("steam://run/1"), []);
        assert_eq!(
            in_press(Action::Delay {
                ms: 5,
                max_ms: Some(1)
            }),
            [IssueKind::ReversedDelay { min: 5, max: 1 }]
        );
        assert_eq!(
            in_press(Action::MouseMove(MoveTarget::Fraction {
                x: 1.5,
                y: 0.0,
                offset_x: 0,
                offset_y: 0
            })),
            [IssueKind::OutsideDisplay]
        );
        assert_eq!(
            in_press(Action::Scroll {
                dx: f64::NAN,
                dy: 0.0
            }),
            [IssueKind::BadNumber("the distance")]
        );
    }

    #[test]
    fn the_macro_itself_is_checked() {
        let mut makro = Macro::new("test");
        makro.id = "Not A File".into();
        makro.trigger.shortcut = Some("A".parse().unwrap());
        makro.target_apps.deny.push(" ".into());
        let kinds: Vec<_> = found(&makro).into_iter().map(|(_, kind)| kind).collect();
        assert!(matches!(
            kinds[..],
            [
                IssueKind::InvalidId(_),
                IssueKind::NoActions,
                IssueKind::Shortcut(_),
                IssueKind::EmptyAppName
            ]
        ));
    }

    #[test]
    fn nesting_has_a_limit() {
        let mut action = WAIT;
        for _ in 0..MAX_DEPTH + 5 {
            action = Action::Repeat {
                count: RepeatCount::Times(1),
                actions: vec![action],
            };
        }
        assert_eq!(in_press(action), [IssueKind::TooDeep]);
    }
}
