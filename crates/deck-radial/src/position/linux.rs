//! Picks the source for the desktop.

use super::kwin::Kwin;
use crate::geometry::Point;
use std::io::{self, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

/// How long a desktop may take to answer.
pub const ANSWER_WITHIN: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Desktop {
    Kde,
    Hyprland(PathBuf),
    X11,
    Unknown,
}

impl Desktop {
    fn find(get: impl Fn(&str) -> Option<String>) -> Self {
        let get = |name: &str| get(name).filter(|value| !value.is_empty());
        let is_wayland = get("WAYLAND_DISPLAY").is_some()
            || get("XDG_SESSION_TYPE").as_deref() == Some("wayland");
        if !is_wayland {
            // On Xwayland the answer would be where the pointer last was over an X11 window.
            return get("DISPLAY").map_or(Self::Unknown, |_| Self::X11);
        }
        if let Some(signature) = get("HYPRLAND_INSTANCE_SIGNATURE") {
            let run = PathBuf::from(get("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".to_owned()));
            return Self::Hyprland(run.join("hypr").join(signature).join(".socket.sock"));
        }
        let desktop = get("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_lowercase();
        if desktop.split(':').any(|name| name == "kde") {
            Self::Kde
        } else {
            Self::Unknown
        }
    }
}

pub struct Source {
    desktop: Desktop,
    kwin: Option<Kwin>,
    x11: Option<(RustConnection, u32)>,
}

impl Source {
    pub fn new() -> Self {
        Self {
            desktop: Desktop::find(|name| std::env::var(name).ok()),
            kwin: None,
            x11: None,
        }
    }

    pub fn is_supported(&self) -> bool {
        self.desktop != Desktop::Unknown
    }

    pub fn locate(&mut self) -> Option<Point> {
        match &self.desktop {
            Desktop::Unknown => None,
            Desktop::Hyprland(socket) => {
                let answer = ask_hyprland(socket);
                let answer = answer.inspect_err(|error| log::warn!("asking Hyprland: {error}"));
                parse_position(&answer.ok()?)
            }
            Desktop::Kde => {
                if self.kwin.is_none() {
                    self.kwin = Kwin::connect()
                        .inspect_err(|error| log::warn!("asking KWin for the pointer: {error}"))
                        .ok();
                }
                // Dropped after an error, so that the next menu starts afresh.
                let kwin = self.kwin.take()?;
                match kwin.locate() {
                    Ok(position) => {
                        self.kwin = Some(kwin);
                        Some(position)
                    }
                    Err(error) => {
                        log::warn!("asking KWin for the pointer: {error}");
                        None
                    }
                }
            }
            Desktop::X11 => {
                if self.x11.is_none() {
                    let (connection, screen) = x11rb::connect(None)
                        .inspect_err(|error| log::warn!("asking X11 for the pointer: {error}"))
                        .ok()?;
                    let root = connection.setup().roots.get(screen)?.root;
                    self.x11 = Some((connection, root));
                }
                let (connection, root) = self.x11.take()?;
                let reply = connection.query_pointer(root).ok()?.reply().ok()?;
                self.x11 = Some((connection, root));
                Some(Point::new(reply.root_x.into(), reply.root_y.into()))
            }
        }
    }
}

fn ask_hyprland(socket: &PathBuf) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(ANSWER_WITHIN))?;
    stream.set_write_timeout(Some(ANSWER_WITHIN))?;
    stream.write_all(b"cursorpos")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    Ok(answer)
}

/// "1920, 540"
pub fn parse_position(text: &str) -> Option<Point> {
    let (x, y) = text.split_once(',')?;
    let point = Point::new(x.trim().parse().ok()?, y.trim().parse().ok()?);
    point.is_finite().then_some(point)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn desktop(variables: &[(&str, &str)]) -> Desktop {
        Desktop::find(|name| {
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn xwayland_is_not_asked() {
        assert_eq!(desktop(&[("DISPLAY", ":0")]), Desktop::X11);
        let gnome = [
            ("DISPLAY", ":0"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
        ];
        assert_eq!(desktop(&gnome), Desktop::Unknown);
        let kde = [
            ("XDG_SESSION_TYPE", "wayland"),
            ("XDG_CURRENT_DESKTOP", "KDE"),
        ];
        assert_eq!(desktop(&kde), Desktop::Kde);
        let hyprland = [
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("XDG_RUNTIME_DIR", "/run/user/1"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "abc"),
        ];
        assert_eq!(
            desktop(&hyprland),
            Desktop::Hyprland("/run/user/1/hypr/abc/.socket.sock".into())
        );
        assert_eq!(desktop(&[]), Desktop::Unknown);
    }

    #[test]
    fn hyprland_is_asked_over_its_socket() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut question = [0; 9];
            stream.read_exact(&mut question).unwrap();
            stream.write_all(b"-120, 540").unwrap();
            question
        });
        let answer = ask_hyprland(&path).unwrap();
        assert_eq!(parse_position(&answer), Some(Point::new(-120.0, 540.0)));
        assert_eq!(&server.join().unwrap(), b"cursorpos");
        assert_eq!(parse_position("unknown request"), None);
        assert_eq!(parse_position("NaN, 1"), None);
    }

    #[test]
    #[ignore = "needs a desktop that says where the pointer is"]
    fn the_desktop_says_where_the_pointer_is() {
        let mut source = Source::new();
        for _ in 0..3 {
            let start = std::time::Instant::now();
            println!("{:?} after {:?}", source.locate(), start.elapsed());
        }
        assert!(source.locate().is_some());
    }
}
