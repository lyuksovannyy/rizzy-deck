//! A connection to the sound server, for questions and for opening streams.

use super::sys;
use crate::error::AudioError;
use pulseaudio::protocol::{self, Command, CommandReply, Prop, Props, ProtocolError, PulseError};
use std::ffi::OsString;
use std::io::{Cursor, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// How long the server may take for an answer.
pub const TIMEOUT: Duration = Duration::from_secs(3);
/// The channel of messages that are not audio.
pub const CONTROL: u32 = u32::MAX;
/// The length of a cookie.
const COOKIE: usize = 256;
/// No answer is longer than this; it is what the server accepts, too.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

pub struct Connection {
    pub socket: UnixStream,
    pub version: u16,
    next_seq: u32,
}

impl Connection {
    /// Connects to the user's server and introduces the application.
    pub fn open() -> Result<Self, AudioError> {
        let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let path = socket_path(env)?;
        let socket = UnixStream::connect(&path).map_err(|error| {
            AudioError::HostUnavailable(format!("the sound server at {}: {error}", path.display()))
        })?;
        for set in [UnixStream::set_read_timeout, UnixStream::set_write_timeout] {
            set(&socket, Some(TIMEOUT))?;
        }
        let mut this = Self {
            socket,
            version: protocol::MAX_VERSION,
            next_seq: 0,
        };
        let auth = protocol::AuthParams {
            version: protocol::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: cookie(env),
        };
        let reply: protocol::AuthReply = this.ask(&Command::Auth(auth))?;
        this.version = this.version.min(reply.version);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, c"Rizzy Deck");
        props.set(Prop::ApplicationIconName, c"rizzy-deck");
        props.set(Prop::ApplicationProcessBinary, c"rizzy-deck");
        if let Ok(id) = std::ffi::CString::new(std::process::id().to_string()) {
            props.set(Prop::ApplicationProcessId, id);
        }
        let _: protocol::SetClientNameReply = this.ask(&Command::SetClientName(props))?;
        Ok(this)
    }

    /// Sends a command and returns its number, which the answer will have as well.
    pub fn send(&mut self, command: &Command) -> Result<u32, AudioError> {
        self.next_seq = self.next_seq.wrapping_add(1);
        let mut message = Vec::new();
        protocol::write_command_message(&mut message, self.next_seq, command, self.version)
            .map_err(convert_error)?;
        self.socket.write_all(&message).map_err(broken)?;
        Ok(self.next_seq)
    }

    /// Sends a command and waits for the [answer](Self::answer).
    pub fn ask<T: CommandReply>(&mut self, command: &Command) -> Result<T, AudioError> {
        let seq = self.send(command)?;
        self.answer(seq)
    }

    /// Waits for the answer to a command that was sent. What else arrives until then is dropped, such
    /// as the first audio of a recording.
    pub fn answer<T: CommandReply>(&mut self, seq: u32) -> Result<T, AudioError> {
        loop {
            let message = self.message()?;
            // The number of the channel comes after the length.
            if message[4..8] != CONTROL.to_be_bytes() {
                continue;
            }
            let Some((tag, answers)) = peek(&message[protocol::DESCRIPTOR_SIZE..]) else {
                continue;
            };
            if answers != seq {
                continue;
            }
            return read_answer(tag, &message, self.version);
        }
    }

    /// One message with its descriptor.
    fn message(&mut self) -> Result<Vec<u8>, AudioError> {
        let mut message = vec![0; protocol::DESCRIPTOR_SIZE];
        self.socket.read_exact(&mut message).map_err(broken)?;
        let length = u32::from_be_bytes([message[0], message[1], message[2], message[3]]) as usize;
        if length > MAX_MESSAGE {
            return Err(AudioError::Backend("a message of absurd length".into()));
        }
        message.resize(protocol::DESCRIPTOR_SIZE + length, 0);
        self.socket
            .read_exact(&mut message[protocol::DESCRIPTOR_SIZE..])
            .map_err(broken)?;
        Ok(message)
    }
}

/// Reads the answer to a command from a whole message, of which [`peek`] told the tag.
pub fn read_answer<T: CommandReply>(
    tag: u32,
    message: &[u8],
    version: u16,
) -> Result<T, AudioError> {
    let body = &mut Cursor::new(message);
    if tag == TAG_ERROR {
        return Err(match protocol::read_command_message(body, version) {
            Ok((_, Command::Error(error))) => convert_pulse(error),
            Ok(_) => AudioError::Backend("an answer without a meaning".into()),
            Err(error) => convert_error(error),
        });
    }
    let reply = protocol::read_reply_message(body, version);
    reply.map(|(_, reply)| reply).map_err(convert_error)
}

pub const TAG_ERROR: u32 = protocol::CommandTag::Error as u32;
pub const TAG_REPLY: u32 = protocol::CommandTag::Reply as u32;

/// The command and the number at the start of a control message: two tagged integers.
pub fn peek(body: &[u8]) -> Option<(u32, u32)> {
    let number = |at: usize| {
        let bytes = body.get(at..at + 5)?;
        (bytes[0] == b'L').then(|| u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]))
    };
    Some((number(0)?, number(5)?))
}

