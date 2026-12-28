//! Importing macros of [pushie](https://github.com/lyuksovannyy/pushie), the predecessor of this
//! crate.
//!
//! The import loses nothing. What a macro does is translated to the model of this crate, and the
//! whole YAML document is kept in [`Macro::origin`]. Whatever could not be translated exactly is
//! also listed in [`Imported::notes`] for the user.
//!
//! How the parts correspond:
//!
//! | pushie | here |
//! |---|---|
//! | `work_only_pressed` | [`TriggerMode::Hold`], repeating with `loop_while_held` |
//! | not `work_only_pressed` | [`TriggerMode::Once`] with [`WhileRunning::Restart`] |
//! | `evdev_hotkey` or `xdg_hotkey`, by `bind_method` | [`Trigger::shortcut`] |
//! | `evdev_pass_through` | [`Trigger::pass_through`] |
//! | `target_apps` | [`AppFilter::allow`] |
//! | `key_press`, `key_release`, `key_tap` | [`Action::KeyDown`], [`Action::KeyUp`], [`Action::KeyTap`] |
//! | `mouse_press`, `mouse_release`, `mouse_click` | [`Action::MouseDown`], [`Action::MouseUp`], [`Action::MouseClick`]; the wheel buttons 4 to 7 become [`Action::Scroll`] |
//! | `mouse_move` | [`Action::MouseMove`]; `xp`, `yp` with [`MoveTarget::Fraction`] |
//! | `delay`, `mic_toggle`, `mic_rules` | [`Action::Delay`], [`Action::MicMute`], [`Action::MicRules`] |
//! | anything else | [`Action::Comment`] with the original |
//!
//! Two things behave a little differently on purpose. A one-shot macro that leaves a key down
//! releases it when it ends, not when it is started the next time. And a capital letter as a key
//! means the key alone, while xdotool also pressed Shift. For symbols such as "plus" Shift is
//! pressed here too, with the key that has the symbol on a US keyboard.

use crate::apps::AppFilter;
use crate::mic::{MicMute, MicRule, MicRules};
use crate::model::{
    Action, ActionPath, Macro, MacroId, MoveTarget, Origin, Phase, Trigger, TriggerMode,
    WhileRunning,
};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::shortcut::Shortcut;
use serde_json::{Map, Value};
use std::io;
use std::path::{Path, PathBuf};

/// An imported macro.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    /// The macro.
    pub makro: Macro,
    /// What the user should know about the translation. Empty when it is exact.
    pub notes: Vec<String>,
}

/// A file of a directory and what came of it.
#[derive(Debug)]
pub struct ImportedFile {
    /// The file.
    pub path: PathBuf,
    /// Its macro.
    pub result: Result<Imported, PushieError>,
}

/// Why a file was not imported.
#[derive(Debug, thiserror::Error)]
pub enum PushieError {
    /// The file could not be read.
    #[error("could not read {}: {source}", path.display())]
    Read {
        /// The file or directory.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// It is not YAML.
    #[error("not valid YAML: {0}")]
    Yaml(String),
    /// It is YAML, but not a macro.
    #[error("the file does not contain a macro")]
    NotAMacro,
}

/// Where pushie keeps its macros: `~/.config/pushie`, or `~/.pushie` on systems without `~/.config`.
/// `None` when there is no such directory.
pub fn default_dir() -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    [home.join(".config/pushie"), home.join(".pushie")]
        .into_iter()
        .find(|dir| dir.is_dir())
}

/// Imports every macro file of a directory, in the order of their names, with the result for each.
pub fn import_dir(dir: impl AsRef<Path>) -> Result<Vec<ImportedFile>, PushieError> {
    let dir = dir.as_ref();
    let read_error = |source| PushieError::Read {
        path: dir.to_owned(),
        source,
    };
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(read_error)? {
        let path = entry.map_err(read_error)?.path();
        // pushie ignores "macros.yaml", a leftover of its first version, too.
        if path
            .extension()
            .is_some_and(|extension| extension == "yaml")
            && path.file_name().is_some_and(|name| name != "macros.yaml")
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files
        .into_iter()
        .map(|path| {
            let result = import_file(&path);
            ImportedFile { path, result }
        })
        .collect())
}

/// Imports one macro file. If it has no id that can be used here, the macro gets one made from that
/// id and the file's name, the same with every import.
pub fn import_file(path: impl AsRef<Path>) -> Result<Imported, PushieError> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path).map_err(|source| PushieError::Read {
        path: path.to_owned(),
        source,
    })?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    import(&text, &name)
}

