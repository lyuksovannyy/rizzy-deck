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

    fn connect(&self, socket: &str) -> Result<UnixStream> {
        let path = self.directory.join(socket);
        UnixStream::connect(&path)
            .map_err(|error| InputError::os(format!("connecting to {}", path.display()), error))
    }

    fn ask(&self, question: &str) -> Result<String> {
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

/// Whether an event can change the focused window or its title.
fn concerns_focus(line: &[u8]) -> bool {
    [&b"activewindow>>"[..], b"windowtitle>>", b"closewindow>>"]
        .iter()
        .any(|event| line.starts_with(event))
}

fn parse(answer: &str) -> Result<Option<FocusedWindow>> {
    let window: ActiveWindow =
        serde_json::from_str(answer).map_err(|error| InputError::service(SERVICE, error))?;
    Ok((!window.address.is_empty())
        .then(|| with_process(window.class, window.title, u32::try_from(window.pid).ok())))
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
        assert_eq!(parse("{}").unwrap(), None);
        assert!(parse("unknown request").is_err());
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
