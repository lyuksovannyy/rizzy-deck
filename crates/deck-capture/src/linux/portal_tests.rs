//! The connections to the portal, with a bus and a desktop of their own.

use super::super::LinuxPlatform;
use super::*;
use crate::source::{CaptureSource, SourceSpec};
use deck_core::paths::Paths;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

struct Camera;
#[zbus::interface(name = "org.freedesktop.portal.Camera")]
impl Camera {
    #[zbus(property)]
    fn is_camera_present(&self) -> bool {
        true
    }
}

struct ScreenCast;
#[zbus::interface(name = "org.freedesktop.portal.ScreenCast")]
impl ScreenCast {
    #[zbus(property)]
    fn available_source_types(&self) -> u32 {
        TYPE_MONITOR | TYPE_WINDOW
    }
}

/// Without any services to start: the usual configuration would bring up the real portal.
const BUS: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:path=SOCKET</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#;

struct Bus {
    daemon: Child,
    address: String,
    desktop: Option<Connection>,
}

impl Bus {
    /// Starts a bus with its socket in this folder.
    fn start(folder: &Path) -> Self {
        let (config, socket) = (folder.join("bus.conf"), folder.join("bus"));
        let _ = std::fs::remove_file(&socket);
        let text = BUS.replace("SOCKET", &socket.display().to_string());
        std::fs::write(&config, text).unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // Printed when it listens.
        let output = daemon.stdout.take().unwrap();
        let mut line = String::new();
        BufReader::new(output).read_line(&mut line).unwrap();
        Self {
            daemon,
            address: format!("unix:path={}", socket.display()),
            desktop: None,
        }
    }

    fn with_portal(folder: &Path) -> Self {
        let mut bus = Self::start(folder);
        let desktop = Builder::address(bus.address.as_str())
            .and_then(|b| b.serve_at(OBJECT, Camera))
            .and_then(|b| b.serve_at(OBJECT, ScreenCast))
            .and_then(|b| b.name(BUS_NAME))
            .and_then(Builder::build);
        bus.desktop = Some(desktop.unwrap());
        bus
    }

    fn questions(&self) -> Questions {
        Questions {
            address: Some(self.address.clone()),
            connection: Mutex::default(),
        }
    }

    /// How many connections there were before the one that asks.
    fn connections(&self) -> u32 {
        let connection = connect(Some(&self.address), Duration::from_secs(3)).unwrap();
        let name = connection.unique_name().unwrap().to_string();
        name.rsplit_once('.').unwrap().1.parse().unwrap()
    }

    /// The names of those that are connected now, without the one that asks.
    fn connected(&self) -> usize {
        let connection = connect(Some(&self.address), Duration::from_secs(3)).unwrap();
        let bus = zbus::blocking::fdo::DBusProxy::new(&connection).unwrap();
        let names = bus.list_names().unwrap();
        names.iter().filter(|name| name.starts_with(':')).count() - 1
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

#[test]
fn all_questions_go_over_one_connection() {
    let folder = tempfile::tempdir().unwrap();
    let bus = Bus::with_portal(folder.path());
    let questions = bus.questions();
    let before = bus.connections();
    for _ in 0..20 {
        assert_eq!(questions.camera_present(), Ok(true));
        let targets = questions.screen_targets();
        assert_eq!(targets, Ok(vec![PickTarget::Display, PickTarget::Window]));
    }
    // The one of the questions, and the one that has counted before.
    assert_eq!(bus.connections() - before, 2);
    drop(questions);
    eventually(|| bus.connected() == 1);
}

#[test]
fn all_listings_go_over_one_connection() {
    let folder = tempfile::tempdir().unwrap();
    let bus = Bus::with_portal(folder.path());
    let paths = Paths::with_root(folder.path());
    let platform = LinuxPlatform {
        portal: bus.questions(),
        wayland: true,
        ..LinuxPlatform::new(TokenStore::new(&paths))
    };
    let capture = crate::Capture {
        platform: Arc::new(platform),
        ..crate::Capture::new(&paths)
    };
    let before = bus.connections();
    for _ in 0..5 {
        let listing = capture.sources();
        let is_picker = |s: &&CaptureSource| matches!(s.spec, SourceSpec::Picker { .. });
        assert_eq!(listing.sources.iter().filter(is_picker).count(), 2);
        // Also through a clone, and after that is gone.
        drop(capture.clone());
    }
    // The one of the listings, and the one that has counted before.
    assert_eq!(bus.connections() - before, 2);
    drop(capture);
    eventually(|| bus.connected() == 1);
}

#[test]
fn questions_are_answered_again_after_the_bus_or_the_portal_was_gone() {
    let folder = tempfile::tempdir().unwrap();
    let bus = Bus::with_portal(folder.path());
    let questions = bus.questions();
    assert_eq!(questions.camera_present(), Ok(true));
    drop(bus);
    let gone = |answer| matches!(answer, Err(CaptureError::PortalMissing { .. }));
    assert!(gone(questions.camera_present()));

    let bus = Bus::start(folder.path());
    assert!(gone(questions.camera_present()), "nobody has the name");
    drop(bus);
    let _bus = Bus::with_portal(folder.path());
    assert_eq!(questions.camera_present(), Ok(true));
}

#[test]
fn a_session_hears_the_portal_until_its_connection_ends() {
    let folder = tempfile::tempdir().unwrap();
    let bus = Bus::with_portal(folder.path());
    let portal = Portal::connect_to(Some(&bus.address)).unwrap();
    let desktop = bus.desktop.as_ref().unwrap();
    let session = format!("{OBJECT}/session/1/test");
    let tell = |path: &str| {
        let nobody = None::<&str>;
        desktop
            .emit_signal(nobody, path, SESSION, "Closed", &())
            .unwrap();
    };
    tell("/somewhere/else");
    tell(&session);
    let message = portal.signals.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(message.header().path().unwrap().as_str(), session);

    // The thread ends too: nobody else has the other end of the channel.
    let signals = portal.signals.clone();
    drop(portal);
    let end = signals.recv_timeout(Duration::from_secs(5));
    assert_eq!(end.unwrap_err(), flume::RecvTimeoutError::Disconnected);
    eventually(|| bus.connected() == 1);
}

#[test]
fn only_what_is_of_the_portal_is_passed_on() {
    let signal = |path: &str| {
        let message = Message::signal(path, SESSION, "Closed").unwrap();
        is_of_portal(&message.build(&()).unwrap())
    };
    assert!(signal(OBJECT) && signal(&format!("{OBJECT}/session/1/x")));
    assert!(!signal("/org/freedesktop/portal/desktops") && !signal("/org/freedesktop/DBus"));
}

fn eventually(is_true: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !is_true() {
        assert!(Instant::now() < end, "it did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}