/// Imports a macro from the text of its file. If it has no id that can be used here, the macro gets
/// one made from the text.
pub fn import_str(yaml: &str) -> Result<Imported, PushieError> {
    import(yaml, yaml)
}

/// `identity` tells macros without a usable id apart.
fn import(yaml: &str, identity: &str) -> Result<Imported, PushieError> {
    // PyYAML writes the keys "y" and "n" without quotes, which are booleans to other parsers.
    let options = serde_saphyr::options! { strict_booleans: true };
    let document: Value = serde_saphyr::from_str_with_options(yaml, options)
        .map_err(|error| PushieError::Yaml(error.without_snippet().to_string()))?;
    match &document {
        Value::Object(fields) => {
            let mut importer = Importer {
                identity,
                notes: Vec::new(),
            };
            let mut makro = importer.convert(fields);
            makro.origin = Some(Origin {
                app: "pushie".into(),
                document,
            });
            Ok(Imported {
                makro,
                notes: importer.notes,
            })
        }
        _ => Err(PushieError::NotAMacro),
    }
}

struct Importer<'a> {
    identity: &'a str,
    notes: Vec<String>,
}

impl Importer<'_> {
    fn convert(&mut self, fields: &Map<String, Value>) -> Macro {
        let name = text(fields, "name").unwrap_or_else(|| "Unnamed Macro".into());
        let once = !flag(fields, "work_only_pressed", true);
        let mode = if once {
            TriggerMode::Once {
                while_running: WhileRunning::Restart,
            }
        } else {
            TriggerMode::Hold {
                repeat: flag(fields, "loop_while_held", false),
            }
        };
        let press = fields.get("press_actions").or(fields.get("actions"));
        Macro {
            id: self.id(fields),
            name,
            description: text(fields, "description").unwrap_or_default(),
            enabled: flag(fields, "active", true),
            trigger: Trigger {
                shortcut: self.shortcut(fields),
                mode,
                pass_through: flag(fields, "evdev_pass_through", false),
                more_modifiers: false,
            },
            target_apps: AppFilter {
                allow: texts(fields.get("target_apps")),
                deny: Vec::new(),
            },
            press: self.actions(press, Phase::Press),
            release: self.actions(fields.get("release_actions"), Phase::Release),
            origin: None,
        }
    }

    fn id(&mut self, fields: &Map<String, Value>) -> MacroId {
        let original = text(fields, "id").unwrap_or_default();
        let id = MacroId::new(original.to_lowercase());
        if id.is_valid() {
            return id;
        }
        // Not random, so that a second import finds the first one.
        let id = MacroId::new(format!(
            "pushie_{:016x}",
            stable_hash(&[&original, self.identity])
        ));
        self.notes.push(format!(
            "the id {original:?} cannot be used; it is now {id}"
        ));
        id
    }

    fn shortcut(&mut self, fields: &Map<String, Value>) -> Option<Shortcut> {
        let evdev = text(fields, "bind_method").is_some_and(|method| method == "evdev");
        // Before pushie had two methods there was one "hotkey".
        let of = |key: &str, in_use: bool| {
            text(fields, key)
                .or_else(|| text(fields, "hotkey").filter(|_| in_use))
                .unwrap_or_default()
        };
        let (evdev_text, xdg_text) = (of("evdev_hotkey", evdev), of("xdg_hotkey", !evdev));
        let (evdev_parsed, xdg_parsed) = (parse_evdev(&evdev_text), parse_xdg(&xdg_text));
        let (used, parsed, unused, other) = if evdev {
            (evdev_text, evdev_parsed, xdg_text, xdg_parsed)
        } else {
            (xdg_text, xdg_parsed, evdev_text, evdev_parsed)
        };
        if parsed.is_none() && !used.is_empty() {
            self.notes.push(format!(
                "the hotkey {used:?} is not known here; set it again"
            ));
        }
        if !unused.is_empty() && (other.is_none() || other != parsed) {
            self.notes.push(format!(
                "the hotkey {unused:?} of the binding method that was not in use was left out"
            ));
        }
        parsed
    }

    fn actions(&mut self, list: Option<&Value>, phase: Phase) -> Vec<Action> {
        let mut actions = Vec::new();
        for item in list.and_then(Value::as_array).into_iter().flatten() {
            let before = actions.len();
            let kind = item.get("type").and_then(Value::as_str);
            let empty = Map::new();
            let properties = item
                .get("properties")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            let result = match kind {
                Some(kind) => convert_action(kind, properties, &mut actions),
                None => Err("it has no type".into()),
            };
            let note = match result {
                Ok(note) => note,
                Err(reason) => {
                    actions.truncate(before);
                    actions.push(Action::Comment {
                        text: format!("Not imported from pushie: {item}"),
                    });
                    Some(format!("{reason}, so it became a comment"))
                }
            };
            if let Some(note) = note {
                let path = ActionPath::top(phase, before);
                self.notes.push(format!("{path}: {note}"));
            }
        }
        actions
    }
}

