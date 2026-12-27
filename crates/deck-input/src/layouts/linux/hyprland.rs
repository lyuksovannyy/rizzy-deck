//! Hyprland: <https://wiki.hypr.land/IPC/>. Not run on Hyprland yet: only the
//! parsing, the choice of the keyboards and the commands are tested, not the sockets.
//!
//! Each keyboard has a layout of its own. The one that was used last is the "main" one. While that is our
//! own virtual keyboard, the active layout is only known if all others agree.

use super::super::{LayoutBackend, LayoutEvent, LayoutEvents};
use super::{mismatch, not_switched, wayland_layouts};
use crate::error::{InputError, Result};
use crate::window::linux::HyprlandWatcher;
use deck_core::injected::DEVICE_NAME_PREFIX;
use deck_layout::Layout;
use serde::Deserialize;
use std::io::{BufRead, BufReader};
use std::net::Shutdown;

const SERVICE: &str = "Hyprland";

pub(super) struct Hyprland(HyprlandWatcher);

#[derive(Deserialize)]
struct Devices {
    keyboards: Vec<Keyboard>,
}

/// The parts of a keyboard that matter here.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Keyboard {
    name: String,
    /// The codes, separated by commas.
    layout: String,
    /// Missing in old versions.
    active_layout_index: Option<usize>,
    /// The name of the active layout.
    active_keymap: String,
    main: bool,
}

impl Keyboard {
    fn count(&self) -> usize {
        self.layout.split(',').count()
    }

    /// Hyprland writes names with dashes.
    fn is_ours(&self) -> bool {
        self.name.starts_with(&DEVICE_NAME_PREFIX.replace(' ', "-"))
    }

    fn active(&self, layouts: impl Fn() -> Result<Vec<Layout>>) -> Result<Option<usize>> {
        if self.active_layout_index.is_some() {
            return Ok(self.active_layout_index);
        }
        let layouts = layouts()?;
        let mut layouts = layouts.iter();
        Ok(layouts.position(|layout| layout.name == self.active_keymap))
    }
}

fn parse(answer: &str) -> Result<Vec<Keyboard>> {
    serde_json::from_str(answer)
        .map(|devices: Devices| devices.keyboards)
        .map_err(|error| InputError::service(SERVICE, error))
}

fn main(keyboards: &[Keyboard]) -> Result<&Keyboard> {
    let mut found = keyboards.iter();
    found
        .find(|keyboard| keyboard.main)
        .ok_or_else(|| InputError::service(SERVICE, "it has no keyboard"))
}

/// The layout of the keyboard that the user types on.
fn active(
    keyboards: &[Keyboard],
    layouts: impl Fn() -> Result<Vec<Layout>>,
) -> Result<Option<usize>> {
    let main = main(keyboards)?;
    if !main.is_ours() {
        return main.active(layouts);
    }
    let mut others = keyboards.iter().filter(|keyboard| !keyboard.is_ours());
    let Some(first) = others.next() else {
        return Ok(None);
    };
    let first = first.active(&layouts)?;
    for other in others {
        if other.active(&layouts)? != first {
            return Ok(None);
        }
    }
    Ok(first)
}

impl Hyprland {
    pub fn open() -> Result<Self> {
        HyprlandWatcher::open().map(Self)
    }

    fn keyboards(&self) -> Result<Vec<Keyboard>> {
        parse(&self.0.ask("j/devices")?)
    }
}

/// The keyboards with the layouts of the main one: the user's, and our own that types next.
fn alike(keyboards: &[Keyboard]) -> Result<impl Iterator<Item = &Keyboard>> {
    let main = main(keyboards)?;
    Ok(keyboards
        .iter()
        .filter(|keyboard| keyboard.layout == main.layout))
}

fn commands(keyboards: &[Keyboard], index: usize) -> Result<Vec<String>> {
    let command = |keyboard: &Keyboard| format!("switchxkblayout {} {index}", keyboard.name);
    Ok(alike(keyboards)?.map(command).collect())
}

