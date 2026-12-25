//! A description of every kind of action, enough for a UI to offer them and to build an editor
//! without knowing any of them.
//!
//! An editor lists [`ActionKind::all`], creates [`ActionKind::template`]s, and for the action being
//! edited draws one input per [`FieldInfo`] of its [`ActionInfo`]. It reads and writes the values as
//! JSON with [`Action::field`] and [`Action::with_field`]:
//!
//! ```
//! use deck_macros::ActionKind;
//! use serde_json::json;
//!
//! let action = ActionKind::Delay.template();
//! let action = action.with_field("ms", json!(250)).unwrap();
//! assert_eq!(action.summary(), "Wait 250 ms");
//! assert!(action.with_field("ms", json!("soon")).is_err());
//! ```

use crate::mic::{MicMute, MicRules};
use crate::model::{Action, MoveTarget, RepeatCount};
use deck_core::command::Invocation;
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use serde::Serialize;
use serde_json::Value;

/// The kinds of actions, one per variant of [`Action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)] // Documented on `Action`.
pub enum ActionKind {
    KeyTap,
    KeyDown,
    KeyUp,
    TypeText,
    MouseClick,
    MouseDown,
    MouseUp,
    MouseMove,
    Scroll,
    Delay,
    Repeat,
    IfFocused,
    Stop,
    InvokeCommand,
    MicMute,
    MicRules,
    RunProgram,
    OpenUrl,
    SetClipboard,
    Paste,
    Comment,
}

/// The groups actions are listed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionCategory {
    /// Keys and text.
    Keyboard,
    /// Buttons, pointer and wheel.
    Mouse,
    /// Waiting, repeating, deciding.
    Flow,
    /// Features of the deck.
    Deck,
    /// Programs, links and the clipboard.
    System,
}

impl ActionCategory {
    /// The name for display.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Keyboard => "Keyboard",
            Self::Mouse => "Mouse",
            Self::Flow => "Flow",
            Self::Deck => "Deck",
            Self::System => "System",
        }
    }
}

/// What an action kind is called and what can be set on it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ActionInfo {
    /// The kind.
    pub kind: ActionKind,
    /// Its "type" in JSON.
    pub id: &'static str,
    /// The name for display.
    pub title: &'static str,
    /// One sentence on what it does.
    pub description: &'static str,
    /// The group it is listed in.
    pub category: ActionCategory,
    /// Its settings, in the order to show them.
    pub fields: &'static [FieldInfo],
}

/// One setting of an action.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FieldInfo {
    /// Its key in JSON, for [`Action::field`].
    pub key: &'static str,
    /// The label.
    pub title: &'static str,
    /// Help text; may be empty.
    pub description: &'static str,
    /// What values it takes.
    pub kind: FieldKind,
    /// Whether it can be left out. Setting an optional field to null clears it.
    pub optional: bool,
    /// Show the field only while another field has this value.
    pub only_when: Option<(&'static str, &'static str)>,
}

/// The values a [`FieldInfo`] takes, and so which input to draw. The JSON form is in parentheses.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FieldKind {
    /// A key (the [`Key`] name).
    Key,
    /// Modifiers ("Ctrl+Shift").
    Modifiers,
    /// A mouse button (the [`MouseButton`] name).
    MouseButton,
    /// Text (string).
    Text {
        /// Whether it can have several lines.
        multiline: bool,
    },
    /// A whole number.
    Integer {
        /// The smallest value.
        min: i64,
        /// The largest value.
        max: i64,
        /// What it counts, such as "ms"; may be empty.
        unit: &'static str,
    },
    /// Any number.
    Number {
        /// The smallest value.
        min: f64,
        /// The largest value.
        max: f64,
        /// How much one step changes it.
        step: f64,
    },
    /// On or off (boolean).
    Toggle,
    /// One of a few values.
    Choice {
        /// Each value (string) with its label.
        options: &'static [(&'static str, &'static str)],
    },
    /// How often: a whole number or "forever".
    RepeatCount,
    /// Program arguments, one per entry (list of strings).
    TextList,
    /// App names (list of strings).
    AppList,
    /// Microphone rules such as "discord" and "!all" (list of strings).
    MicRuleList,
    /// The id of a command from the registry (string).
    Command,
    /// Any JSON; the arguments of a command.
    Json,
    /// A program: a path or a name (string).
    Program,
    /// A link (string).
    Url,
    /// Nested actions (list).
    Actions,
}