/// FNV-1a. The hashers of the standard library may give other results in another version of it.
fn stable_hash(parts: &[&str]) -> u64 {
    // 0xff is not in any text, so it keeps the parts apart.
    let bytes = parts.iter().flat_map(|part| part.bytes().chain([0xff]));
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Appends the counterpart of an action. Returns a note about differences, or why there is none.
fn convert_action(
    kind: &str,
    properties: &Map<String, Value>,
    actions: &mut Vec<Action>,
) -> Result<Option<String>, String> {
    let mut note = None;
    match kind {
        "key_press" | "key_release" | "key_tap" => {
            let name = text(properties, "key").unwrap_or_default();
            let keys = parse_chord(&name)
                .ok_or_else(|| format!("{name:?} is not the name of a key here"))?;
            let capital = name
                .rsplit('+')
                .next()
                .is_some_and(|key| matches!(key.trim().as_bytes(), [b'A'..=b'Z']));
            if capital && kind != "key_release" {
                note = Some(format!(
                    "pushie pressed Shift for the capital {name:?}; it is only the key now"
                ));
            }
            if name.split('+').any(|key| is_numpad_function(key.trim())) {
                note = Some(format!(
                    "{name:?} is a key of the number pad, which only does this while NumLock is off"
                ));
            }
            match kind {
                "key_press" => actions.extend(keys.iter().map(|key| Action::KeyDown { key: *key })),
                "key_release" => actions.extend(keys.iter().map(|key| Action::KeyUp { key: *key })),
                _ => tap(&keys, actions),
            }
        }
        "mouse_press" | "mouse_release" | "mouse_click" => {
            let number = number(properties, "button").unwrap_or(1.0);
            let wheel = match number {
                4.0 => Some((0.0, -1.0)),
                5.0 => Some((0.0, 1.0)),
                6.0 => Some((-1.0, 0.0)),
                7.0 => Some((1.0, 0.0)),
                _ => None,
            };
            if let Some((dx, dy)) = wheel {
                // The wheel moves when its "button" goes down; the release does nothing.
                if kind != "mouse_release" {
                    actions.push(Action::Scroll { dx, dy });
                }
                return Ok(None);
            }
            let button = (number.fract() == 0.0 && (1.0..=255.0).contains(&number))
                .then(|| MouseButton::from_x11(number as u8))
                .flatten()
                .ok_or_else(|| format!("there is no mouse button {number}"))?;
            actions.push(match kind {
                "mouse_press" => Action::MouseDown { button },
                "mouse_release" => Action::MouseUp { button },
                _ => Action::MouseClick { button, count: 1 },
            });
        }
        "mouse_move" => {
            let fraction = |key| number(properties, key).unwrap_or(0.0);
            let pixels = |key| number(properties, key).unwrap_or(0.0) as i32;
            let (x, y) = (pixels("x"), pixels("y"));
            let (xp, yp) = (fraction("xp"), fraction("yp"));
            actions.push(Action::MouseMove(if xp == 0.0 && yp == 0.0 {
                MoveTarget::Absolute { x, y }
            } else {
                MoveTarget::Fraction {
                    x: xp,
                    y: yp,
                    offset_x: x,
                    offset_y: y,
                }
            }));
        }
        "delay" => actions.push(Action::Delay {
            // `as` turns a negative number into 0.
            ms: number(properties, "milliseconds").unwrap_or(0.0).round() as u64,
            max_ms: None,
        }),
        "mic_toggle" => actions.push(Action::MicMute {
            state: if flag(properties, "unmute", true) {
                MicMute::Off
            } else {
                MicMute::On
            },
        }),
        "mic_rules" => {
            let mut rules = Vec::new();
            for rule in texts(properties.get("rules")) {
                match rule.parse::<MicRule>() {
                    Ok(rule) => rules.push(rule),
                    Err(error) => note = Some(format!("a microphone rule was left out: {error}")),
                }
            }
            let volume = match properties.get("volume") {
                None => 1.0,
                Some(volume) => match scalar(volume).as_deref().and_then(parse_volume) {
                    Some(volume) => volume,
                    None => {
                        note = Some(format!(
                            "the microphone volume {volume} is not a fixed volume; it is 1 now"
                        ));
                        1.0
                    }
                },
            };
            actions.push(Action::MicRules(MicRules { rules, volume }));
        }
        other => return Err(format!("the action type {other:?} is unknown")),
    }
    Ok(note)
}

/// A tap of the last key while the others are held.
fn tap(keys: &[Key], actions: &mut Vec<Action>) {
    let Some((key, held)) = keys.split_last() else {
        return;
    };
    let modifiers: Modifiers = held.iter().copied().collect();
    // Only left modifiers fit in a tap action.
    if held.iter().all(|key| modifiers.keys().any(|m| m == *key)) {
        actions.push(Action::KeyTap {
            key: *key,
            modifiers,
            hold_ms: None,
        });
        return;
    }
    actions.extend(held.iter().map(|key| Action::KeyDown { key: *key }));
    actions.push(Action::KeyTap {
        key: *key,
        modifiers: Modifiers::NONE,
        hold_ms: None,
    });
    actions.extend(held.iter().rev().map(|key| Action::KeyUp { key: *key }));
}

/// Kernel names (`KEY_*` without the prefix) that [`Key`] does not parse, or parses differently.
const EVDEV_NAMES: &[(&str, Key)] = &[
    ("leftctrl", Key::ControlLeft),
    ("rightctrl", Key::ControlRight),
    ("leftshift", Key::ShiftLeft),
    ("rightshift", Key::ShiftRight),
    ("leftalt", Key::AltLeft),
    ("rightalt", Key::AltRight),
    ("leftmeta", Key::MetaLeft),
    ("rightmeta", Key::MetaRight),
    ("compose", Key::Menu),
    ("leftbrace", Key::BracketLeft),
    ("rightbrace", Key::BracketRight),
    ("102nd", Key::IntlBackslash),
    ("ro", Key::IntlRo),
    ("yen", Key::IntlYen),
    ("hangeul", Key::Lang1),
    ("hanguel", Key::Lang1),
    ("hanja", Key::Lang2),
    ("kp0", Key::Numpad0),
    ("kp1", Key::Numpad1),
    ("kp2", Key::Numpad2),
    ("kp3", Key::Numpad3),
    ("kp4", Key::Numpad4),
    ("kp5", Key::Numpad5),
    ("kp6", Key::Numpad6),
    ("kp7", Key::Numpad7),
    ("kp8", Key::Numpad8),
    ("kp9", Key::Numpad9),
    ("kpplus", Key::NumpadAdd),
    ("kpminus", Key::NumpadSubtract),
    ("kpasterisk", Key::NumpadMultiply),
    ("kpslash", Key::NumpadDivide),
    ("kpdot", Key::NumpadDecimal),
    ("kpenter", Key::NumpadEnter),
    ("kpequal", Key::NumpadEqual),
    ("kpcomma", Key::NumpadComma),
    ("nextsong", Key::MediaNext),
    ("previoussong", Key::MediaPrevious),
    ("stopcd", Key::MediaStop),
    ("rewind", Key::MediaRewind),
    ("fastforward", Key::MediaFastForward),
    ("back", Key::BrowserBack),
    ("forward", Key::BrowserForward),
    ("refresh", Key::BrowserRefresh),
    ("search", Key::BrowserSearch),
    ("homepage", Key::BrowserHome),
    ("mail", Key::LaunchMail),
    ("media", Key::LaunchMedia),
    ("calc", Key::LaunchCalculator),
];

fn evdev_key(name: &str) -> Option<Key> {
    let name = name.to_lowercase();
    EVDEV_NAMES
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, key)| *key)
        .or_else(|| name.parse().ok())
}

