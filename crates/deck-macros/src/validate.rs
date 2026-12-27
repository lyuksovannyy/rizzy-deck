//! Finding mistakes in a macro before it runs.
//!
//! Nothing here stops a macro from running: the engine copes with everything validation complains
//! about. It is for the editor, which shows the issues next to the actions they are about.

use crate::model::{
    Action, ActionPath, Macro, MacroId, MoveTarget, PathSegment, Phase, RepeatCount,
};
use deck_core::command::{CommandId, CommandRegistry};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::platform::Platform;
use deck_core::shortcut::{InvalidGlobalShortcut, Shortcut};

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
    /// The keys that this presses are a shortcut of the user, which never runs by them.
    #[error("{0}")]
    OwnShortcut(ShortcutUse),
}

/// Keys that an action presses and that are a shortcut of this application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutUse {
    /// The keys.
    pub keys: Shortcut,
    /// What the shortcut does.
    pub title: String,
    /// What that leads to.
    pub effect: OwnKeys,
}

/// What becomes of the keys of a [`ShortcutUse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnKeys {
    /// The app in front gets them, and the shortcut does not run.
    Pass,
    /// The desktop keeps them, and the shortcut does not run either.
    Kept,
    /// They are those that start the macro itself. The app in front gets them, and the macro does not
    /// start again.
    TriggerPass,
    /// They are those that start the macro itself, and the desktop keeps them.
    TriggerKept,
    /// They are those that the user holds to keep the macro running, and count as let go then.
    TriggerEndsHold,
    /// The same, and the desktop keeps them.
    TriggerKeptEndsHold,
}

impl std::fmt::Display for ShortcutUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            keys,
            title,
            effect,
        } = self;
        let shown = |keys: Shortcut| keys.display_for(Platform::current());
        let name = shown(*keys);
        match effect {
            OwnKeys::Pass => write!(
                f,
                "{name} is your shortcut for \u{201c}{title}\u{201d}. The app in front gets the key, \
                 but \u{201c}{title}\u{201d} does not run. To run it, add Run command."
            ),
            OwnKeys::Kept => write!(
                f,
                "{name} is your shortcut for \u{201c}{title}\u{201d}, so the desktop keeps it: the \
                 app in front does not get it, and \u{201c}{title}\u{201d} does not run. Choose other \
                 keys for one of them."
            ),
            OwnKeys::TriggerPass => write!(
                f,
                "{name} also starts this macro. The app in front gets the key, and the macro does \
                 not start again."
            ),
            OwnKeys::TriggerKept => {
                write!(
                    f,
                    "{name} also starts this macro, so the desktop keeps it: the app in front does \
                     not get it."
                )?;
                let more = [
                    Modifiers::META,
                    Modifiers::CTRL,
                    Modifiers::ALT,
                    Modifiers::SHIFT,
                ];
                match more.iter().find(|one| !keys.modifiers.contains(**one)) {
                    Some(one) => {
                        let other = Shortcut::new(keys.modifiers | *one, keys.trigger);
                        let other = shown(other);
                        write!(f, " Choose another shortcut, such as {other}.")
                    }
                    None => write!(f, " Choose another shortcut."),
                }
            }
            OwnKeys::TriggerKeptEndsHold => write!(
                f,
                "{name} also starts this macro, so the desktop keeps it: the app in front does not get \
                 it, and holding {name} ends. Use another key for the shortcut."
            ),
            OwnKeys::TriggerEndsHold => write!(
                f,
                "On KDE, holding {name} ends when this macro presses {name}. Use another key for the \
                 shortcut to hold it longer."
            ),
        }
    }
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
            | Self::OutsideDisplay
            | Self::OwnShortcut(_) => Severity::Warning,
        }
    }
}

/// Says which shortcuts of the application some keys belong to, and what becomes of them.
pub type ShortcutsOn<'a> = &'a dyn Fn(Shortcut) -> Vec<ShortcutUse>;