/// Why [`Action::with_field`] did not change an action.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FieldError {
    /// The action has no such field.
    #[error("{action} has no field {key:?}")]
    Unknown {
        /// The title of the action.
        action: &'static str,
        /// The field that was asked for.
        key: String,
    },
    /// The value does not fit the field.
    #[error("{title}: {reason}")]
    Invalid {
        /// The title of the field.
        title: &'static str,
        /// What is wrong with it.
        reason: String,
    },
}

const fn field(
    key: &'static str,
    title: &'static str,
    description: &'static str,
    kind: FieldKind,
) -> FieldInfo {
    FieldInfo {
        key,
        title,
        description,
        kind,
        optional: false,
        only_when: None,
    }
}

const fn optional(field: FieldInfo) -> FieldInfo {
    FieldInfo {
        optional: true,
        ..field
    }
}

const fn when(field: FieldInfo, key: &'static str, value: &'static str) -> FieldInfo {
    FieldInfo {
        only_when: Some((key, value)),
        ..field
    }
}

const MS: FieldKind = FieldKind::Integer {
    min: 0,
    max: 86_400_000,
    unit: "ms",
};
const PIXELS: FieldKind = FieldKind::Integer {
    min: -100_000,
    max: 100_000,
    unit: "px",
};
const FRACTION: FieldKind = FieldKind::Number {
    min: 0.0,
    max: 1.0,
    step: 0.05,
};
const NOTCHES: FieldKind = FieldKind::Number {
    min: -100.0,
    max: 100.0,
    step: 1.0,
};
const KEY: FieldInfo = field("key", "Key", "", FieldKind::Key);
const BUTTON: FieldInfo = field("button", "Button", "", FieldKind::MouseButton);