/// A key of an action, which pushie passed to xdotool: a keysym name, but people also typed the
/// names pushie's hotkey dialog shows, such as "leftctrl".
fn action_key(name: &str) -> Option<Key> {
    Key::from_portal_name(name)
        .or_else(|| name.parse().ok())
        .or_else(|| evdev_key(name))
}

/// Whether a keysym is what a key of the number pad does without NumLock, such as "KP_Home".
fn is_numpad_function(name: &str) -> bool {
    let function = name.strip_prefix("KP_").unwrap_or_default();
    let functions = [
        "Home",
        "Left",
        "Up",
        "Right",
        "Down",
        "Page_Up",
        "Prior",
        "Page_Down",
        "Next",
        "End",
        "Begin",
        "Insert",
        "Delete",
    ];
    functions.contains(&function)
}

/// Keysyms that take Shift, for which xdotool pressed it, with their key on a US keyboard.
const SHIFTED_KEYSYMS: &[(&str, Key)] = &[
    ("exclam", Key::Digit1),
    ("at", Key::Digit2),
    ("numbersign", Key::Digit3),
    ("dollar", Key::Digit4),
    ("percent", Key::Digit5),
    ("asciicircum", Key::Digit6),
    ("ampersand", Key::Digit7),
    ("asterisk", Key::Digit8),
    ("parenleft", Key::Digit9),
    ("parenright", Key::Digit0),
    ("underscore", Key::Minus),
    ("plus", Key::Equal),
    ("braceleft", Key::BracketLeft),
    ("braceright", Key::BracketRight),
    ("bar", Key::Backslash),
    ("colon", Key::Semicolon),
    ("quotedbl", Key::Quote),
    ("asciitilde", Key::Backquote),
    ("less", Key::Comma),
    ("greater", Key::Period),
    ("question", Key::Slash),
    ("iso_left_tab", Key::Tab),
];