/// Finds mistakes in a macro. With a registry, also commands that do not exist; with `shortcuts`, also
/// keys that are a shortcut of the application.
///
/// The issues of the macro as a whole come first, then those of its actions in order.
pub fn validate(
    makro: &Macro,
    commands: Option<&CommandRegistry>,
    shortcuts: Option<ShortcutsOn<'_>>,
) -> Vec<Issue> {
    let mut validator = Validator {
        commands,
        shortcuts,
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
    shortcuts: Option<ShortcutsOn<'a>>,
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
            Action::KeyDown { key } => {
                self.check_shortcut(Modifiers::NONE, *key, down);
                self.press(Input::Key(*key), down);
            }
            Action::KeyTap { key, modifiers, .. } => self.check_shortcut(*modifiers, *key, down),
            Action::Paste => self.check_shortcut(paste_modifier(), Key::V, down),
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

    /// Points out keys that are a shortcut, with those that earlier actions hold.
    fn check_shortcut(&mut self, modifiers: Modifiers, key: Key, down: &Down) {
        let Some(shortcuts) = self.shortcuts else {
            return;
        };
        let held = down.iter().filter_map(|(input, _)| match input {
            Input::Key(held) if *held != key => held.as_modifier(),
            _ => None,
        });
        let modifiers = held.fold(modifiers, Modifiers::union);
        for mut found in shortcuts(Shortcut::new(modifiers, key)) {
            // The release actions run when nothing is held any more.
            if self.path.phase == Phase::Release {
                match found.effect {
                    OwnKeys::TriggerEndsHold => found.effect = OwnKeys::TriggerPass,
                    OwnKeys::TriggerKeptEndsHold => found.effect = OwnKeys::TriggerKept,
                    _ => {}
                }
            }
            self.report(IssueKind::OwnShortcut(found));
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

/// What [`Action::Paste`] holds.
pub(crate) fn paste_modifier() -> Modifiers {
    match Platform::current() {
        Platform::MacOs => Modifiers::META,
        Platform::Linux | Platform::Windows => Modifiers::CTRL,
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
        validate(makro, None, None)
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
        assert_eq!(validate(&makro, None, None), []);
        let issues = validate(&makro, Some(&registry), None);
        assert_eq!(issues.len(), 1);
        assert_eq!(
            issues[0].kind.to_string(),
            "there is no command soundboard.stopp"
        );
        assert_eq!(issues[0].severity(), Severity::Error);
        assert_eq!(issues[0].path, Some(ActionPath::top(Phase::Press, 1)));
    }

    #[test]
    fn keys_of_our_own_shortcuts_are_pointed_out() {
        let tap = |key, modifiers| Action::KeyTap {
            key,
            modifiers,
            hold_ms: None,
        };
        let shift = Key::ShiftLeft;
        let press = vec![
            tap(Key::F9, Modifiers::NONE),
            Action::KeyDown { key: shift },
            tap(Key::F9, Modifiers::NONE),
            Action::KeyDown { key: Key::F9 },
            Action::KeyUp { key: Key::F9 },
            Action::KeyUp { key: shift },
            tap(Key::F9, Modifiers::SHIFT),
            Action::Paste,
        ];
        let asked = std::cell::RefCell::new(Vec::new());
        let on = |keys: Shortcut| {
            asked.borrow_mut().push(keys.to_string());
            let is_ours = keys == "Shift+F9".parse().unwrap();
            let found = is_ours.then(|| ShortcutUse {
                keys,
                title: "Mute".into(),
                effect: OwnKeys::Pass,
            });
            found.into_iter().collect()
        };
        let makro = hold(press, vec![]);
        let issues = validate(&makro, None, Some(&on));
        let places: Vec<_> = issues.iter().map(|it| it.path.clone().unwrap()).collect();
        let place = |index| ActionPath::top(Phase::Press, index);
        assert_eq!(places, [place(2), place(3), place(6)]);
        assert!(issues.iter().all(|it| it.severity() == Severity::Warning));
        let asked = asked.into_inner();
        assert_eq!(asked[..3], ["F9", "ShiftLeft", "Shift+F9"]);
        assert_eq!(asked.last().unwrap().split('+').next_back(), Some("V"));
    }

    #[test]
    fn the_release_actions_end_no_hold() {
        let press_f13 = || {
            vec![Action::KeyTap {
                key: Key::F13,
                modifiers: Modifiers::NONE,
                hold_ms: None,
            }]
        };
        let makro = hold(press_f13(), press_f13());
        let effects = |effect| {
            let on = |keys| {
                let title = String::new();
                vec![ShortcutUse {
                    keys,
                    title,
                    effect,
                }]
            };
            let issues = validate(&makro, None, Some(&on)).into_iter();
            let effects = issues.filter_map(|issue| match issue.kind {
                IssueKind::OwnShortcut(found) => Some((issue.path?.phase, found.effect)),
                _ => None,
            });
            effects.collect::<Vec<_>>()
        };
        assert_eq!(
            effects(OwnKeys::TriggerEndsHold),
            [
                (Phase::Press, OwnKeys::TriggerEndsHold),
                (Phase::Release, OwnKeys::TriggerPass)
            ]
        );
        assert_eq!(
            effects(OwnKeys::TriggerKeptEndsHold),
            [
                (Phase::Press, OwnKeys::TriggerKeptEndsHold),
                (Phase::Release, OwnKeys::TriggerKept)
            ]
        );
    }

    #[test]
    fn says_what_becomes_of_the_keys() {
        let text = |keys: &str, effect| {
            let keys = keys.parse().unwrap();
            let title = "Mute".into();
            IssueKind::OwnShortcut(ShortcutUse {
                keys,
                title,
                effect,
            })
            .to_string()
        };
        assert_eq!(
            text("F9", OwnKeys::Pass),
            "F9 is your shortcut for “Mute”. The app in front gets the key, but “Mute” does not run. \
             To run it, add Run command."
        );
        assert_eq!(
            text("F9", OwnKeys::Kept),
            "F9 is your shortcut for “Mute”, so the desktop keeps it: the app in front does not get \
             it, and “Mute” does not run. Choose other keys for one of them."
        );
        assert_eq!(
            text("F13", OwnKeys::TriggerPass),
            "F13 also starts this macro. The app in front gets the key, and the macro does not start \
             again."
        );
        let kept = text("F13", OwnKeys::TriggerKept);
        let start = "F13 also starts this macro, so the desktop keeps it: the app in front does not \
                     get it. Choose another shortcut, such as ";
        assert!(kept.starts_with(start), "{kept}");
        if cfg!(target_os = "linux") {
            assert!(kept.ends_with("such as Super+F13."), "{kept}");
        }
        assert_eq!(
            text("F13", OwnKeys::TriggerEndsHold),
            "On KDE, holding F13 ends when this macro presses F13. Use another key for the shortcut \
             to hold it longer."
        );
        assert_eq!(
            text("F13", OwnKeys::TriggerKeptEndsHold),
            "F13 also starts this macro, so the desktop keeps it: the app in front does not get it, \
             and holding F13 ends. Use another key for the shortcut."
        );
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
