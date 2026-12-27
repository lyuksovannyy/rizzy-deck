//! What a macro is. Everything here is plain data that serializes to the JSON files of the
//! [library](crate::MacroLibrary).

use crate::apps::AppFilter;
use crate::mic::{MicMute, MicRules};
use deck_core::command::Invocation;
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::Shortcut;
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::fmt;
use std::sync::Arc;

/// The name of a macro in files, hotkey registrations and events. Cheap to clone.
///
/// An id is also a file name, so [`is_valid`](Self::is_valid) limits it to what every file system
/// can store. Ids that came from elsewhere may be invalid; the library refuses to save those.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", from = "String")]
pub struct MacroId(Arc<str>);

impl MacroId {
    /// An id from its text, which is not checked.
    pub fn new(id: impl AsRef<str>) -> Self {
        Self(id.as_ref().into())
    }

    /// A new random id in pushie's form, "macro_4e378f18".
    pub fn random() -> Self {
        Self::new(format!("macro_{:08x}", fastrand::u32(..)))
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the id is 1 to 100 characters of `a-z 0-9 - _` and not a device name on Windows.
    ///
    /// Uppercase is out because macOS and Windows treat "A" and "a" as the same file.
    pub fn is_valid(&self) -> bool {
        let reserved = matches!(self.as_str(), "con" | "prn" | "aux" | "nul")
            || ["com", "lpt"].iter().any(|device| {
                self.0
                    .strip_prefix(device)
                    .is_some_and(|rest| matches!(rest.as_bytes(), [b'0'..=b'9']))
            });
        !reserved
            && (1..=100).contains(&self.0.len())
            && self
                .0
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
    }
}

impl fmt::Display for MacroId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

impl AsRef<str> for MacroId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Lets maps keyed by id be searched with a `&str`.
impl Borrow<str> for MacroId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<&str> for MacroId {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}

impl From<String> for MacroId {
    fn from(id: String) -> Self {
        Self::new(id)
    }
}

impl From<MacroId> for String {
    fn from(id: MacroId) -> Self {
        id.0.as_ref().to_owned()
    }
}

/// A macro: when it runs, where, and what it does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Macro {
    /// Its stable name.
    pub id: MacroId,
    /// What the user calls it.
    pub name: String,
    /// Notes; may be empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Whether its shortcut does anything.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// What starts and stops it.
    #[serde(default)]
    pub trigger: Trigger,
    /// The apps it works in.
    #[serde(default, skip_serializing_if = "AppFilter::is_empty")]
    pub target_apps: AppFilter,
    /// The actions of the press phase.
    #[serde(default)]
    pub press: Vec<Action>,
    /// The actions of the release phase. See [`TriggerMode`] for when there is one.
    #[serde(default)]
    pub release: Vec<Action>,
    /// Where an imported macro came from, with everything its file said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
}

fn enabled() -> bool {
    true
}

impl Macro {
    /// An enabled macro with a random id and no shortcut or actions.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: MacroId::random(),
            name: name.into(),
            description: String::new(),
            enabled: true,
            trigger: Trigger::default(),
            target_apps: AppFilter::default(),
            press: Vec::new(),
            release: Vec::new(),
            origin: None,
        }
    }

    /// The top-level actions of a phase.
    pub fn actions(&self, phase: Phase) -> &[Action] {
        match phase {
            Phase::Press => &self.press,
            Phase::Release => &self.release,
        }
    }

    /// The action at a path, such as one from an event or a validation issue.
    pub fn action_at(&self, path: &ActionPath) -> Option<&Action> {
        let mut list = self.actions(path.phase);
        let mut found = None;
        for segment in &path.segments {
            match segment {
                PathSegment::Index(index) => {
                    let action = list.get(*index)?;
                    found = Some(action);
                    list = match action {
                        Action::Repeat { actions, .. } => actions,
                        _ => &[],
                    };
                }
                PathSegment::Then | PathSegment::Otherwise => {
                    let Some(Action::IfFocused {
                        then, otherwise, ..
                    }) = found
                    else {
                        return None;
                    };
                    found = None;
                    list = if *segment == PathSegment::Then {
                        then
                    } else {
                        otherwise
                    };
                }
            }
        }
        found
    }
}

/// The original of an imported macro.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    /// The program it was made with, such as "pushie".
    pub app: String,
    /// The whole original document. The importer never drops anything silently: what has no
    /// counterpart here can still be read from this.
    pub document: serde_json::Value,
}

