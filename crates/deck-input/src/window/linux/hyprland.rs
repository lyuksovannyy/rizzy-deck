//! Hyprland. One socket answers questions, another one sends events, a line each.
//! See <https://wiki.hypr.land/IPC/>. Run on Hyprland 0.57.

use super::with_process;
use crate::display::Point;
use crate::error::{InputError, Result};
use crate::session::Session;
use crate::window::{FocusedWindow, WindowEvents, WindowWatcher, events};
use serde::Deserialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

const SERVICE: &str = "Hyprland";

/// Watches the focused window of Hyprland.
pub struct HyprlandWatcher {
    directory: PathBuf,
}

/// The answer to `activewindow`, or `{}` when nothing is focused.
#[derive(Deserialize)]
struct ActiveWindow {
    #[serde(default)]
    address: String,
    #[serde(default)]
    class: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pid: i64,
    /// Whether it is on a screen or a workspace.
    #[serde(default)]
    mapped: Option<bool>,
    #[serde(default)]
    fullscreen: Option<Fullscreen>,
    /// Before version 0.42: 0 is full screen and 1 is maximized, if `fullscreen` is true.
    #[serde(default, rename = "fullscreenMode")]
    fullscreen_mode: i64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Fullscreen {
    /// 1 is maximized, 2 is full screen, 3 is both.
    Mode(i64),
    /// Before version 0.42.
    Any(bool),
}

impl ActiveWindow {
    fn is_fullscreen(&self) -> Option<bool> {
        Some(match self.fullscreen.as_ref()? {
            Fullscreen::Mode(mode) => mode & 2 != 0,
            Fullscreen::Any(any) => *any && self.fullscreen_mode == 0,
        })
    }

    fn describe(self) -> Option<FocusedWindow> {
        let fullscreen = self.is_fullscreen();
        (!self.address.is_empty()).then(|| FocusedWindow {
            id: Some(self.address),
            fullscreen,
            ..with_process(self.class, self.title, u32::try_from(self.pid).ok())
        })
    }
}

impl HyprlandWatcher {
    /// Finds the running Hyprland through `HYPRLAND_INSTANCE_SIGNATURE`.
    pub fn open() -> Result<Self> {
        let session = Session::from_env();
        let signature = session.hyprland.ok_or_else(|| {
            InputError::unsupported(
                "finding the focused window on Hyprland",
                "HYPRLAND_INSTANCE_SIGNATURE is not set, so this is not a Hyprland session",
            )
        })?;
        // Before version 0.40 the sockets were in /tmp.
        let directory = session
            .runtime_dir
            .map(|run| run.join("hypr").join(&signature))
            .filter(|directory| directory.exists())
            .unwrap_or_else(|| PathBuf::from("/tmp/hypr").join(&signature));
        let watcher = Self { directory };
        watcher.current()?;
        Ok(watcher)
    }

    pub(crate) fn connect(&self, socket: &str) -> Result<UnixStream> {
        let path = self.directory.join(socket);
        UnixStream::connect(&path)
            .map_err(|error| InputError::os(format!("connecting to {}", path.display()), error))
    }

    /// The answer to one question, or to one command.
    pub(crate) fn ask(&self, question: &str) -> Result<String> {
        let mut socket = self.connect(".socket.sock")?;
        let mut answer = String::new();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .and_then(|()| socket.write_all(question.as_bytes()))
            .and_then(|()| socket.read_to_string(&mut answer))
            .map_err(|error| InputError::os(format!("asking Hyprland for {question}"), error))?;
        Ok(answer)
    }
}

/// Where the pointer is.
pub(crate) fn pointer() -> Result<Point> {
    let answer = HyprlandWatcher::open()?.ask("j/cursorpos")?;
    serde_json::from_str(&answer).map_err(|error| InputError::service(SERVICE, error))
}

impl WindowWatcher for HyprlandWatcher {
    fn backend(&self) -> &'static str {
        "hyprland"
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        parse(&self.ask("j/activewindow")?)
    }

    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        parse_all(&self.ask("j/clients")?)
    }

    fn watch(&self) -> Result<WindowEvents> {
        // Connect first, so that no change is lost between the question and the first event.
        let socket = self.connect(".socket2.sock")?;
        let handle = socket
            .try_clone()
            .map_err(|error| InputError::os("watching Hyprland", error))?;
        let watcher = Self {
            directory: self.directory.clone(),
        };
        let first = self.current()?;
        let (mut publisher, events) = events(move || {
            // Ends the thread's read.
            let _ = handle.shutdown(Shutdown::Both);
        });
        publisher.publish(first);
        std::thread::Builder::new()
            .name("deck-hyprland".into())
            .spawn(move || {
                // Titles are cut at commas and may have broken bytes, so lines are only a hint.
                for line in BufReader::new(socket).split(b'\n') {
                    let Ok(line) = line else { break };
                    if !concerns_focus(&line) {
                        continue;
                    }
                    match watcher.current() {
                        Ok(window) => {
                            if !publisher.publish(window) {
                                break;
                            }
                        }
                        Err(error) => log::debug!("could not ask Hyprland: {error}"),
                    }
                }
            })
            .map_err(|error| InputError::os("starting the window watcher", error))?;
        Ok(events)
    }
}