/// In the order of [`ActionKind`].
static CATALOG: &[ActionInfo] = &[
    ActionInfo {
        kind: ActionKind::KeyTap,
        id: "key_tap",
        title: "Tap Key",
        description: "Presses and releases a key, with modifiers if you like.",
        category: ActionCategory::Keyboard,
        fields: &[
            KEY,
            optional(field(
                "modifiers",
                "Modifiers",
                "Held while the key is tapped.",
                FieldKind::Modifiers,
            )),
            optional(field(
                "hold_ms",
                "Hold for",
                "How long the key stays down.",
                MS,
            )),
        ],
    },
    ActionInfo {
        kind: ActionKind::KeyDown,
        id: "key_down",
        title: "Press Key",
        description: "Presses a key and keeps it down until it is released or the macro ends.",
        category: ActionCategory::Keyboard,
        fields: &[KEY],
    },
    ActionInfo {
        kind: ActionKind::KeyUp,
        id: "key_up",
        title: "Release Key",
        description: "Releases a key that was pressed.",
        category: ActionCategory::Keyboard,
        fields: &[KEY],
    },
    ActionInfo {
        kind: ActionKind::TypeText,
        id: "type_text",
        title: "Type Text",
        description: "Types text into the focused app.",
        category: ActionCategory::Keyboard,
        fields: &[
            field("text", "Text", "", FieldKind::Text { multiline: true }),
            optional(field(
                "interval_ms",
                "Pause between characters",
                "0 sends the whole text at once.",
                MS,
            )),
        ],
    },
    ActionInfo {
        kind: ActionKind::MouseClick,
        id: "mouse_click",
        title: "Click",
        description: "Clicks a mouse button where the pointer is.",
        category: ActionCategory::Mouse,
        fields: &[
            BUTTON,
            field(
                "count",
                "Clicks",
                "2 is a double click.",
                FieldKind::Integer {
                    min: 1,
                    max: 100,
                    unit: "",
                },
            ),
        ],
    },
    ActionInfo {
        kind: ActionKind::MouseDown,
        id: "mouse_down",
        title: "Press Mouse Button",
        description: "Presses a mouse button and keeps it down until it is released or the macro ends.",
        category: ActionCategory::Mouse,
        fields: &[BUTTON],
    },
    ActionInfo {
        kind: ActionKind::MouseUp,
        id: "mouse_up",
        title: "Release Mouse Button",
        description: "Releases a mouse button that was pressed.",
        category: ActionCategory::Mouse,
        fields: &[BUTTON],
    },
    ActionInfo {
        kind: ActionKind::MouseMove,
        id: "mouse_move",
        title: "Move Pointer",
        description: "Moves the pointer to a place on the display or by a distance.",
        category: ActionCategory::Mouse,
        fields: &[
            field(
                "mode",
                "Position",
                "",
                FieldKind::Choice {
                    options: &[
                        ("absolute", "Pixel on the display"),
                        ("fraction", "Fraction of the display"),
                        ("relative", "Distance from here"),
                    ],
                },
            ),
            when(
                field("x", "X", "From the left edge.", PIXELS),
                "mode",
                "absolute",
            ),
            when(
                field("y", "Y", "From the top edge.", PIXELS),
                "mode",
                "absolute",
            ),
            when(
                field("x", "X", "0 is left, 1 is right.", FRACTION),
                "mode",
                "fraction",
            ),
            when(
                field("y", "Y", "0 is top, 1 is bottom.", FRACTION),
                "mode",
                "fraction",
            ),
            when(
                optional(field("offset_x", "X offset", "Added to X.", PIXELS)),
                "mode",
                "fraction",
            ),
            when(
                optional(field("offset_y", "Y offset", "Added to Y.", PIXELS)),
                "mode",
                "fraction",
            ),
            when(
                field("x", "Right", "Negative is left.", PIXELS),
                "mode",
                "relative",
            ),
            when(
                field("y", "Down", "Negative is up.", PIXELS),
                "mode",
                "relative",
            ),
        ],
    },
    ActionInfo {
        kind: ActionKind::Scroll,
        id: "scroll",
        title: "Scroll",
        description: "Turns the mouse wheel.",
        category: ActionCategory::Mouse,
        fields: &[
            field("dy", "Down", "Notches; negative is up.", NOTCHES),
            field("dx", "Right", "Notches; negative is left.", NOTCHES),
        ],
    },
    ActionInfo {
        kind: ActionKind::Delay,
        id: "delay",
        title: "Wait",
        description: "Waits for a fixed or random time.",
        category: ActionCategory::Flow,
        fields: &[
            field("ms", "Time", "", MS),
            optional(field(
                "max_ms",
                "At most",
                "Set it to wait a random time between the two.",
                MS,
            )),
        ],
    },
    ActionInfo {
        kind: ActionKind::Repeat,
        id: "repeat",
        title: "Repeat",
        description: "Runs actions several times, or until the macro is stopped.",
        category: ActionCategory::Flow,
        fields: &[
            field("count", "Times", "", FieldKind::RepeatCount),
            field("actions", "Actions", "", FieldKind::Actions),
        ],
    },
    ActionInfo {
        kind: ActionKind::IfFocused,
        id: "if_focused",
        title: "If App Is Focused",
        description: "Does one thing in some apps and another thing everywhere else.",
        category: ActionCategory::Flow,
        fields: &[
            field(
                "apps",
                "Apps",
                "Process names; * stands for any text.",
                FieldKind::AppList,
            ),
            field("then", "In these apps", "", FieldKind::Actions),
            field("otherwise", "Everywhere else", "", FieldKind::Actions),
        ],
    },
    ActionInfo {
        kind: ActionKind::Stop,
        id: "stop",
        title: "Stop Macro",
        description: "Ends the macro here, also from inside a repeat.",
        category: ActionCategory::Flow,
        fields: &[],
    },
    ActionInfo {
        kind: ActionKind::InvokeCommand,
        id: "invoke_command",
        title: "Run Command",
        description: "Runs a command of Rizzy Deck, such as playing a sound or switching the scene.",
        category: ActionCategory::Deck,
        fields: &[
            field("command", "Command", "", FieldKind::Command),
            optional(field("args", "Arguments", "", FieldKind::Json)),
        ],
    },
    ActionInfo {
        kind: ActionKind::MicMute,
        id: "mic_mute",
        title: "Mute Microphone",
        description: "Mutes or unmutes the default microphone.",
        category: ActionCategory::Deck,
        fields: &[field(
            "state",
            "Mute",
            "",
            FieldKind::Choice {
                options: &[("on", "Mute"), ("off", "Unmute"), ("toggle", "Toggle")],
            },
        )],
    },
    ActionInfo {
        kind: ActionKind::MicRules,
        id: "mic_rules",
        title: "Set Who Hears the Microphone",
        description: "Chooses which apps get sound from the microphone, and how loud.",
        category: ActionCategory::Deck,
        fields: &[
            field(
                "rules",
                "Apps",
                "\"discord\" hears you, \"!discord\" does not, \"all\" and \"!all\" are everyone else.",
                FieldKind::MicRuleList,
            ),
            field(
                "volume",
                "Volume",
                "1 is unchanged.",
                FieldKind::Number {
                    min: 0.0,
                    max: 2.0,
                    step: 0.05,
                },
            ),
        ],
    },
    ActionInfo {
        kind: ActionKind::RunProgram,
        id: "run_program",
        title: "Run Program",
        description: "Starts a program.",
        category: ActionCategory::System,
        fields: &[
            field(
                "program",
                "Program",
                "A path or a name in PATH.",
                FieldKind::Program,
            ),
            optional(field("args", "Arguments", "", FieldKind::TextList)),
            field("wait", "Wait until it ends", "", FieldKind::Toggle),
        ],
    },
    ActionInfo {
        kind: ActionKind::OpenUrl,
        id: "open_url",
        title: "Open Link",
        description: "Opens a link in the default browser or the app for its scheme.",
        category: ActionCategory::System,
        fields: &[field("url", "Link", "", FieldKind::Url)],
    },
    ActionInfo {
        kind: ActionKind::SetClipboard,
        id: "set_clipboard",
        title: "Copy Text",
        description: "Puts text on the clipboard.",
        category: ActionCategory::System,
        fields: &[field(
            "text",
            "Text",
            "",
            FieldKind::Text { multiline: true },
        )],
    },
    ActionInfo {
        kind: ActionKind::Paste,
        id: "paste",
        title: "Paste",
        description: "Pastes the clipboard into the focused app.",
        category: ActionCategory::System,
        fields: &[],
    },
    ActionInfo {
        kind: ActionKind::Comment,
        id: "comment",
        title: "Comment",
        description: "A note for yourself. Does nothing.",
        category: ActionCategory::Flow,
        fields: &[field(
            "text",
            "Note",
            "",
            FieldKind::Text { multiline: true },
        )],
    },
];

