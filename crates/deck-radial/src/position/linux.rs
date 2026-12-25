//! Picks the source for the desktop.

use super::kwin::Kwin;
use super::{Located, Screen};
use crate::geometry::{Point, Rect};
use deck_core::serde_json::{self, Value};
use std::io::{self, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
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

    pub fn locate(&mut self) -> Option<Located> {
        match &self.desktop {
            Desktop::Unknown => None,
            Desktop::Hyprland(socket) => {
                let ask = |question| {
                    ask_hyprland(socket, question)
                        .inspect_err(|error| log::warn!("asking Hyprland: {error}"))
                        .ok()
                };
                let pointer = parse_position(&ask("cursorpos")?)?;
                let screens = ask("j/monitors").map(|text| parse_monitors(&text));
                let mut screens = screens.unwrap_or_default().into_iter();
                Some(Located {
                    pointer,
                    screen: screens.find(|screen| screen.bounds.contains(pointer)),
                })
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
                    Ok(located) => {
                        self.kwin = Some(kwin);
                        Some(located)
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
                let pointer = Point::new(reply.root_x.into(), reply.root_y.into());
                Some(Located::new(pointer))
            }
        }
    }
}

fn ask_hyprland(socket: &Path, question: &str) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(ANSWER_WITHIN))?;
    stream.set_write_timeout(Some(ANSWER_WITHIN))?;
    stream.write_all(question.as_bytes())?;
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

/// The screens in the answer to "j/monitors". Hyprland gives their place in logical pixels, but
/// their size in physical ones and before rotation.
fn parse_monitors(text: &str) -> Vec<Screen> {
    let answer: Value = serde_json::from_str(text).unwrap_or_default();
    let monitors = answer.as_array().map(Vec::as_slice).unwrap_or_default();
    (monitors.iter())
        .filter_map(|monitor| {
            let number = |key: &str| monitor.get(key)?.as_f64();
            let scale = number("scale").filter(|scale| *scale > 0.0)?;
            let (width, height) = (number("width")? / scale, number("height")? / scale);
            let is_turned = number("transform").is_some_and(|turn| turn % 2.0 == 1.0);
            let (width, height) = if is_turned {
                (height, width)
            } else {
                (width, height)
            };
            Some(Screen {
                name: monitor.get("name")?.as_str()?.to_owned(),
                bounds: Rect::new(number("x")?, number("y")?, width, height),
            })
        })
        .collect()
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
        let answer = ask_hyprland(&path, "cursorpos").unwrap();
        assert_eq!(parse_position(&answer), Some(Point::new(-120.0, 540.0)));
        assert_eq!(&server.join().unwrap(), b"cursorpos");
        assert_eq!(parse_position("unknown request"), None);
        assert_eq!(parse_position("NaN, 1"), None);
    }

    #[test]
    fn hyprland_screens_are_in_logical_pixels() {
        let answer = r#"[
            {"name": "DP-1", "x": 0, "y": 0, "width": 3840, "height": 2160, "scale": 1.5,
             "transform": 0},
            {"name": "HDMI-A-1", "x": 2560, "y": -200, "width": 1920, "height": 1080, "scale": 1.0,
             "transform": 1},
            {"name": "broken"}
        ]"#;
        let screens = parse_monitors(answer);
        assert_eq!(screens.len(), 2);
        assert_eq!(screens[0].bounds, Rect::new(0.0, 0.0, 2560.0, 1440.0));
        assert_eq!(screens[1].bounds, Rect::new(2560.0, -200.0, 1080.0, 1920.0));
        assert_eq!(screens[1].name, "HDMI-A-1");
        assert_eq!(parse_monitors("unknown request"), []);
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
