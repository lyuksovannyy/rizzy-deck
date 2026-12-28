//! One instance per user, controlled by the processes started after it.
//!
//! The first process locks a file in the state directory for as long as it lives; the operating
//! system releases the lock however the process ends. It then listens on a local socket (a named
//! pipe on Windows). A later process finds the lock taken, sends its [`RemoteCommand`] as one line
//! of JSON and gets one line back.
//!
//! Everybody on a Windows computer can take the name of a pipe before the deck does, and would then
//! get the commands. So the name there is a new random one each time, and stands in a file that only
//! this user can read; without that file a later process waits.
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

/// How long a client waits for a process that is quitting, which completes recordings first.
const QUIT_TIMEOUT: Duration = Duration::from_secs(20);

/// How long it waits between two tries.
const RETRY: Duration = Duration::from_millis(20);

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
    /// The command is longer than [`MAX_MESSAGE`].
    #[error("these are too many files to open at once")]
    TooLong,
    /// The running instance is about to end, so another one can take its place in a moment.
    #[error("the running rizzy-deck is quitting")]
    Quitting,
    /// The command was refused or failed.
    #[error("{0}")]
    Refused(String),
}

/// Why the running instance did not carry out a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// It is quitting.
    Quitting,
    /// It did not work. The text is for the user.
    Failed(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_quitting: bool,
}

impl From<Result<(), Refusal>> for Reply {
    fn from(result: Result<(), Refusal>) -> Self {
        match result {
            Ok(()) => Self::default(),
            Err(Refusal::Quitting) => Self {
                error: Some(IpcError::Quitting.to_string()),
                is_quitting: true,
            },
            Err(Refusal::Failed(error)) => Self {
                error: Some(error),
                is_quitting: false,
            },
        }
    }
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
        Ok(()) => {
            // The name that a crash left behind is free for anybody to take.
            #[cfg(not(unix))]
            pipe::forget(paths);
            Ok(Some(Instance {
                _lock: lock,
                paths: paths.clone(),
            }))
        }
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(source)) => Err(fail(source)),
    }
}

/// What became of a command line.
#[derive(Debug)]
pub enum Reached {
    /// No other process runs, and this one is the instance now.
    Alone(Instance),
    /// The running instance has carried out the command.
    Answered,
}

/// Becomes the instance for `paths`, or has the one that runs carry out `command`. One that is just quitting is
/// waited for, so that a file is not lost that is opened while the last window closes.
pub fn claim_or_send(
    paths: &Paths,
    command: impl FnOnce() -> RemoteCommand,
) -> Result<Reached, IpcError> {
    if let Some(instance) = claim(paths)? {
        return Ok(Reached::Alone(instance));
    }
    let command = command();
    let begun = Instant::now();
    loop {
        let (error, limit) = match send(paths, &command) {
            Ok(()) => return Ok(Reached::Answered),
            Err(error @ IpcError::Connect(_)) => (error, CONNECT_TIMEOUT),
            Err(error @ IpcError::Quitting) => (error, QUIT_TIMEOUT),
            Err(error) => return Err(error),
        };
        if begun.elapsed() >= limit {
            return Err(error);
        }
        thread::sleep(RETRY);
        if let Some(instance) = claim(paths)? {
            return Ok(Reached::Alone(instance));
        }
    }
}

impl Instance {
    /// Answers later processes on a background thread. `handler` runs on a thread of its own for
    /// each command and may block; the text of its error is shown to the user of that process.
    pub fn serve(
        &self,
        handler: impl Fn(RemoteCommand) -> Result<(), Refusal> + Send + Sync + 'static,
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

type Handler = dyn Fn(RemoteCommand) -> Result<(), Refusal> + Send + Sync;

fn answer(stream: Stream, handler: &Handler) {
    let result = (|| -> io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.by_ref().take(MAX_MESSAGE).read_line(&mut line)?;
        let result = match serde_json::from_str(&line) {
            Ok(command) => {
                log::debug!("ipc: {}", describe(&command));
                handler(command)
            }
            Err(error) => Err(Refusal::Failed(format!("not understood: {error}"))),
        };
        write_line(reader.get_mut(), &Reply::from(result))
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
        // Their names are the business of the user.
        RemoteCommand::Open { files, .. } => match files.len() {
            1 => "open with 1 file".to_owned(),
            count => format!("open with {count} files"),
        },
        RemoteCommand::TogglePalette => "toggle-palette".to_owned(),
        RemoteCommand::Show => "show".to_owned(),
        RemoteCommand::StartDeck => "start-deck".to_owned(),
        RemoteCommand::Hide => "hide".to_owned(),
        RemoteCommand::Quit => "quit".to_owned(),
    }
}

/// Sends `command` to the running instance and waits until it was carried out. [`IpcError::Connect`] if nobody
/// listens, as while the instance is starting: [`claim_or_send`] tries again then.
pub fn send(paths: &Paths, command: &RemoteCommand) -> Result<(), IpcError> {
    let message = line_of(command)?;
    if message.len() as u64 > MAX_MESSAGE {
        return Err(IpcError::TooLong);
    }
    let mut stream = name(paths)
        .and_then(Stream::connect)
        .map_err(IpcError::Connect)?;
    // The command may open a window there, and only this process was started by the user.
    #[cfg(windows)]
    match stream.peer_creds() {
        Ok(peer) => {
            if let Some(pid) = peer.pid() {
                crate::system::foreground::pass_to(pid);
            }
        }
        Err(error) => log::debug!("the running deck cannot be let to the front: {error}"),
    }
    let mut line = String::new();
    write(&mut stream, &message)
        .and_then(|()| {
            BufReader::new(stream)
                .take(MAX_MESSAGE)
                .read_line(&mut line)
        })
        // It was there a moment ago.
        .map_err(|_| IpcError::Quitting)?;
    if line.is_empty() {
        return Err(IpcError::Quitting);
    }
    match serde_json::from_str::<Reply>(&line)? {
        Reply {
            is_quitting: true, ..
        } => Err(IpcError::Quitting),
        Reply {
            error: Some(error), ..
        } => Err(IpcError::Refused(error)),
        Reply { error: None, .. } => Ok(()),
    }
}

fn line_of(message: &impl Serialize) -> serde_json::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    Ok(line)
}

fn write_line(stream: &mut Stream, message: &impl Serialize) -> io::Result<()> {
    write(stream, &line_of(message)?)
}

fn write(stream: &mut Stream, line: &[u8]) -> io::Result<()> {
    stream.write_all(line)?;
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
    use interprocess::local_socket::GenericNamespaced;
    let name = pipe::new_name();
    let ns_name = name.clone().to_ns_name::<GenericNamespaced>()?;
    // The default access of a named pipe lets only this user (and administrators) write to it.
    let listener = ListenerOptions::new().name(ns_name).create_sync()?;
    pipe::publish(paths, &name)?;
    Ok(listener)
}

#[cfg(unix)]
fn name(paths: &Paths) -> io::Result<Name<'static>> {
    use interprocess::local_socket::GenericFilePath;
    socket_path(paths).to_fs_name::<GenericFilePath>()
}