/// What starts a macro.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Trigger {
    /// The global shortcut; without one the macro is only run by hand or by a command.
    #[serde(with = "deck_core::shortcut::optional")]
    pub shortcut: Option<Shortcut>,
    /// What pressing and releasing the shortcut do.
    pub mode: TriggerMode,
    /// Whether the focused app receives the shortcut too. The engine does not use this: it is for
    /// whoever registers the shortcut, and not every shortcut backend can choose.
    pub pass_through: bool,
    /// Whether the shortcut also works while more of Ctrl, Shift and Alt are held; see
    /// [`Shortcut::with_more_modifiers`]. For whoever registers the shortcut. Not written while it is
    /// off, as in files from before it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more_modifiers: bool,
}

/// What pressing and releasing the shortcut do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TriggerMode {
    /// A press runs the press actions once. The release of the shortcut and the release actions
    /// play no part.
    Once {
        /// What a press does while the macro still runs.
        #[serde(default)]
        while_running: WhileRunning,
    },
    /// The press actions run on press, the release actions on release. Keys the press actions leave
    /// down stay down until the release.
    Hold {
        /// Whether the press actions start over until the release.
        #[serde(default)]
        repeat: bool,
    },
    /// The first press runs the press actions over and over, the next one ends that and runs the
    /// release actions.
    Toggle,
}

impl Default for TriggerMode {
    fn default() -> Self {
        Self::Once {
            while_running: WhileRunning::default(),
        }
    }
}

impl TriggerMode {
    /// Whether the release actions ever run.
    pub const fn has_release_phase(self) -> bool {
        !matches!(self, Self::Once { .. })
    }

    /// Whether the press actions start over when they are through.
    pub const fn repeats(self) -> bool {
        matches!(self, Self::Hold { repeat: true } | Self::Toggle)
    }
}

/// What a press of a [`TriggerMode::Once`] macro does while it still runs from the last press. Two
/// runs of the same macro never overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhileRunning {
    /// Nothing.
    #[default]
    Ignore,
    /// It ends the run at its next wait and starts another. This is what pushie does.
    Restart,
    /// It ends the run at its next wait.
    Stop,
}

/// The two action lists of a macro.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// [`Macro::press`].
    Press,
    /// [`Macro::release`].
    Release,
}

/// Where an action is in its macro.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ActionPath {
    /// Which list it starts from.
    pub phase: Phase,
    /// The steps down. An index after an index goes into a [`Action::Repeat`].
    pub segments: Vec<PathSegment>,
}

/// One step of an [`ActionPath`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathSegment {
    /// The action at this place of the current list, from 0.
    Index(usize),
    /// Into the `then` list of an [`Action::IfFocused`].
    Then,
    /// Into its `otherwise` list.
    Otherwise,
}

impl ActionPath {
    /// The path of a list itself; push an index to name an action.
    pub const fn root(phase: Phase) -> Self {
        Self {
            phase,
            segments: Vec::new(),
        }
    }

    /// A top-level action.
    pub fn top(phase: Phase, index: usize) -> Self {
        Self {
            phase,
            segments: vec![PathSegment::Index(index)],
        }
    }
}

/// For people, counting from 1: "press action 3, then 1".
impl fmt::Display for ActionPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.phase {
            Phase::Press => "press action",
            Phase::Release => "release action",
        })?;
        let mut separator = " ";
        for segment in &self.segments {
            match segment {
                PathSegment::Index(index) => {
                    write!(f, "{separator}{}", index + 1)?;
                    separator = ".";
                }
                PathSegment::Then => {
                    f.write_str(", then")?;
                    separator = " ";
                }
                PathSegment::Otherwise => {
                    f.write_str(", otherwise")?;
                    separator = " ";
                }
            }
        }
        Ok(())
    }
}

/// How often a [`Action::Repeat`] runs its actions. A number or "forever" in JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "RepeatRepr", try_from = "RepeatRepr")]
pub enum RepeatCount {
    /// This many times.
    Times(u32),
    /// Until the macro is stopped.
    Forever,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RepeatRepr {
    Times(u32),
    Word(String),
}

impl From<RepeatCount> for RepeatRepr {
    fn from(count: RepeatCount) -> Self {
        match count {
            RepeatCount::Times(times) => Self::Times(times),
            RepeatCount::Forever => Self::Word("forever".into()),
        }
    }
}

impl TryFrom<RepeatRepr> for RepeatCount {
    type Error = String;

    fn try_from(repr: RepeatRepr) -> Result<Self, Self::Error> {
        match repr {
            RepeatRepr::Times(times) => Ok(Self::Times(times)),
            RepeatRepr::Word(word) if word == "forever" => Ok(Self::Forever),
            RepeatRepr::Word(word) => Err(format!("{word:?} is neither a number nor \"forever\"")),
        }
    }
}

/// Where [`Action::MouseMove`] puts the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum MoveTarget {
    /// A pixel of the display.
    Absolute {
        /// From the left edge.
        x: i32,
        /// From the top edge.
        y: i32,
    },
    /// A fraction of the display's size plus some pixels, as pushie's xp, yp, x and y.
    Fraction {
        /// 0 is the left edge, 1 the right one.
        x: f64,
        /// 0 is the top edge, 1 the bottom one.
        y: f64,
        /// Added to the horizontal pixel.
        #[serde(default)]
        offset_x: i32,
        /// Added to the vertical pixel.
        #[serde(default)]
        offset_y: i32,
    },
    /// So many pixels from where the pointer is.
    Relative {
        /// To the right.
        x: i32,
        /// Down.
        y: i32,
    },
}