impl ActionKind {
    /// Every kind, in the order to list them.
    pub fn all() -> impl ExactSizeIterator<Item = Self> + Clone {
        CATALOG.iter().map(|info| info.kind)
    }

    /// Its description.
    pub fn info(self) -> &'static ActionInfo {
        // The table is in the order of the enum, which a test checks.
        &CATALOG[self as usize]
    }

    /// A new action of this kind with sensible values.
    ///
    /// Where there is no sensible value the field is empty, which
    /// [validation](crate::validate()) then points out.
    pub fn template(self) -> Action {
        match self {
            Self::KeyTap => Action::KeyTap {
                key: Key::A,
                modifiers: Modifiers::NONE,
                hold_ms: None,
            },
            Self::KeyDown => Action::KeyDown { key: Key::A },
            Self::KeyUp => Action::KeyUp { key: Key::A },
            Self::TypeText => Action::TypeText {
                text: String::new(),
                interval_ms: 0,
            },
            Self::MouseClick => Action::MouseClick {
                button: MouseButton::Left,
                count: 1,
            },
            Self::MouseDown => Action::MouseDown {
                button: MouseButton::Left,
            },
            Self::MouseUp => Action::MouseUp {
                button: MouseButton::Left,
            },
            Self::MouseMove => Action::MouseMove(MoveTarget::Absolute { x: 0, y: 0 }),
            Self::Scroll => Action::Scroll { dx: 0.0, dy: 1.0 },
            Self::Delay => Action::Delay {
                ms: 100,
                max_ms: None,
            },
            Self::Repeat => Action::Repeat {
                count: RepeatCount::Times(2),
                actions: Vec::new(),
            },
            Self::IfFocused => Action::IfFocused {
                apps: Vec::new(),
                then: Vec::new(),
                otherwise: Vec::new(),
            },
            Self::Stop => Action::Stop,
            Self::InvokeCommand => Action::InvokeCommand(Invocation::new("")),
            Self::MicMute => Action::MicMute {
                state: MicMute::default(),
            },
            Self::MicRules => Action::MicRules(MicRules::default()),
            Self::RunProgram => Action::RunProgram {
                program: String::new(),
                args: Vec::new(),
                wait: false,
            },
            Self::OpenUrl => Action::OpenUrl { url: String::new() },
            Self::SetClipboard => Action::SetClipboard {
                text: String::new(),
            },
            Self::Paste => Action::Paste,
            Self::Comment => Action::Comment {
                text: String::new(),
            },
        }
    }
}