/// "ctrl+shift+t", as xdotool takes it. "plus" is Shift and the key.
fn parse_chord(text: &str) -> Option<Vec<Key>> {
    let mut keys = Vec::new();
    for name in text.split('+').map(str::trim) {
        let shifted = SHIFTED_KEYSYMS
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name));
        if let Some((_, key)) = shifted {
            let has_shift = |key: &Key| key.as_modifier() == Some(Modifiers::SHIFT);
            if !keys.iter().any(has_shift) {
                keys.push(Key::ShiftLeft);
            }
            keys.push(*key);
        } else {
            keys.push(action_key(name)?);
        }
    }
    Some(keys)
}

/// A hotkey of the evdev method: names of keys that are down together, in any order.
fn parse_evdev(text: &str) -> Option<Shortcut> {
    let keys: Vec<Key> = text
        .split(|c: char| c.is_whitespace() || matches!(c, '+' | '-'))
        .map(|part| part.to_lowercase().replace("key_", ""))
        .filter(|part| !part.is_empty())
        .map(|part| evdev_key(&part))
        .collect::<Option<_>>()?;
    let mut triggers = keys.iter().filter(|key| key.as_modifier().is_none());
    // A hotkey of modifiers only is triggered by the last of them.
    let trigger = *triggers.next().or(keys.last())?;
    if triggers.next().is_some() {
        return None;
    }
    let modifiers = keys.iter().copied().filter(|key| *key != trigger);
    Some(Shortcut::new(modifiers.collect(), trigger))
}

/// A hotkey of the portal method: the description the desktop gave, for people to read.
fn parse_xdg(text: &str) -> Option<Shortcut> {
    let text = text.trim();
    // GNOME says "Press <Control>a".
    let text = text.strip_prefix("Press ").unwrap_or(text);
    let text = &text.replace('<', "").replace('>', "+");
    if let Ok(shortcut) = text.parse() {
        return Some(shortcut);
    }
    if let Some(shortcut) = Shortcut::from_portal_accelerator(text) {
        return Some(shortcut);
    }
    // KDE has words for the keysyms that the Linux keyboard map puts on F13 to F18 and F20 to F23, see
    // `Key::to_linux_keysym`.
    let (modifiers, name) = match text.rsplit_once('+') {
        Some((modifiers, name)) => (Some(modifiers), name.trim()),
        None => (None, text.as_str()),
    };
    let key = match name {
        "Tools" => Key::F13,
        "Launch (5)" => Key::F14,
        "Launch (6)" => Key::F15,
        "Launch (7)" => Key::F16,
        "Launch (8)" => Key::F17,
        "Launch (9)" => Key::F18,
        "Microphone Mute" => Key::F20,
        "Touchpad Toggle" => Key::F21,
        "Touchpad On" => Key::F22,
        "Touchpad Off" => Key::F23,
        _ => return None,
    };
    match modifiers {
        Some(modifiers) => format!("{modifiers}+{key}").parse().ok(),
        None => Some(Shortcut::new(Modifiers::NONE, key)),
    }
}

/// A volume as `pactl` takes it, as a linear factor: "0.8", "80%", "0dB" or "65536". With a sign in
/// front, as in "+5%" or "-6dB", it is relative to the current one and not a volume.
fn parse_volume(text: &str) -> Option<f64> {
    // Percentages and integers are on PulseAudio's cubic scale.
    let cubic = |volume: f64| volume * volume * volume;
    let text = text.trim();
    if text.starts_with(['+', '-']) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let volume = if let Some(db) = lower.strip_suffix("db") {
        10f64.powf(db.trim().parse::<f64>().ok()? / 20.0)
    } else if let Some(percent) = text.strip_suffix('%') {
        cubic(percent.trim().parse::<f64>().ok()? / 100.0)
    } else if text.contains('.') {
        text.parse().ok()?
    } else {
        cubic(f64::from(text.parse::<u32>().ok()?) / 65536.0)
    };
    volume.is_finite().then_some(volume)
}