impl LayoutBackend for Hyprland {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        let layouts = wayland_layouts()?;
        match main(&self.keyboards()?)?.count() {
            count if count == layouts.len() => Ok(layouts),
            count => Err(mismatch(SERVICE, count, layouts.len())),
        }
    }

    fn active(&self) -> Result<Option<usize>> {
        active(&self.keyboards()?, wayland_layouts)
    }

    fn activate(&self, index: usize) -> Result<()> {
        for command in commands(&self.keyboards()?, index)? {
            if self.0.ask(&command)?.trim() != "ok" {
                return Err(not_switched(SERVICE));
            }
        }
        for keyboard in alike(&self.keyboards()?)? {
            if keyboard.active(wayland_layouts)? != Some(index) {
                return Err(not_switched(SERVICE));
            }
        }
        Ok(())
    }

    fn watch(&self) -> Result<LayoutEvents> {
        let socket = self.0.connect(".socket2.sock")?;
        let handle = socket
            .try_clone()
            .map_err(|error| InputError::os("watching Hyprland", error))?;
        // A connection for questions of its own.
        let hyprland = Self::open()?;
        let (sender, receiver) = flume::unbounded();
        std::thread::Builder::new()
            .name("deck-hyprland-layout".into())
            .spawn(move || {
                for line in BufReader::new(socket).split(b'\n') {
                    let Ok(line) = line else { break };
                    let event = match concerns(&line) {
                        // Names have commas, so the event is only a hint.
                        Some(LayoutEvent::Active(_)) => match hyprland.active() {
                            Ok(Some(index)) => LayoutEvent::Active(index),
                            _ => LayoutEvent::ListChanged,
                        },
                        Some(event) => event,
                        None => continue,
                    };
                    if sender.send(event).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| InputError::os("starting the layout watcher", error))?;
        Ok(LayoutEvents::new(receiver, move || {
            // Ends the thread's read.
            let _ = handle.shutdown(Shutdown::Both);
        }))
    }
}

/// What an event is about. The number of an active layout is not in it.
fn concerns(line: &[u8]) -> Option<LayoutEvent> {
    if line.starts_with(b"activelayout>>") {
        Some(LayoutEvent::Active(0))
    } else if line.starts_with(b"configreloaded>>") {
        Some(LayoutEvent::ListChanged)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_layout::testing::{ru, us};

    const DEVICES: &str = r#"{"mice":[{"name":"mouse"}],"keyboards":[
        {"address":"0x1","name":"power-button","rules":"","model":"","layout":"us","variant":"",
         "options":"","active_layout_index":0,"active_keymap":"English (US)","capsLock":false,
         "numLock":false,"main":false},
        {"name":"at-translated-set-2-keyboard","layout":"us,ru","variant":",",
         "active_layout_index":1,"active_keymap":"Russian","main":true},
        {"name":"rizzy-deck-virtual-keyboard","layout":"us,ru","active_keymap":"English (US)"}],
        "tablets":[]}"#;

    #[test]
    fn the_main_keyboard_counts() {
        let keyboards = parse(DEVICES).unwrap();
        let used = main(&keyboards).unwrap();
        assert_eq!(used.count(), 2);
        let not_asked = || panic!("the index is there");
        assert_eq!(used.active(not_asked).unwrap(), Some(1));
        // Old versions only tell the name.
        let old = Keyboard {
            active_layout_index: None,
            ..used.clone()
        };
        assert_eq!(old.active(|| Ok(vec![us(), ru()])).unwrap(), Some(1));
        assert_eq!(old.active(|| Ok(vec![us()])).unwrap(), None);
        assert!(main(&[]).is_err());
        assert!(parse("unknown request").is_err());
    }

    #[test]
    fn our_own_keyboard_does_not_tell_the_layout() {
        let mut keyboards = parse(DEVICES).unwrap();
        let none = || Ok(Vec::new());
        assert_eq!(active(&keyboards, none).unwrap(), Some(1));
        for (index, keyboard) in keyboards.iter_mut().enumerate() {
            keyboard.main = index == 2;
        }
        assert_eq!(active(&keyboards, none).unwrap(), None);
        keyboards[0].active_layout_index = Some(1);
        assert_eq!(active(&keyboards, none).unwrap(), Some(1));
        assert_eq!(active(&keyboards[2..], none).unwrap(), None);
    }

    #[test]
    fn keyboards_with_the_same_layouts_are_switched() {
        let commands = commands(&parse(DEVICES).unwrap(), 0).unwrap();
        assert_eq!(
            commands,
            [
                "switchxkblayout at-translated-set-2-keyboard 0",
                "switchxkblayout rizzy-deck-virtual-keyboard 0",
            ]
        );
    }

    #[test]
    fn events_are_hints() {
        let of = |line: &str| concerns(line.as_bytes());
        assert!(matches!(
            of("activelayout>>at,English (US, intl.)"),
            Some(LayoutEvent::Active(_))
        ));
        assert_eq!(of("configreloaded>>"), Some(LayoutEvent::ListChanged));
        assert_eq!(of("activewindow>>kitty,activelayout>>"), None);
    }
}