impl Action {
    /// Which kind it is.
    pub const fn kind(&self) -> ActionKind {
        match self {
            Self::KeyDown { .. } => ActionKind::KeyDown,
            Self::KeyUp { .. } => ActionKind::KeyUp,
            Self::KeyTap { .. } => ActionKind::KeyTap,
            Self::TypeText { .. } => ActionKind::TypeText,
            Self::MouseDown { .. } => ActionKind::MouseDown,
            Self::MouseUp { .. } => ActionKind::MouseUp,
            Self::MouseClick { .. } => ActionKind::MouseClick,
            Self::MouseMove(_) => ActionKind::MouseMove,
            Self::Scroll { .. } => ActionKind::Scroll,
            Self::Delay { .. } => ActionKind::Delay,
            Self::Repeat { .. } => ActionKind::Repeat,
            Self::IfFocused { .. } => ActionKind::IfFocused,
            Self::InvokeCommand(_) => ActionKind::InvokeCommand,
            Self::RunProgram { .. } => ActionKind::RunProgram,
            Self::OpenUrl { .. } => ActionKind::OpenUrl,
            Self::SetClipboard { .. } => ActionKind::SetClipboard,
            Self::Paste => ActionKind::Paste,
            Self::MicMute { .. } => ActionKind::MicMute,
            Self::MicRules(_) => ActionKind::MicRules,
            Self::Stop => ActionKind::Stop,
            Self::Comment { .. } => ActionKind::Comment,
        }
    }

