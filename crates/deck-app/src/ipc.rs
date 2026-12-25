//! One instance per user, controlled by the processes started after it.
//!
//! The first process locks a file in the state directory for as long as it lives; the operating
//! system releases the lock however the process ends. It then listens on a local socket (a named
//! pipe on Windows). A later process finds the lock taken, sends its [`RemoteCommand`] as one line
//! of JSON and gets one line back.
//!
//! The lock, not the socket, decides who is first, so a socket left behind by a crash is harmless.
//! Instances with different directories (see `RIZZY_DECK_HOME`) do not see each other. Not run on
//! Windows or macOS yet.

use crate::cli::RemoteCommand;
use deck_core::paths::Paths;
use deck_core::serde_json;
use interprocess::local_socket::{Listener, ListenerOptions, Name, Stream, prelude::*};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead as _, BufReader, Read, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// The longest message accepted.
const MAX_MESSAGE: u64 = 1024 * 1024;

/// How long a client waits for a process that holds the lock to listen: it may still be starting.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// A failure of the link between two processes.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// The lock file cannot be used.
    #[error("cannot lock {path}: {source}")]
    Lock {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The socket cannot be created.
    #[error("cannot listen for commands: {0}")]
    Listen(#[source] io::Error),
    /// The running instance does not answer.
    #[error("cannot reach the running rizzy-deck: {0}")]
    Connect(#[source] io::Error),
    /// The answer makes no sense.
    #[error("the running rizzy-deck sent an unexpected answer: {0}")]
    Protocol(#[from] serde_json::Error),
    /// The command was refused or failed.
    #[error("{0}")]
    Refused(String),
}

#[derive(Debug, Serialize, Deserialize)]
struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The right to be the only instance, held until dropped.
#[derive(Debug)]
pub struct Instance {
    _lock: File,
    paths: Paths,
}

/// Becomes the instance for `paths`, or returns `None` when another process already is.
pub fn claim(paths: &Paths) -> Result<Option<Instance>, IpcError> {
    let path = paths.state_dir.join("instance.lock");
    let fail = |source| IpcError::Lock {
        path: path.clone(),
        source,
    };
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(fail)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(Instance {
            _lock: lock,
            paths: paths.clone(),
        })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(source)) => Err(fail(source)),
    }
}

impl Instance {
    /// Answers later processes on a background thread. `handler` runs on a thread of its own for
    /// each command and may block; the text of its error is shown to the user of that process.
    pub fn serve(
        &self,
        handler: impl Fn(RemoteCommand) -> Result<(), String> + Send + Sync + 'static,
    ) -> Result<(), IpcError> {
        let listener = listen(&self.paths).map_err(IpcError::Listen)?;
        let handler = Arc::new(handler);
        thread::Builder::new()
            .name("ipc".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let handler = handler.clone();
                    let answer = stream.and_then(|stream| {
                        thread::Builder::new()
                            .name("ipc-client".into())
                            .spawn(move || answer(stream, &*handler))
                    });
                    if let Err(error) = answer {
                        log::warn!("ipc: {error}");
                        // An error that repeats at once must not spin.
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            })
            .map_err(IpcError::Listen)?;
        Ok(())
    }
}

fn answer(stream: Stream, handler: &(dyn Fn(RemoteCommand) -> Result<(), String> + Send + Sync)) {
    let result = (|| -> io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.by_ref().take(MAX_MESSAGE).read_line(&mut line)?;
        let error = match serde_json::from_str(&line) {
            Ok(command) => {
                log::debug!("ipc: {}", describe(&command));
                handler(command).err()
            }
            Err(error) => Some(format!("not understood: {error}")),
        };
        write_line(reader.get_mut(), &Reply { error })
    })();
    if let Err(error) = result {
        log::warn!("ipc: {error}");
    }
}

/// The command for the log. Its arguments may hold what the user wrote, such as a prompt for a
/// language model, so only their size is told.
fn describe(command: &RemoteCommand) -> String {
    match command {
        RemoteCommand::Invoke { id, args } if !args.is_null() => {
            format!("invoke {id} with {} bytes", args.to_string().len())
        }
        RemoteCommand::Invoke { id, .. } => format!("invoke {id}"),
        RemoteCommand::Settings { id: Some(id) } => format!("settings {id}"),
        RemoteCommand::Settings { id: None } => "settings".to_owned(),
        RemoteCommand::TogglePalette => "toggle-palette".to_owned(),
        RemoteCommand::Show => "show".to_owned(),
        RemoteCommand::Hide => "hide".to_owned(),
        RemoteCommand::Quit => "quit".to_owned(),
    }
}