/// A string, or a number or boolean that was meant as one: YAML reads the key 5 as a number.
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        _ => None,
    }
}

/// A text that is there and not empty.
fn text(fields: &Map<String, Value>, key: &str) -> Option<String> {
    scalar(fields.get(key)?).filter(|text| !text.trim().is_empty())
}

fn texts(list: Option<&Value>) -> Vec<String> {
    let list = list.and_then(Value::as_array).into_iter().flatten();
    list.filter_map(scalar)
        .filter(|text| !text.trim().is_empty())
        .collect()
}

fn flag(fields: &Map<String, Value>, key: &str, default: bool) -> bool {
    match fields.get(key) {
        Some(Value::Bool(value)) => *value,
        // The other booleans PyYAML knows, for files written by hand.
        Some(Value::String(word)) => match word.to_ascii_lowercase().as_str() {
            "yes" | "on" => true,
            "no" | "off" => false,
            _ => default,
        },
        _ => default,
    }
}

fn number(fields: &Map<String, Value>, key: &str) -> Option<f64> {
    match fields.get(key)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate;
    use serde_json::json;

    fn fixture(id: &str) -> Imported {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/pushie")
            .join(format!("macro_{id}.yaml"));
        import_file(path).unwrap()
    }

    fn key(name: &str) -> Shortcut {
        name.parse().unwrap()
    }

    fn rules(rules: &[&str]) -> Action {
        Action::MicRules(MicRules::parse(rules, 1.0).unwrap())
    }

    fn mute(state: MicMute) -> Action {
        Action::MicMute { state }
    }

    #[test]
    fn the_key_remap_is_imported() {
        let Imported { makro, notes } = fixture("4e378f18");
        assert_eq!(makro.id.as_str(), "macro_4e378f18");
        assert_eq!(makro.name, "ARC -> Emote Loudness");
        assert!(makro.enabled);
        assert_eq!(
            makro.trigger,
            Trigger {
                shortcut: Some(key("F16")),
                mode: TriggerMode::Once {
                    while_running: WhileRunning::Restart
                },
                pass_through: false,
                more_modifiers: false,
            }
        );
        assert_eq!(makro.target_apps.allow, ["GameThread"]);
        assert_eq!(
            makro.press,
            [Action::KeyTap {
                key: Key::K,
                modifiers: Modifiers::NONE,
                hold_ms: None
            }]
        );
        assert_eq!(makro.release, []);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("Shift"), "{notes:?}");
    }

    #[test]
    fn both_push_to_talk_macros_are_imported_exactly() {
        for (id, shortcut, name, press_rules) in [
            (
                "c867e2ec",
                "F15",
                "Push to talk (all, except discord)",
                &["all", "!discord"][..],
            ),
            (
                "f74cda87",
                "F13",
                "Push to talk (Discord)",
                &["discord", "obs", "!all"],
            ),
        ] {
            let Imported { makro, notes } = fixture(id);
            assert_eq!(
                notes, [""; 0],
                "the portal's name of the key is the same key"
            );
            assert_eq!(makro.name, name);
            assert_eq!(makro.trigger.shortcut, Some(key(shortcut)));
            assert_eq!(makro.trigger.mode, TriggerMode::Hold { repeat: false });
            assert!(makro.target_apps.is_empty());
            assert_eq!(makro.press, [rules(press_rules), mute(MicMute::Off)]);
            assert_eq!(
                makro.release,
                [
                    Action::Delay {
                        ms: 200,
                        max_ms: None
                    },
                    mute(MicMute::On),
                    rules(&["all"]),
                ]
            );
            assert_eq!(validate(&makro, None, None), []);
        }
    }

    #[test]
    fn the_held_chord_is_imported() {
        let Imported { makro, notes } = fixture("ff8c49cc");
        assert_eq!(notes, [""; 0]);
        assert_eq!(makro.trigger.shortcut, None);
        assert_eq!(
            makro.press,
            [Key::ControlLeft, Key::A].map(|key| Action::KeyDown { key })
        );
        assert_eq!(
            makro.release,
            [Key::ControlLeft, Key::A].map(|key| Action::KeyUp { key })
        );
        assert_eq!(validate(&makro, None, None), []);
    }

    #[test]
    fn the_original_document_is_kept() {
        let origin = fixture("c867e2ec").makro.origin.unwrap();
        assert_eq!(origin.app, "pushie");
        let document = &origin.document;
        assert_eq!(document["xdg_hotkey"], "Launch (6)");
        assert_eq!(document["bind_method"], "evdev");
        assert_eq!(document["press_actions"][0]["properties"]["volume"], "1.0");
        assert_eq!(document.as_object().unwrap().len(), 13);
    }

    #[test]
    fn every_other_action_type_has_a_counterpart() {
        let yaml = "
id: Mixed Case
hotkey: ctrl-leftshift+x
active: off
bind_method: evdev
loop_while_held: true
actions:
- {type: key_tap, properties: {key: ctrl+Page_Up}}
- {type: key_tap, properties: {key: Control_R+c}}
- {type: key_tap, properties: {key: 5}}
- {type: key_tap, properties: {key: y}}
- {type: key_press, properties: {key: KP_Enter}}
- {type: mouse_press, properties: {button: 3}}
- {type: mouse_release, properties: {button: 8}}
- {type: mouse_click, properties: {button: 2}}
- {type: mouse_click, properties: {button: 4}}
- {type: mouse_move, properties: {xp: 0.5, x: -10, yp: 1.0, y: 0}}
- {type: mouse_move, properties: {x: 3, y: 4}}
- {type: mic_rules, properties: {rules: ['!obs', '!'], volume: 50%}}
";
        let Imported { makro, notes } = import_str(yaml).unwrap();
        assert_eq!(makro.name, "Unnamed Macro");
        assert!(makro.id.is_valid());
        assert!(!makro.enabled);
        assert_eq!(makro.trigger.shortcut, Some(key("Ctrl+Shift+X")));
        assert_eq!(makro.trigger.mode, TriggerMode::Hold { repeat: true });
        let tap = |key, modifiers| Action::KeyTap {
            key,
            modifiers,
            hold_ms: None,
        };
        assert_eq!(
            makro.press,
            [
                tap(Key::PageUp, Modifiers::CTRL),
                Action::KeyDown {
                    key: Key::ControlRight
                },
                tap(Key::C, Modifiers::NONE),
                Action::KeyUp {
                    key: Key::ControlRight
                },
                tap(Key::Digit5, Modifiers::NONE),
                tap(Key::Y, Modifiers::NONE),
                Action::KeyDown {
                    key: Key::NumpadEnter
                },
                Action::MouseDown {
                    button: MouseButton::Right
                },
                Action::MouseUp {
                    button: MouseButton::Back
                },
                Action::MouseClick {
                    button: MouseButton::Middle,
                    count: 1
                },
                Action::Scroll { dx: 0.0, dy: -1.0 },
                Action::MouseMove(MoveTarget::Fraction {
                    x: 0.5,
                    y: 1.0,
                    offset_x: -10,
                    offset_y: 0
                }),
                Action::MouseMove(MoveTarget::Absolute { x: 3, y: 4 }),
                Action::MicRules(MicRules::parse(["!obs"], 0.125).unwrap()),
            ]
        );
        assert_eq!(notes.len(), 2, "{notes:?}");
    }

    #[test]
    fn symbols_bring_their_shift() {
        let import = |kind: &str, key: &str| {
            let yaml =
                format!("id: a\npress_actions:\n- {{type: {kind}, properties: {{key: {key}}}}}\n");
            let Imported { makro, notes } = import_str(&yaml).unwrap();
            (makro.press, notes)
        };
        for (name, key, modifiers) in [
            ("plus", Key::Equal, Modifiers::SHIFT),
            ("underscore", Key::Minus, Modifiers::SHIFT),
            ("asterisk", Key::Digit8, Modifiers::SHIFT),
            ("less", Key::Comma, Modifiers::SHIFT),
            ("shift+at", Key::Digit2, Modifiers::SHIFT),
            ("ctrl+plus", Key::Equal, Modifiers::CTRL | Modifiers::SHIFT),
            ("minus", Key::Minus, Modifiers::NONE),
        ] {
            let tap = Action::KeyTap {
                key,
                modifiers,
                hold_ms: None,
            };
            assert_eq!(import("key_tap", name), (vec![tap], vec![]), "{name}");
        }
        let keys = [Key::ShiftLeft, Key::Equal];
        assert_eq!(
            import("key_press", "plus").0,
            keys.map(|key| Action::KeyDown { key })
        );
        assert_eq!(
            import("key_release", "plus").0,
            keys.map(|key| Action::KeyUp { key })
        );
        assert!(import("key_tap", "KP_Home").1[0].contains("NumLock"));
        assert!(import("key_tap", "KP_7").1.is_empty());
    }

    #[test]
    fn a_macro_without_a_usable_id_always_gets_the_same_one() {
        let id = |yaml: &str, file: &str| import(yaml, file).unwrap().makro.id;
        let first = id("id: My Macro", "a.yaml");
        assert!(first.is_valid());
        // It is in the files of users, so it must never change.
        assert_eq!(first.as_str(), "pushie_f88c2f682d588025");
        assert_eq!(first, id("id: My Macro\nname: renamed", "a.yaml"));
        assert_ne!(first, id("id: My Macro", "b.yaml"));
        assert_ne!(first, id("name: x", "a.yaml"));
        assert_ne!(
            import_str("name: x").unwrap().makro.id,
            import_str("name: y").unwrap().makro.id
        );
    }

    #[test]
    fn what_cannot_be_translated_becomes_a_comment() {
        let yaml = "
id: a
xdg_hotkey: Hyper+Banana
evdev_hotkey: a+b
press_actions:
- {type: key_tap, properties: {key: banana}}
- {type: teleport, properties: {to: moon}}
- {type: delay, properties: {milliseconds: 5}}
";
        let Imported { makro, notes } = import_str(yaml).unwrap();
        assert_eq!(makro.press.len(), 3);
        assert!(matches!(&makro.press[0], Action::Comment { text } if text.contains("banana")));
        assert!(matches!(&makro.press[1], Action::Comment { text } if text.contains("moon")));
        assert_eq!(notes.len(), 4, "{notes:?}");
        assert!(notes[3].starts_with("press action 2: "), "{notes:?}");
        assert_eq!(makro.trigger.shortcut, None);
    }

    #[test]
    fn broken_files_are_errors() {
        assert!(matches!(import_str("a: [1"), Err(PushieError::Yaml(_))));
        assert!(matches!(import_str("- 1"), Err(PushieError::NotAMacro)));
        assert!(matches!(import_str("word"), Err(PushieError::NotAMacro)));
        assert!(matches!(
            import_file("/no/such/file.yaml"),
            Err(PushieError::Read { .. })
        ));
    }

    #[test]
    fn hotkeys_of_both_methods_are_understood() {
        for (text, expected) in [
            ("f16", "F16"),
            ("rightmeta+kp1", "Meta+Numpad1"),
            ("KEY_VOLUMEUP", "VolumeUp"),
            ("back", "BrowserBack"),
            ("leftctrl leftalt", "Ctrl+AltLeft"),
        ] {
            assert_eq!(parse_evdev(text), Some(key(expected)), "{text}");
        }
        assert_eq!(parse_evdev(""), None);
        for (text, expected) in [
            ("Tools", "F13"),
            ("Meta+Launch (6)", "Meta+F15"),
            ("Microphone Mute", "F20"),
            ("Ctrl+Touchpad Toggle", "Ctrl+F21"),
            ("Touchpad On", "F22"),
            ("Touchpad Off", "F23"),
            ("Ctrl+Alt+T", "Ctrl+Alt+T"),
            ("Press <Control>a", "Ctrl+A"),
        ] {
            assert_eq!(parse_xdg(text), Some(key(expected)), "{text}");
        }
        assert_eq!(parse_xdg("Launch (1)"), None);
    }

    #[test]
    fn volumes_follow_pactl() {
        assert_eq!(parse_volume("1.0"), Some(1.0));
        assert_eq!(parse_volume("50%"), Some(0.125));
        assert_eq!(parse_volume("65536"), Some(1.0));
        assert_eq!(parse_volume("0dB"), Some(1.0));
        assert!((parse_volume("20dB").unwrap() - 10.0).abs() < 1e-9);
        for relative in ["+5%", "-5%", "+6dB", "-6dB", "-0.5"] {
            assert_eq!(parse_volume(relative), None, "{relative}");
        }
        assert_eq!(parse_volume("loud"), None);
        assert_eq!(parse_volume("inf."), None);
    }

    #[test]
    fn a_directory_is_imported_file_by_file() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        write("b.yaml", "id: b\n");
        write("a.yaml", "[");
        write("macros.yaml", "id: old\n");
        write("notes.txt", "");
        let results = import_dir(dir.path()).unwrap();
        assert_eq!(results.len(), 2);
        assert!(results[0].result.is_err());
        assert_eq!(results[1].result.as_ref().unwrap().makro.id.as_str(), "b");
        assert!(import_dir(dir.path().join("missing")).is_err());
        let origin = results[1].result.as_ref().unwrap().makro.origin.as_ref();
        assert_eq!(origin.unwrap().document, json!({ "id": "b" }));
    }
}