    /// The fields that apply to it now: those of its kind without the ones whose
    /// [`only_when`](FieldInfo::only_when) does not hold.
    pub fn fields(&self) -> Vec<&'static FieldInfo> {
        let json = self.to_json();
        let applies = |field: &&FieldInfo| {
            field
                .only_when
                .is_none_or(|(key, value)| json.get(key).is_some_and(|v| v == value))
        };
        self.kind().info().fields.iter().filter(applies).collect()
    }

    /// The value of a field as JSON; `None` if it has no such field or the field is not set.
    pub fn field(&self, key: &str) -> Option<Value> {
        self.fields().iter().find(|field| field.key == key)?;
        self.to_json().get(key).cloned()
    }

    /// The same action with one field changed. Null clears an optional field.
    ///
    /// Changing the "mode" of a [mouse move](Action::MouseMove) resets its coordinates, which mean
    /// something else afterwards.
    pub fn with_field(&self, key: &str, value: Value) -> Result<Self, FieldError> {
        let fields = self.fields();
        let Some(field) = fields.iter().find(|field| field.key == key) else {
            return Err(FieldError::Unknown {
                action: self.kind().info().title,
                key: key.to_owned(),
            });
        };
        let invalid = |reason: String| FieldError::Invalid {
            title: field.title,
            reason,
        };
        if let (Action::MouseMove(target), "mode") = (self, key) {
            let new = match value.as_str() {
                Some("absolute") => MoveTarget::Absolute { x: 0, y: 0 },
                Some("fraction") => MoveTarget::Fraction {
                    x: 0.5,
                    y: 0.5,
                    offset_x: 0,
                    offset_y: 0,
                },
                Some("relative") => MoveTarget::Relative { x: 0, y: 0 },
                _ => return Err(invalid(format!("there is no position {value}"))),
            };
            let same = std::mem::discriminant(target) == std::mem::discriminant(&new);
            return Ok(Action::MouseMove(if same { *target } else { new }));
        }
        let mut json = self.to_json();
        // Actions always serialize to objects.
        if let Some(object) = json.as_object_mut() {
            if value.is_null() && field.optional {
                object.remove(key);
            } else {
                object.insert(key.to_owned(), value);
            }
        }
        serde_json::from_value(json).map_err(|error| invalid(error.to_string()))
    }

    fn to_json(&self) -> Value {
        // Cannot fail: the maps have string keys. Numbers that JSON cannot express become null.
        serde_json::to_value(self).unwrap_or_default()
    }

    /// One line for a list of actions, such as "Tap Ctrl+A" or "Wait 250 ms".
    pub fn summary(&self) -> String {
        match self {
            Self::KeyDown { key } => format!("Press {}", key.label()),
            Self::KeyUp { key } => format!("Release {}", key.label()),
            Self::KeyTap { key, modifiers, .. } => format!(
                "Tap {}",
                Shortcut::new(*modifiers, *key).display_for(Platform::current())
            ),
            Self::TypeText { text, .. } => format!("Type {}", quoted(text)),
            Self::MouseDown { button } => format!("Press {}", button_name(*button)),
            Self::MouseUp { button } => format!("Release {}", button_name(*button)),
            Self::MouseClick { button, count } => match count {
                1 => format!("Click {}", button_name(*button)),
                2 => format!("Double-click {}", button_name(*button)),
                count => format!("Click {} {count} times", button_name(*button)),
            },
            Self::MouseMove(target) => match target {
                MoveTarget::Absolute { x, y } => format!("Move pointer to {x}, {y}"),
                MoveTarget::Relative { x, y } => format!("Move pointer by {x}, {y}"),
                MoveTarget::Fraction {
                    x,
                    y,
                    offset_x,
                    offset_y,
                } => {
                    let part = |fraction: f64, offset: i32| match offset {
                        0 => format!("{:.0}%", fraction * 100.0),
                        offset => format!("{:.0}% {offset:+} px", fraction * 100.0),
                    };
                    format!(
                        "Move pointer to {}, {}",
                        part(*x, *offset_x),
                        part(*y, *offset_y)
                    )
                }
            },
            Self::Scroll { dx, dy } => {
                let part = |amount: f64, positive: &str, negative: &str| {
                    (amount != 0.0).then(|| {
                        let direction = if amount > 0.0 { positive } else { negative };
                        format!("{direction} {}", amount.abs())
                    })
                };
                let parts: Vec<_> = [part(*dy, "down", "up"), part(*dx, "right", "left")]
                    .into_iter()
                    .flatten()
                    .collect();
                format!("Scroll {}", parts.join(", ")).trim_end().to_owned()
            }
            Self::Delay { ms, max_ms: None } => format!("Wait {ms} ms"),
            Self::Delay {
                ms,
                max_ms: Some(max),
            } => format!("Wait {ms} to {max} ms"),
            Self::Repeat { count, .. } => match count {
                RepeatCount::Forever => "Repeat until stopped".to_owned(),
                RepeatCount::Times(times) => format!("Repeat {times} times"),
            },
            Self::IfFocused { apps, .. } => format!("If {} is focused", apps.join(" or ")),
            Self::InvokeCommand(invocation) => format!("Run command {}", invocation.command),
            Self::RunProgram { program, args, .. } => {
                let mut words = vec![program.as_str()];
                words.extend(args.iter().map(String::as_str));
                format!("Run {}", words.join(" "))
            }
            Self::OpenUrl { url } => format!("Open {url}"),
            Self::SetClipboard { text } => format!("Copy {}", quoted(text)),
            Self::Paste => "Paste".to_owned(),
            Self::MicMute { state } => match state {
                MicMute::On => "Mute microphone",
                MicMute::Off => "Unmute microphone",
                MicMute::Toggle => "Toggle microphone mute",
            }
            .to_owned(),
            Self::MicRules(rules) => {
                let rules: Vec<_> = rules.rules.iter().map(ToString::to_string).collect();
                format!("Microphone for {}", rules.join(", "))
            }
            Self::Stop => "Stop macro".to_owned(),
            Self::Comment { text } => text.lines().next().unwrap_or_default().to_owned(),
        }
    }
}

fn button_name(button: MouseButton) -> String {
    match button {
        MouseButton::Left => "left button".into(),
        MouseButton::Right => "right button".into(),
        MouseButton::Middle => "middle button".into(),
        MouseButton::Back => "back button".into(),
        MouseButton::Forward => "forward button".into(),
        MouseButton::Other(number) => format!("button {number}"),
    }
}

