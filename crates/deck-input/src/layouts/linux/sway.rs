//! Sway. Its input part of the i3 protocol: `man sway-ipc`. Tested against a fake server only.
//!
//! Sway keeps a layout for each keyboard, and the keys that switch it switch one keyboard. Which one is
//! used it does not tell, so the active layout is only known while all keyboards agree, as they do after
//! [`activate`](LayoutBackend::activate).

use super::super::{LayoutBackend, LayoutEvent, LayoutEvents};
use super::{mismatch, not_switched, wayland_layouts};
use crate::error::{InputError, Result};
use crate::session::Session;
use crate::window::linux::i3::{EVENT, SUBSCRIBE, receive, request, send};
use deck_core::injected::DEVICE_NAME_PREFIX;
use deck_layout::Layout;
use serde::Deserialize;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

const SERVICE: &str = "Sway";
const RUN_COMMAND: u32 = 0;
const GET_INPUTS: u32 = 100;
const INPUT_EVENT: u32 = EVENT | 21;

pub(super) struct Sway {
    socket: PathBuf,
}

/// The parts of an input device that matter here.
#[derive(Debug, Deserialize)]
struct Input {
    #[serde(default)]
    name: String,
    #[serde(default)]
    identifier: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    xkb_layout_names: Vec<Option<String>>,
    #[serde(default)]
    xkb_active_layout_index: Option<usize>,
}

#[derive(Deserialize)]
struct Outcome {
    success: bool,
}

#[derive(Deserialize)]
struct Change {
    #[serde(default)]
    change: String,
    input: Input,
}

impl Input {
    /// Whether somebody types on it. Buttons of the case and the like count as keyboards for Sway, and
    /// nothing ever switches their layout. Neither do the user's keys switch that of our own device.
    fn is_keyboard(&self) -> bool {
        let identifier = self.identifier.to_ascii_lowercase();
        let buttons = ["power_button", "sleep_button", "video_bus", "lid_switch"];
        self.kind == "keyboard"
            && !self.xkb_layout_names.is_empty()
            && !self.name.starts_with(DEVICE_NAME_PREFIX)
            && !buttons.iter().any(|button| identifier.ends_with(button))
    }
}

/// The layout that all keyboards have.
fn common(inputs: &[Input]) -> Option<usize> {
    let mut indexes = inputs
        .iter()
        .filter(|input| input.is_keyboard())
        .map(|input| input.xkb_active_layout_index);
    let first = indexes.next()??;
    indexes.all(|index| index == Some(first)).then_some(first)
}

fn read<'a, T: Deserialize<'a>>(answer: &'a [u8]) -> Result<T> {
    serde_json::from_slice(answer).map_err(|error| InputError::service(SERVICE, error))
}

fn os(error: std::io::Error) -> InputError {
    InputError::os("asking Sway for the keyboard layouts", error)
}

impl Sway {
    pub fn open(session: &Session) -> Result<Self> {
        let socket = session.sway.clone().ok_or_else(|| {
            InputError::unsupported("Reading the keyboard layouts", "SWAYSOCK is not set")
        })?;
        let sway = Self { socket };
        sway.inputs()?;
        Ok(sway)
    }

    fn inputs(&self) -> Result<Vec<Input>> {
        read(&request(&self.socket, GET_INPUTS, b"").map_err(os)?)
    }
}

/// Whether every device that has this layout uses it now. Our own keyboard counts here: it types next.
fn all_follow(inputs: &[Input], index: usize) -> bool {
    let mut able = inputs
        .iter()
        .filter(|input| input.kind == "keyboard" && input.xkb_layout_names.len() > index)
        .peekable();
    able.peek().is_some() && able.all(|input| input.xkb_active_layout_index == Some(index))
}

/// Switches every keyboard and looks whether they followed.
fn switch(socket: &Path, index: usize) -> Result<()> {
    let command = format!("input type:keyboard xkb_switch_layout {index}");
    let answer = request(socket, RUN_COMMAND, command.as_bytes()).map_err(os)?;
    let outcomes: Vec<Outcome> = read(&answer)?;
    let inputs: Vec<Input> = read(&request(socket, GET_INPUTS, b"").map_err(os)?)?;
    let is_done = !outcomes.is_empty() && outcomes.iter().all(|outcome| outcome.success);
    if is_done && all_follow(&inputs, index) {
        Ok(())
    } else {
        Err(not_switched(SERVICE))
    }
}