/// Sends `command` to the running instance and waits until it was carried out.
pub fn send(paths: &Paths, command: &RemoteCommand) -> Result<(), IpcError> {
    let give_up = Instant::now() + CONNECT_TIMEOUT;
    let mut stream = loop {
        match name(paths).and_then(Stream::connect) {
            Ok(stream) => break stream,
            Err(error) if Instant::now() >= give_up => return Err(IpcError::Connect(error)),
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    };
    let mut line = String::new();
    write_line(&mut stream, command)
        .and_then(|()| {
            BufReader::new(stream)
                .take(MAX_MESSAGE)
                .read_line(&mut line)
        })
        .map_err(IpcError::Connect)?;
    match serde_json::from_str::<Reply>(&line)?.error {
        Some(error) => Err(IpcError::Refused(error)),
        None => Ok(()),
    }
}

fn write_line(stream: &mut Stream, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

#[cfg(unix)]
fn listen(paths: &Paths) -> io::Result<Listener> {
    use std::os::unix::fs::PermissionsExt as _;
    let path = socket_path(paths);
    // The caller holds the lock, so whoever made this file is gone.
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = ListenerOptions::new().name(name(paths)?).create_sync()?;
    // The directory is private already; this also covers one that is not.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[cfg(not(unix))]
fn listen(paths: &Paths) -> io::Result<Listener> {
    // The default access of a named pipe lets only this user (and administrators) write to it.
    ListenerOptions::new().name(name(paths)?).create_sync()
}

#[cfg(unix)]
fn name(paths: &Paths) -> io::Result<Name<'static>> {
    use interprocess::local_socket::GenericFilePath;
    socket_path(paths).to_fs_name::<GenericFilePath>()
}

#[cfg(not(unix))]
fn name(paths: &Paths) -> io::Result<Name<'static>> {
    use interprocess::local_socket::GenericNamespaced;
    // The state directory is below the user's profile, so its hash tells users apart.
    format!("rizzy-deck-{:016x}", hash(paths)).to_ns_name::<GenericNamespaced>()
}

/// The socket is in the user's private directory for such files. Its path must be short (about 100
/// bytes), so the state directory goes in as a hash.
#[cfg(unix)]
fn socket_path(paths: &Paths) -> PathBuf {
    let runtime_dir = if cfg!(target_os = "macos") {
        // Per user and private on macOS.
        Some(std::env::temp_dir())
    } else {
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
    };
    match runtime_dir.filter(|dir| dir.is_dir()) {
        Some(dir) => dir.join(format!("rizzy-deck-{:016x}.sock", hash(paths))),
        None => paths.state_dir.join("ipc.sock"),
    }
}

/// FNV-1a: unlike the hasher of the standard library, the same in every build.
fn hash(paths: &Paths) -> u64 {
    paths
        .state_dir
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::flume;

    fn temporary() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        paths.create_all().unwrap();
        (dir, paths)
    }

    #[test]
    fn only_one_instance_at_a_time() {
        let (_dir, paths) = temporary();
        let (_other_dir, other) = temporary();
        let first = claim(&paths).unwrap().expect("the first");
        assert!(claim(&paths).unwrap().is_none());
        assert!(claim(&other).unwrap().is_some());
        drop(first);
        assert!(claim(&paths).unwrap().is_some());
    }

    #[test]
    fn a_second_process_controls_the_first() {
        let (_dir, paths) = temporary();
        let instance = claim(&paths).unwrap().unwrap();
        let (tx, rx) = flume::unbounded();
        instance
            .serve(move |command| {
                let refuse = command == RemoteCommand::Hide;
                tx.send(command).unwrap();
                if refuse {
                    Err("no window".into())
                } else {
                    Ok(())
                }
            })
            .unwrap();
        send(&paths, &RemoteCommand::TogglePalette).unwrap();
        assert_eq!(rx.recv().unwrap(), RemoteCommand::TogglePalette);
        let refused = send(&paths, &RemoteCommand::Hide).unwrap_err();
        assert_eq!(refused.to_string(), "no window");
    }

    #[test]
    fn the_log_does_not_get_what_the_user_wrote() {
        let ask = RemoteCommand::Invoke {
            id: "ai.ask".into(),
            args: serde_json::json!({"text": "my secret question"}),
        };
        let line = describe(&ask);
        assert_eq!(line, "invoke ai.ask with 29 bytes");
        let quiet = RemoteCommand::Invoke {
            id: "mixer.open".into(),
            args: serde_json::Value::Null,
        };
        assert_eq!(describe(&quiet), "invoke mixer.open");
    }

    #[test]
    fn a_client_waits_for_an_instance_that_is_starting() {
        let (_dir, paths) = temporary();
        let instance = claim(&paths).unwrap().unwrap();
        let client = thread::spawn({
            let paths = paths.clone();
            move || send(&paths, &RemoteCommand::Show)
        });
        thread::sleep(Duration::from_millis(120));
        instance.serve(|_| Ok(())).unwrap();
        client.join().unwrap().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_left_over_socket_is_replaced() {
        let (_dir, paths) = temporary();
        std::fs::write(socket_path(&paths), "").unwrap();
        let instance = claim(&paths).unwrap().unwrap();
        instance.serve(|_| Ok(())).unwrap();
        send(&paths, &RemoteCommand::Show).unwrap();
        std::fs::remove_file(socket_path(&paths)).unwrap();
    }
}