/// The first line of a text in quotes, shortened.
fn quoted(text: &str) -> String {
    const MAX: usize = 40;
    let line = text.lines().next().unwrap_or_default();
    let short: String = line.chars().take(MAX).collect();
    let more = if short.len() < text.trim_end().len() {
        "…"
    } else {
        ""
    };
    format!("\"{short}{more}\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample(kind: FieldKind) -> Value {
        match kind {
            FieldKind::Key => json!("F13"),
            FieldKind::Modifiers => json!("Ctrl+Shift"),
            FieldKind::MouseButton => json!("Mouse4"),
            FieldKind::Text { .. } | FieldKind::Program | FieldKind::Url => json!("text"),
            FieldKind::Integer { max, .. } => json!(max),
            FieldKind::Number { max, .. } => json!(max),
            FieldKind::Toggle => json!(true),
            FieldKind::Choice { options } => json!(options.last().unwrap().0),
            FieldKind::RepeatCount => json!("forever"),
            FieldKind::TextList | FieldKind::AppList => json!(["one"]),
            FieldKind::MicRuleList => json!(["!discord"]),
            FieldKind::Command => json!("soundboard.stop"),
            FieldKind::Json => json!({ "a": [1] }),
            FieldKind::Actions => json!([{ "type": "stop" }]),
        }
    }

    /// The templates, and the mouse move in all its modes.
    fn templates() -> Vec<Action> {
        let mut all: Vec<_> = ActionKind::all().map(ActionKind::template).collect();
        for mode in ["fraction", "relative"] {
            let moved = ActionKind::MouseMove.template();
            all.push(moved.with_field("mode", json!(mode)).unwrap());
        }
        all
    }

    #[test]
    fn the_table_is_in_the_order_of_the_enum() {
        for (index, info) in CATALOG.iter().enumerate() {
            assert_eq!(info.kind as usize, index);
            assert_eq!(info.kind.info(), info);
            assert_eq!(info.kind.template().kind(), info.kind);
            assert_eq!(json!(info.kind), json!(info.id));
        }
    }

    #[test]
    fn the_fields_describe_the_json_exactly() {
        for action in templates() {
            let fields = action.fields();
            let json = action.to_json();
            for key in json
                .as_object()
                .unwrap()
                .keys()
                .filter(|key| *key != "type")
            {
                assert!(
                    fields.iter().any(|field| field.key == key),
                    "{action:?} {key}"
                );
            }
            for field in fields {
                assert!(
                    field.optional || json.get(field.key).is_some(),
                    "{action:?} {}",
                    field.key
                );
            }
        }
    }

    #[test]
    fn every_field_can_be_set_and_optional_ones_cleared() {
        for action in templates() {
            for field in action.fields() {
                let value = sample(field.kind);
                let changed = action.with_field(field.key, value.clone()).unwrap();
                assert_eq!(
                    changed.field(field.key),
                    Some(value),
                    "{action:?} {}",
                    field.key
                );
                if field.optional {
                    changed.with_field(field.key, Value::Null).unwrap();
                } else {
                    assert!(changed.with_field(field.key, Value::Null).is_err());
                }
            }
        }
    }

    #[test]
    fn bad_edits_are_explained() {
        let tap = ActionKind::KeyTap.template();
        let error = tap.with_field("key", json!("Banana")).unwrap_err();
        assert!(
            error.to_string().starts_with("Key: \"Banana\" is not"),
            "{error}"
        );
        let error = tap.with_field("button", json!("MouseLeft")).unwrap_err();
        assert_eq!(error.to_string(), "Tap Key has no field \"button\"");
        assert_eq!(tap.field("button"), None);
        let moved = ActionKind::MouseMove.template();
        assert!(moved.with_field("offset_x", json!(1)).is_err());
        assert!(moved.with_field("mode", json!("sideways")).is_err());
        let moved = moved.with_field("x", json!(7)).unwrap();
        assert_eq!(moved.with_field("mode", json!("absolute")).unwrap(), moved);
    }

    #[test]
    fn summaries_read_well() {
        let text = |text: &str| Action::TypeText {
            text: text.into(),
            interval_ms: 0,
        };
        assert_eq!(text("hello").summary(), "Type \"hello\"");
        assert_eq!(text("one\ntwo").summary(), "Type \"one…\"");
        assert_eq!(
            Action::Scroll { dx: 0.0, dy: -2.0 }.summary(),
            "Scroll up 2"
        );
        assert_eq!(
            Action::MouseMove(MoveTarget::Fraction {
                x: 0.5,
                y: 1.0,
                offset_x: -5,
                offset_y: 0
            })
            .summary(),
            "Move pointer to 50% -5 px, 100%"
        );
        assert_eq!(
            Action::MicRules(MicRules::parse(["discord", "!all"], 1.0).unwrap()).summary(),
            "Microphone for discord, !all"
        );
        for action in templates() {
            let _ = action.summary();
        }
    }
}