impl LayoutBackend for Sway {
    fn name(&self) -> &'static str {
        "sway"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        let layouts = wayland_layouts()?;
        // The keymap is that of the keyboard which was used last. Another one can have others.
        let inputs = self.inputs()?;
        let mut counts = inputs
            .iter()
            .filter(|input| input.is_keyboard())
            .map(|input| input.xkb_layout_names.len());
        match counts.find(|count| *count != layouts.len()) {
            Some(count) => Err(mismatch(SERVICE, count, layouts.len())),
            None => Ok(layouts),
        }
    }

    fn active(&self) -> Result<Option<usize>> {
        Ok(common(&self.inputs()?))
    }

    fn activate(&self, index: usize) -> Result<()> {
        switch(&self.socket, index)
    }

    fn watch(&self) -> Result<LayoutEvents> {
        let mut socket = UnixStream::connect(&self.socket).map_err(os)?;
        send(&mut socket, SUBSCRIBE, br#"["input"]"#).map_err(os)?;
        let (_, answer) = receive(&mut socket).map_err(os)?;
        if !read::<Outcome>(&answer)?.success {
            return Err(InputError::service(SERVICE, "it refused to send events"));
        }
        let handle = socket.try_clone().map_err(os)?;
        let (sender, receiver) = flume::unbounded();
        std::thread::Builder::new()
            .name("deck-sway-layout".into())
            .spawn(move || {
                while let Ok((kind, payload)) = receive(&mut socket) {
                    if kind == INPUT_EVENT
                        && let Some(event) = event(&payload)
                        && sender.send(event).is_err()
                    {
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

/// The event tells the keyboard that was switched, which is the one that is used.
fn event(payload: &[u8]) -> Option<LayoutEvent> {
    let change: Change = serde_json::from_slice(payload).ok()?;
    if !change.input.is_keyboard() {
        return None;
    }
    match change.change.as_str() {
        "xkb_layout" => change
            .input
            .xkb_active_layout_index
            .map(LayoutEvent::Active),
        "xkb_keymap" | "added" | "removed" => Some(LayoutEvent::ListChanged),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    fn keyboard(identifier: &str, active: usize) -> String {
        format!(
            r#"{{"identifier":"{identifier}","name":"A","type":"keyboard",
                "xkb_layout_names":["English (US)","Russian"],
                "xkb_active_layout_index":{active},"xkb_active_layout_name":"x"}}"#
        )
    }

    fn inputs(devices: &[String]) -> Vec<Input> {
        read(format!("[{}]", devices.join(",")).as_bytes()).unwrap()
    }

    #[test]
    fn the_active_layout_is_what_all_keyboards_have() {
        let mouse = r#"{"identifier":"1:2:Mouse","name":"Mouse","type":"pointer"}"#.to_owned();
        let button = keyboard("0:1:Power_Button", 0);
        let (one, two) = (keyboard("1:1:AT", 1), keyboard("5:5:USB", 1));
        let devices = [mouse, button, one, two];
        assert_eq!(common(&inputs(&devices)), Some(1));
        assert_eq!(common(&inputs(&devices[..2])), None, "no keyboard");
        let differ = [keyboard("1:1:AT", 1), keyboard("5:5:USB", 0)];
        assert_eq!(common(&inputs(&differ)), None);
        assert!(read::<Vec<Input>>(b"nonsense").is_err());
    }

    #[test]
    fn our_own_keyboard_only_has_to_follow() {
        let ours = keyboard("0:0:rizzy", 0).replace("\"A\"", "\"rizzy-deck virtual keyboard\"");
        let devices = inputs(&[keyboard("1:1:AT", 1), ours]);
        assert_eq!(common(&devices), Some(1));
        assert!(!all_follow(&devices, 1));
        assert!(all_follow(&devices[..1], 1));
        assert!(!all_follow(&devices[..1], 2) && !all_follow(&[], 0));
    }

    #[test]
    fn events_tell_the_keyboard_that_was_switched() {
        let event = |change: &str, identifier: &str| {
            let input = keyboard(identifier, 1);
            event(format!(r#"{{"change":"{change}","input":{input}}}"#).as_bytes())
        };
        assert_eq!(event("xkb_layout", "1:1:AT"), Some(LayoutEvent::Active(1)));
        assert_eq!(
            event("xkb_keymap", "1:1:AT"),
            Some(LayoutEvent::ListChanged)
        );
        assert_eq!(event("xkb_layout", "0:1:Power_Button"), None);
        assert_eq!(event("libinput_config", "1:1:AT"), None);
    }

    /// Answers one question after another.
    fn server(answers: Vec<String>) -> (tempfile::TempDir, PathBuf, flume::Receiver<String>) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sway.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (asked, questions) = flume::unbounded();
        std::thread::spawn(move || {
            for answer in answers {
                let (mut socket, _) = listener.accept().unwrap();
                let (kind, payload) = receive(&mut socket).unwrap();
                let payload = String::from_utf8(payload).unwrap();
                asked.send(format!("{kind} {payload}")).unwrap();
                send(&mut socket, kind, answer.as_bytes()).unwrap();
            }
        });
        (directory, path, questions)
    }

    #[test]
    fn switching_is_checked() {
        let (done, failed) = (r#"[{"success":true}]"#, r#"[{"success":false}]"#);
        let after = |index| format!("[{}]", keyboard("1:1:AT", index));
        let (_directory, path, questions) = server(vec![
            done.into(),
            after(1),
            done.into(),
            after(0),
            failed.into(),
            after(1),
        ]);
        switch(&path, 1).unwrap();
        let command = "0 input type:keyboard xkb_switch_layout 1";
        assert_eq!(questions.recv().unwrap(), command);
        assert_eq!(questions.recv().unwrap(), "100 ");
        assert!(switch(&path, 1).is_err(), "nothing was switched");
        assert!(switch(&path, 1).is_err(), "it refused");
    }

    #[test]
    fn changes_arrive_until_nobody_listens() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sway.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            assert_eq!(receive(&mut socket).unwrap().1, br#"["input"]"#);
            send(&mut socket, SUBSCRIBE, br#"{"success": true}"#).unwrap();
            let input = keyboard("1:1:AT", 1);
            let change = format!(r#"{{"change":"xkb_layout","input":{input}}}"#);
            send(&mut socket, INPUT_EVENT, change.as_bytes()).unwrap();
            assert!(receive(&mut socket).is_err());
        });
        let events = Sway { socket: path }.watch().unwrap();
        let first = events.receiver().recv_timeout(Duration::from_secs(5));
        assert_eq!(first, Ok(LayoutEvent::Active(1)));
        drop(events);
        server.join().unwrap();
    }
}