/// One thing a macro does.
///
/// In JSON an action is an object with its [kind](crate::ActionKind) as "type":
/// `{ "type": "key_tap", "key": "A", "modifiers": "Ctrl" }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Presses a key and leaves it down.
    KeyDown {
        /// The key.
        key: Key,
    },
    /// Releases a key.
    KeyUp {
        /// The key.
        key: Key,
    },
    /// Presses and releases a key, with modifiers held around it. Modifiers the macro already holds
    /// are left as they are.
    KeyTap {
        /// The key.
        key: Key,
        /// Held around it.
        #[serde(default, skip_serializing_if = "no_modifiers")]
        modifiers: Modifiers,
        /// How long the key stays down, in milliseconds; [`DEFAULT_TAP_MS`](crate::DEFAULT_TAP_MS)
        /// when missing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold_ms: Option<u64>,
    },
    /// Types text, whatever the keyboard layout.
    TypeText {
        /// The text.
        text: String,
        /// A pause between characters, in milliseconds. 0 sends the text at once.
        #[serde(default, skip_serializing_if = "is_zero")]
        interval_ms: u64,
    },
    /// Presses a mouse button and leaves it down.
    MouseDown {
        /// The button.
        button: MouseButton,
    },
    /// Releases a mouse button.
    MouseUp {
        /// The button.
        button: MouseButton,
    },
    /// Clicks a mouse button.
    MouseClick {
        /// The button.
        button: MouseButton,
        /// 2 is a double click.
        #[serde(default = "one")]
        count: u32,
    },
    /// Moves the pointer.
    MouseMove(MoveTarget),
    /// Turns the wheel, in notches.
    Scroll {
        /// To the right; negative is left.
        #[serde(default)]
        dx: f64,
        /// Down, towards the user; negative is up.
        #[serde(default)]
        dy: f64,
    },
    /// Waits.
    Delay {
        /// How long, in milliseconds.
        ms: u64,
        /// With this, a random time from `ms` to `max_ms`, different every time.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_ms: Option<u64>,
    },
    /// Runs actions several times.
    Repeat {
        /// How often.
        count: RepeatCount,
        /// What.
        #[serde(default)]
        actions: Vec<Action>,
    },
    /// Runs one of two lists, depending on the focused app.
    IfFocused {
        /// Names of apps, see [`FocusedApp::matches`](crate::FocusedApp::matches).
        apps: Vec<String>,
        /// Runs when one of them has the focus.
        #[serde(default)]
        then: Vec<Action>,
        /// Runs when none of them has.
        #[serde(default)]
        otherwise: Vec<Action>,
    },
    /// Invokes a command of the deck: play a sound, switch a scene, open the palette.
    InvokeCommand(Invocation),
    /// Starts a program.
    RunProgram {
        /// A path or a name to look up in `PATH`. No shell is involved.
        program: String,
        /// Its arguments.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        /// Whether to continue only when the program has ended. Stopping the macro ends the wait,
        /// not the program.
        #[serde(default)]
        wait: bool,
    },
    /// Opens a link with the default program for it.
    OpenUrl {
        /// The link, with its scheme.
        url: String,
    },
    /// Puts text on the clipboard.
    SetClipboard {
        /// The text.
        text: String,
    },
    /// Sends the paste shortcut: Cmd+V on macOS, Ctrl+V elsewhere.
    Paste,
    /// Mutes or unmutes the default microphone.
    MicMute {
        /// What to do.
        #[serde(default)]
        state: MicMute,
    },
    /// Chooses which apps hear the microphone.
    MicRules(MicRules),
    /// Ends the press phase as if the shortcut was released or toggled off, or ends the release
    /// phase. In a [hold](TriggerMode::Hold) macro the release actions still wait for the release.
    Stop,
    /// A note. Does nothing.
    Comment {
        /// The note.
        #[serde(default)]
        text: String,
    },
}