/// Where the server listens, looked up as libpulse does. Servers on other computers are not
/// supported.
fn socket_path(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, AudioError> {
    if let Some(server) = env("PULSE_SERVER") {
        let server = server.to_string_lossy().into_owned();
        // A list of addresses, each perhaps with the name of its machine in braces.
        let local = server.split_whitespace().find_map(|address| {
            let address = match address.strip_prefix('{') {
                Some(rest) => rest.split_once('}')?.1,
                None => address,
            };
            let path = address.strip_prefix("unix:").unwrap_or(address);
            path.starts_with('/').then(|| PathBuf::from(path))
        });
        return local.ok_or_else(|| {
            AudioError::HostUnavailable(format!(
                "PULSE_SERVER is {server}, and only servers on this computer are supported"
            ))
        });
    }
    if let Some(dir) = env("PULSE_RUNTIME_PATH") {
        return Ok(PathBuf::from(dir).join("native"));
    }
    let runtime = env("XDG_RUNTIME_DIR").map_or_else(
        || PathBuf::from(format!("/run/user/{}", sys::user_id())),
        PathBuf::from,
    );
    Ok(runtime.join("pulse/native"))
}

/// The secret that shows the server who is asking, looked up as libpulse does. Without one libpulse
/// sends zeros, which the server accepts from the same user.
fn cookie(env: impl Fn(&str) -> Option<OsString>) -> Vec<u8> {
    let home = env("HOME").map(PathBuf::from);
    let config = env("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .into_iter()
        .chain(home.iter().map(|home| home.join(".config")))
        .map(|dir| dir.join("pulse/cookie"));
    env("PULSE_COOKIE")
        .map(PathBuf::from)
        .into_iter()
        .chain(config)
        .chain(home.iter().map(|home| home.join(".pulse-cookie")))
        .find_map(|path| {
            std::fs::read(path)
                .ok()
                .filter(|cookie| cookie.len() == COOKIE)
        })
        .unwrap_or_else(|| vec![0; COOKIE])
}

fn broken(error: std::io::Error) -> AudioError {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    match error.kind() {
        TimedOut | WouldBlock => AudioError::Timeout("waiting for the sound server"),
        _ => AudioError::HostUnavailable(format!("the sound server hung up: {error}")),
    }
}

pub fn convert_error(error: ProtocolError) -> AudioError {
    match error {
        ProtocolError::Io(error) => broken(error),
        ProtocolError::ServerError(error) => convert_pulse(error),
        ProtocolError::Timeout => AudioError::Timeout("waiting for the sound server"),
        error => AudioError::Backend(error.to_string()),
    }
}

fn convert_pulse(error: PulseError) -> AudioError {
    match error {
        PulseError::AccessDenied | PulseError::AuthKey => AudioError::PermissionDenied {
            hint: "the sound server refused this program; its cookie file \
                   (~/.config/pulse/cookie) may belong to another server"
                .into(),
        },
        PulseError::Busy => AudioError::DeviceBusy,
        PulseError::NotSupported => {
            AudioError::UnsupportedFormat("the sound server refused the stream".into())
        }
        error => AudioError::Backend(format!("the sound server says: {error:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        |name| {
            let found = vars.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).into())
        }
    }

    #[test]
    fn the_server_is_found_as_by_other_programs() {
        let path = |vars: &[(&str, &str)]| socket_path(env(vars));
        assert_eq!(
            path(&[("XDG_RUNTIME_DIR", "/run/me")]).unwrap(),
            PathBuf::from("/run/me/pulse/native")
        );
        for server in ["unix:/a/b", "/a/b", "{abc}unix:/a/b tcp:host:4713"] {
            let found = path(&[("PULSE_SERVER", server), ("XDG_RUNTIME_DIR", "/run/me")]);
            assert_eq!(found.unwrap(), PathBuf::from("/a/b"), "{server}");
        }
        assert!(path(&[("PULSE_SERVER", "tcp:host:4713")]).is_err());
        assert_eq!(
            path(&[("PULSE_RUNTIME_PATH", "/p")]).unwrap(),
            PathBuf::from("/p/native")
        );
    }

    #[test]
    fn the_cookie_is_found_as_by_libpulse() {
        let dir = tempfile::tempdir().unwrap();
        let place = |path: &str, byte: u8, length: usize| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![byte; length]).unwrap();
            path.to_str().unwrap().to_owned()
        };
        let home = dir.path().join("home").to_str().unwrap().to_owned();
        let xdg = dir.path().join("xdg").to_str().unwrap().to_owned();
        let vars = [("HOME", &*home), ("XDG_CONFIG_HOME", &*xdg)];
        // Nothing anywhere: zeros, which the server accepts, and not an empty one, which it refuses.
        assert_eq!(cookie(env(&vars)), vec![0; COOKIE]);
        place("home/.pulse-cookie", 1, COOKIE);
        assert_eq!(cookie(env(&vars))[0], 1);
        place("home/.config/pulse/cookie", 2, COOKIE);
        assert_eq!(cookie(env(&vars))[0], 2);
        place("xdg/pulse/cookie", 3, COOKIE);
        assert_eq!(cookie(env(&vars))[0], 3);
        let own = place("own", 4, COOKIE);
        let vars = [vars[0], vars[1], ("PULSE_COOKIE", &*own)];
        assert_eq!(cookie(env(&vars))[0], 4);
        // A damaged file is passed over.
        place("own", 5, 7);
        assert_eq!(cookie(env(&vars))[0], 3);
    }

    #[test]
    fn control_messages_tell_what_they_answer() {
        let mut message = Vec::new();
        protocol::write_command_message(&mut message, 77, &Command::GetSinkInfoList, 35).unwrap();
        let (tag, seq) = peek(&message[protocol::DESCRIPTOR_SIZE..]).unwrap();
        assert_eq!(
            (tag, seq),
            (protocol::CommandTag::GetSinkInfoList as u32, 77)
        );
        assert_eq!(peek(&[b'L', 0, 0]), None);
    }
}
