//! Sway and i3, which share a protocol: <https://i3wm.org/docs/ipc.html>.

use super::with_process;
use crate::error::{InputError, Result};
use crate::session::Session;
use crate::window::{FocusedWindow, WindowEvents, WindowWatcher, events};
use serde::Deserialize;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SERVICE: &str = "Sway or i3";
const MAGIC: &[u8; 6] = b"i3-ipc";
pub(crate) const SUBSCRIBE: u32 = 2;
const GET_TREE: u32 = 4;
/// Set in the types of events.
pub(crate) const EVENT: u32 = 1 << 31;
/// Longer messages mean that something is broken.
const MAX_MESSAGE: u32 = 256 * 1024 * 1024;

/// Watches the focused window of Sway or i3.
pub struct I3Watcher {
    socket: PathBuf,
}

/// The parts of a container that matter here.
#[derive(Deserialize)]
struct Node {
    /// The number of the container, which it keeps.
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    focused: bool,
    /// 1 on its screen, 2 on all of them.
    #[serde(default)]
    fullscreen_mode: Option<u8>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    pid: Option<u32>,
    /// The X11 window.
    #[serde(default)]
    window: Option<u32>,
    #[serde(default)]
    window_properties: Option<Properties>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    floating_nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Properties {
    #[serde(default)]
    class: Option<String>,
}

impl I3Watcher {
    /// Finds the running compositor through `SWAYSOCK` or `I3SOCK`.
    pub fn open() -> Result<Self> {
        let session = Session::from_env();
        let socket = session.sway.or(session.i3).ok_or_else(|| {
            InputError::unsupported(
                "finding the focused window on Sway or i3",
                "neither SWAYSOCK nor I3SOCK is set, so this is not one of their sessions",
            )
        })?;
        let watcher = Self { socket };
        watcher.current()?;
        Ok(watcher)
    }

    fn connect(&self) -> Result<UnixStream> {
        UnixStream::connect(&self.socket).map_err(|error| {
            InputError::os(format!("connecting to {}", self.socket.display()), error)
        })
    }

    /// Every container there is, as JSON.
    fn tree(&self) -> Result<Vec<u8>> {
        request(&self.socket, GET_TREE, b"")
            .map_err(|error| InputError::os("asking Sway or i3 for its windows", error))
    }
}

impl WindowWatcher for I3Watcher {
    fn backend(&self) -> &'static str {
        "i3-ipc"
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        parse(&self.tree()?)
    }

    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        let mut windows = Vec::new();
        collect(&read(&self.tree()?)?, &mut windows);
        Ok(windows)
    }

    fn watch(&self) -> Result<WindowEvents> {
        let os = |error| InputError::os("watching Sway or i3", error);
        let mut socket = self.connect()?;
        send(&mut socket, SUBSCRIBE, br#"["window","workspace"]"#).map_err(os)?;
        let (_, answer) = receive(&mut socket).map_err(os)?;
        #[derive(Deserialize)]
        struct Answer {
            success: bool,
        }
        match serde_json::from_slice(&answer) {
            Ok(Answer { success: true }) => {}
            _ => return Err(InputError::service(SERVICE, "it refused to send events")),
        }
        let handle = socket.try_clone().map_err(os)?;
        let watcher = Self {
            socket: self.socket.clone(),
        };
        let first = self.current()?;
        let (mut publisher, events) = events(move || {
            // Ends the thread's read.
            let _ = handle.shutdown(Shutdown::Both);
        });
        publisher.publish(first);
        std::thread::Builder::new()
            .name("deck-i3-ipc".into())
            .spawn(move || {
                while let Ok((kind, _)) = receive(&mut socket) {
                    if kind & EVENT == 0 {
                        continue;
                    }
                    // An event has only its own window. The tree tells what is focused after it.
                    match watcher.current() {
                        Ok(window) => {
                            if !publisher.publish(window) {
                                break;
                            }
                        }
                        Err(error) => log::debug!("could not ask Sway or i3: {error}"),
                    }
                }
            })
            .map_err(|error| InputError::os("starting the window watcher", error))?;
        Ok(events)
    }
}

/// Asks one question on a connection of its own.
pub(crate) fn request(socket: &Path, kind: u32, payload: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut socket = UnixStream::connect(socket)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    send(&mut socket, kind, payload)?;
    Ok(receive(&mut socket)?.1)
}

pub(crate) fn send(socket: &mut impl Write, kind: u32, payload: &[u8]) -> std::io::Result<()> {
    let mut message = MAGIC.to_vec();
    message.extend((payload.len() as u32).to_ne_bytes());
    message.extend(kind.to_ne_bytes());
    message.extend(payload);
    socket.write_all(&message)
}