fn no_modifiers(modifiers: &Modifiers) -> bool {
    modifiers.is_empty()
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

fn one() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_macro_file_can_leave_out_almost_everything() {
        let minimal: Macro = serde_json::from_value(json!({ "id": "a", "name": "A" })).unwrap();
        assert!(minimal.enabled);
        assert_eq!(minimal.trigger, Trigger::default());
        assert!(minimal.target_apps.permits(None));
        assert_eq!(minimal.origin, None);
    }

    #[test]
    fn the_file_format_is_stable() {
        let json = json!({
            "id": "a",
            "name": "A",
            "enabled": false,
            "trigger": {
                "shortcut": "Ctrl+F13",
                "mode": { "type": "hold", "repeat": true },
                "pass_through": true
            },
            "target_apps": { "allow": ["game"], "deny": ["firefox"] },
            "press": [
                { "type": "key_tap", "key": "A", "modifiers": "Ctrl+Shift", "hold_ms": 5 },
                { "type": "mouse_move", "mode": "fraction", "x": 0.5, "y": 0.25, "offset_x": -3, "offset_y": 0 },
                { "type": "repeat", "count": "forever", "actions": [
                    { "type": "repeat", "count": 3, "actions": [{ "type": "stop" }] }
                ] },
                { "type": "if_focused", "apps": ["code"], "then": [{ "type": "paste" }], "otherwise": [] },
                { "type": "invoke_command", "command": "soundboard.play", "args": { "sound": 7 } },
                { "type": "mic_rules", "rules": ["discord", "!all"], "volume": 1.0 },
                { "type": "delay", "ms": 10, "max_ms": 20 }
            ],
            "release": [{ "type": "mic_mute", "state": "on" }]
        });
        let parsed: Macro = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(parsed.trigger.mode, TriggerMode::Hold { repeat: true });
        assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
    }

    #[test]
    fn more_modifiers_are_off_in_old_files_and_only_written_when_on() {
        let old = json!({ "id": "a", "name": "A", "trigger": { "shortcut": "F13" } });
        let mut makro: Macro = serde_json::from_value(old).unwrap();
        assert!(!makro.trigger.more_modifiers);
        let stored = serde_json::to_value(&makro).unwrap();
        assert_eq!(stored["trigger"].get("more_modifiers"), None);
        makro.trigger.more_modifiers = true;
        let stored = serde_json::to_value(&makro).unwrap();
        assert_eq!(stored["trigger"]["more_modifiers"], true);
        assert_eq!(serde_json::from_value::<Macro>(stored).unwrap(), makro);
    }

    #[test]
    fn commands_with_their_former_id_are_stored_with_the_new_one() {
        let nested = |command: &str| {
            json!({ "id": "a", "name": "A", "press": [{ "type": "repeat", "count": 2, "actions": [
                { "type": "invoke_command", "command": command, "args": "Air horn" }
            ] }] })
        };
        let old: Macro = serde_json::from_value(nested("soundpad.play")).unwrap();
        let new: Macro = serde_json::from_value(nested("soundboard.play")).unwrap();
        assert_eq!(old, new);
        let stored = serde_json::to_value(&old).unwrap();
        let action = &stored["press"][0]["actions"][0];
        assert_eq!(action["command"], "soundboard.play");
        assert_eq!(action["args"], "Air horn");
    }

    #[test]
    fn paths_find_nested_actions() {
        let mut a = Macro::new("a");
        a.press = vec![
            Action::Paste,
            Action::Repeat {
                count: RepeatCount::Times(2),
                actions: vec![Action::IfFocused {
                    apps: vec![],
                    then: vec![],
                    otherwise: vec![Action::Paste, Action::Stop],
                }],
            },
        ];
        let mut path = ActionPath::top(Phase::Press, 1);
        path.segments.extend([
            PathSegment::Index(0),
            PathSegment::Otherwise,
            PathSegment::Index(1),
        ]);
        assert_eq!(a.action_at(&path), Some(&Action::Stop));
        assert_eq!(path.to_string(), "press action 2.1, otherwise 2");
        path.segments[2] = PathSegment::Then;
        assert_eq!(a.action_at(&path), None);
        assert_eq!(a.action_at(&ActionPath::top(Phase::Release, 0)), None);
        assert_eq!(a.action_at(&ActionPath::root(Phase::Press)), None);
    }

    #[test]
    fn ids_are_file_names_everywhere() {
        assert!(MacroId::random().is_valid());
        for id in ["macro_4e378f18", "a", "com", "com10"] {
            assert!(MacroId::new(id).is_valid(), "{id}");
        }
        for id in ["", "../x", "A", "a.b", "con", "com1", "ä", &"a".repeat(101)] {
            assert!(!MacroId::new(id).is_valid(), "{id}");
        }
    }

    #[test]
    fn repeat_counts_reject_other_words() {
        assert!(serde_json::from_value::<RepeatCount>(json!("never")).is_err());
        assert!(serde_json::from_value::<RepeatCount>(json!(-1)).is_err());
    }
}