/// Whether an event can change the focused window, its title or whether it is full screen.
fn concerns_focus(line: &[u8]) -> bool {
    [
        &b"activewindow>>"[..],
        b"windowtitle>>",
        b"closewindow>>",
        b"fullscreen>>",
    ]
    .iter()
    .any(|event| line.starts_with(event))
}

fn parse(answer: &str) -> Result<Option<FocusedWindow>> {
    let window: ActiveWindow =
        serde_json::from_str(answer).map_err(|error| InputError::service(SERVICE, error))?;
    Ok(window.describe())
}

/// The answer to `clients`.
fn parse_all(answer: &str) -> Result<Vec<FocusedWindow>> {
    let windows: Vec<ActiveWindow> =
        serde_json::from_str(answer).map_err(|error| InputError::service(SERVICE, error))?;
    let windows = windows.into_iter();
    // Hyprland also lists windows that are about to appear, which have no class yet.
    Ok(windows
        .filter(|window| window.mapped != Some(false))
        .filter_map(ActiveWindow::describe)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;

    #[test]
    fn answers_are_read() {
        let window = parse(
            r#"{"address":"0x55","mapped":true,"at":[1,2],"class":"kitty","title":"a, b","pid":-1,
                "initialClass":"kitty"}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!((window.app_id.as_str(), window.pid), ("kitty", None));
        assert_eq!(window.title, "a, b");
        assert_eq!(window.id.as_deref(), Some("0x55"));
        assert_eq!(parse("{}").unwrap(), None);
        assert!(parse("unknown request").is_err());
    }

    #[test]
    fn maximized_is_not_full_screen() {
        let told = |fields: &str| {
            let answer = format!(r#"{{"address":"0x1"{fields}}}"#);
            parse(&answer).unwrap().unwrap().fullscreen
        };
        assert_eq!(told(""), None);
        let modes = [0, 1, 2, 3].map(|mode| told(&format!(r#","fullscreen":{mode}"#)));
        assert_eq!(modes, [false, false, true, true].map(Some));
        let old =
            |any: bool, mode| told(&format!(r#","fullscreen":{any},"fullscreenMode":{mode}"#));
        assert_eq!(old(true, 0), Some(true));
        assert_eq!(old(true, 1), Some(false));
        assert_eq!(old(false, 0), Some(false));
        assert!(concerns_focus(b"fullscreen>>1"));
    }

    #[test]
    fn open_windows_are_listed() {
        let directory = tempfile::tempdir().unwrap();
        let questions = UnixListener::bind(directory.path().join(".socket.sock")).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = questions.accept().unwrap();
            let mut request = [0; 9];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"j/clients");
            let answer = br#"[{"address":"0x1","mapped":true,"class":"firefox","title":"Home"},
                {"address":"0x2","mapped":false,"class":"","title":""},
                {"address":"0x3","class":"kitty","title":"sh","pid":-1}]"#;
            stream.write_all(answer).unwrap();
        });
        let watcher = HyprlandWatcher {
            directory: directory.path().into(),
        };
        let windows = watcher.windows().unwrap();
        let names: Vec<_> = windows.iter().map(|window| &window.app_id[..]).collect();
        assert_eq!(names, ["firefox", "kitty"]);
        server.join().unwrap();
        assert!(parse_all("unknown request").is_err());
    }

    #[test]
    fn events_lead_to_new_answers() {
        let directory = tempfile::tempdir().unwrap();
        let answers = Arc::new(parking_lot::Mutex::new("{}".to_owned()));
        let questions = UnixListener::bind(directory.path().join(".socket.sock")).unwrap();
        let shared = answers.clone();
        std::thread::spawn(move || {
            for stream in questions.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 14];
                stream.read_exact(&mut request).unwrap();
                assert_eq!(&request, b"j/activewindow");
                stream.write_all(shared.lock().as_bytes()).unwrap();
            }
        });
        let events = UnixListener::bind(directory.path().join(".socket2.sock")).unwrap();

        let watcher = HyprlandWatcher {
            directory: directory.path().into(),
        };
        let stream = watcher.watch().unwrap();
        let (mut events, _) = events.accept().unwrap();
        assert_eq!(stream.recv(), Ok(None));

        *answers.lock() = r#"{"address":"0x1","class":"firefox","title":"Home"}"#.into();
        events
            .write_all(b"workspace>>2\nactivewindow>>firefox,Home\n")
            .unwrap();
        let window = stream.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(window.unwrap().title, "Home");

        // Dropping the stream closes the connection.
        drop(stream);
        let mut rest = Vec::new();
        assert_eq!(events.read_to_end(&mut rest).unwrap(), 0);
    }
}