#[cfg(not(unix))]
fn name(paths: &Paths) -> io::Result<Name<'static>> {
    use interprocess::local_socket::GenericNamespaced;
    pipe::read(paths)?.to_ns_name::<GenericNamespaced>()
}

/// The name of the pipe on Windows, in a file of the state directory.
#[cfg(any(not(unix), test))]
mod pipe {
    use super::*;
    use std::hash::{BuildHasher as _, RandomState};

    const PREFIX: &str = "rizzy-deck-";

    fn file(paths: &Paths) -> PathBuf {
        paths.state_dir.join("ipc.name")
    }

    /// A name that nobody can guess.
    pub fn new_name() -> String {
        // The keys of the hasher come from the random numbers of the system.
        let random = || RandomState::new().hash_one(std::process::id());
        format!("{PREFIX}{:016x}{:016x}", random(), random())
    }

    pub fn publish(paths: &Paths, name: &str) -> io::Result<()> {
        deck_core::fs::write_atomic(file(paths), name.as_bytes()).map_err(io::Error::other)
    }

    pub fn read(paths: &Paths) -> io::Result<String> {
        let name = std::fs::read_to_string(file(paths))?;
        let is_ours = name
            .strip_prefix(PREFIX)
            .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit()));
        if is_ours {
            Ok(name)
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }

    pub fn forget(paths: &Paths) {
        let file = file(paths);
        if let Err(error) = std::fs::remove_file(&file)
            && error.kind() != io::ErrorKind::NotFound
        {
            log::warn!("cannot remove {}: {error}", file.display());
        }
    }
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
#[cfg(unix)]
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
    use crate::cli::SentPath;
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
    fn the_name_of_a_pipe_cannot_be_guessed() {
        let (_dir, paths) = temporary();
        assert_eq!(
            pipe::read(&paths).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let name = pipe::new_name();
        assert_ne!(name, pipe::new_name());
        pipe::publish(&paths, &name).unwrap();
        assert_eq!(pipe::read(&paths).unwrap(), name);
        for other in ["", "rizzy-deck-1", "other-0123456789abcdef0123456789abcdef"] {
            pipe::publish(&paths, other).unwrap();
            assert!(pipe::read(&paths).is_err(), "{other}");
        }
        pipe::forget(&paths);
        assert!(pipe::read(&paths).is_err());
        pipe::forget(&paths);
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
                    Err(Refusal::Failed("no window".into()))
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
        let file = SentPath("/home/you/secret.png".into());
        let open = |files| RemoteCommand::Open {
            files,
            activation: Some("a token".into()),
        };
        assert_eq!(describe(&open(vec![file.clone()])), "open with 1 file");
        assert_eq!(describe(&open(vec![file; 3])), "open with 3 files");
    }

    #[test]
    fn a_message_that_is_too_long_is_not_sent() {
        let (_dir, paths) = temporary();
        let files = vec![SentPath("/home/you/a.png".into()); 100_000];
        // Without waiting for anybody who listens.
        let error = send(
            &paths,
            &RemoteCommand::Open {
                files,
                activation: None,
            },
        );
        assert!(matches!(error, Err(IpcError::TooLong)));
    }

    #[test]
    fn a_client_waits_for_an_instance_that_is_starting() {
        let (_dir, paths) = temporary();
        let instance = claim(&paths).unwrap().unwrap();
        let client = thread::spawn({
            let paths = paths.clone();
            move || claim_or_send(&paths, || RemoteCommand::Show)
        });
        thread::sleep(Duration::from_millis(120));
        instance.serve(|_| Ok(())).unwrap();
        let reached = client.join().unwrap().unwrap();
        assert!(matches!(reached, Reached::Answered));
    }

    #[test]
    fn a_client_takes_the_place_of_an_instance_that_is_quitting() {
        let (_dir, paths) = temporary();
        let instance = claim(&paths).unwrap().unwrap();
        let (tx, asked) = flume::unbounded();
        instance
            .serve(move |command| {
                tx.send(command).unwrap();
                Err(Refusal::Quitting)
            })
            .unwrap();
        let client = thread::spawn({
            let paths = paths.clone();
            move || claim_or_send(&paths, || RemoteCommand::Show)
        });
        assert_eq!(asked.recv(), Ok(RemoteCommand::Show));
        drop(instance);
        let reached = client.join().unwrap().unwrap();
        assert!(matches!(reached, Reached::Alone(_)));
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