pub(crate) fn receive(socket: &mut impl Read) -> std::io::Result<(u32, Vec<u8>)> {
    let mut magic = [0; 6];
    let mut length = [0; 4];
    let mut kind = [0; 4];
    socket.read_exact(&mut magic)?;
    socket.read_exact(&mut length)?;
    socket.read_exact(&mut kind)?;
    let length = u32::from_ne_bytes(length);
    if &magic != MAGIC || length > MAX_MESSAGE {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut payload = vec![0; length as usize];
    socket.read_exact(&mut payload)?;
    Ok((u32::from_ne_bytes(kind), payload))
}

fn parse(tree: &[u8]) -> Result<Option<FocusedWindow>> {
    Ok(focused(&read(tree)?).and_then(describe))
}

fn read(tree: &[u8]) -> Result<Node> {
    let mut deserializer = serde_json::Deserializer::from_slice(tree);
    // Containers nest, one level of JSON per level of windows and two more; the default limit of
    // 128 is enough for about 40 levels.
    Node::deserialize(&mut deserializer).map_err(|error| InputError::service(SERVICE, error))
}

/// Every window below a container.
fn collect(node: &Node, windows: &mut Vec<FocusedWindow>) {
    windows.extend(describe(node));
    for child in node.nodes.iter().chain(&node.floating_nodes) {
        collect(child, windows);
    }
}

fn focused(node: &Node) -> Option<&Node> {
    if node.focused {
        return Some(node);
    }
    node.nodes
        .iter()
        .chain(&node.floating_nodes)
        .find_map(focused)
}

/// `None` for an empty workspace or a container of windows, which can have the focus too.
fn describe(node: &Node) -> Option<FocusedWindow> {
    let is_window = node.window.is_some() || node.app_id.is_some() || node.pid.is_some();
    if !is_window || !node.nodes.is_empty() {
        return None;
    }
    let class = node
        .window_properties
        .as_ref()
        .and_then(|p| p.class.clone());
    // i3 does not tell the process, but the X server does.
    let pid = node.pid.or_else(|| super::x11::window_pid(node.window?));
    let app_id = node.app_id.clone().or(class).unwrap_or_default();
    let title = node.name.clone().unwrap_or_default();
    Some(FocusedWindow {
        id: node.id.map(|id| id.to_string()),
        fullscreen: node.fullscreen_mode.map(|mode| mode != 0),
        ..with_process(app_id, title, pid)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn tree(title: &str) -> String {
        format!(
            r#"{{"type":"root","focused":false,"name":"root","nodes":[
                {{"type":"output","focused":false,"nodes":[
                    {{"type":"workspace","focused":false,"name":"1","nodes":[
                        {{"type":"con","focused":false,"name":"other","app_id":"foot","pid":1}}
                    ],"floating_nodes":[
                        {{"type":"floating_con","id":94,"focused":true,"name":"{title}","app_id":null,
                          "fullscreen_mode":1,"pid":0,"window":7,"window_properties":{{"class":"Gimp"}},"nodes":[]}}
                    ]}}
                ]}}
            ]}}"#
        )
    }

    #[test]
    fn floating_xwayland_windows_are_found() {
        let window = parse(tree("Layers").as_bytes()).unwrap().unwrap();
        assert_eq!(window.app_id, "Gimp");
        assert_eq!(window.title, "Layers");
        assert_eq!(window.id.as_deref(), Some("94"));
        assert_eq!(window.pid, None);
        assert_eq!(window.fullscreen, Some(true));
        let other = |mode| {
            let mut window = read(br#"{"app_id":"foot"}"#).unwrap();
            window.fullscreen_mode = mode;
            describe(&window).unwrap().fullscreen
        };
        assert_eq!((other(Some(0)), other(None)), (Some(false), None));
    }

    #[test]
    fn open_windows_are_listed() {
        let mut windows = Vec::new();
        collect(&read(tree("Layers").as_bytes()).unwrap(), &mut windows);
        let names: Vec<_> = windows.iter().map(|window| &window.app_id[..]).collect();
        assert_eq!(names, ["foot", "Gimp"]);
    }

    #[test]
    fn empty_workspaces_have_no_window() {
        let tree = br#"{"focused":false,"nodes":[{"type":"workspace","focused":true,"name":"2"}]}"#;
        assert_eq!(parse(tree).unwrap(), None);
        assert_eq!(parse(b"{}").unwrap(), None);
        assert!(parse(b"[").is_err());
    }

    #[test]
    fn broken_messages_are_refused() {
        assert!(receive(&mut &b"i3-ipx\0\0\0\0\0\0\0\0"[..]).is_err());
        assert!(receive(&mut &b"i3-ipc\xff\xff\xff\xff\0\0\0\0"[..]).is_err());
        let mut message = Vec::new();
        send(&mut message, 9, b"abc").unwrap();
        assert_eq!(receive(&mut &message[..]).unwrap(), (9, b"abc".to_vec()));
    }

    #[test]
    fn events_lead_to_new_answers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sway.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let watcher = I3Watcher { socket: path };
        let server = std::thread::spawn(move || {
            let answer = |title: &str| {
                let (mut socket, _) = listener.accept().unwrap();
                assert_eq!(receive(&mut socket).unwrap().0, GET_TREE);
                send(&mut socket, GET_TREE, tree(title).as_bytes()).unwrap();
            };
            let (mut events, _) = listener.accept().unwrap();
            assert_eq!(receive(&mut events).unwrap().0, SUBSCRIBE);
            send(&mut events, SUBSCRIBE, br#"{"success": true}"#).unwrap();
            answer("one");
            send(&mut events, EVENT | 3, b"{}").unwrap();
            answer("two");
            // Ends when the stream is dropped.
            assert!(receive(&mut events).is_err());
        });
        let events = watcher.watch().unwrap();
        for title in ["one", "two"] {
            let window = events.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(window.unwrap().title, title);
        }
        drop(events);
        server.join().unwrap();
    }
}
