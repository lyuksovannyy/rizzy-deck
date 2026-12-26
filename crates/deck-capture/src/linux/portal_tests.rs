//! The connections to the portal, with a bus and a desktop of their own.

use super::super::LinuxPlatform;
use super::*;
use crate::Platform as _;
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

/// What the pretended desktop does with the calls of a session.
#[derive(Default)]
struct Answers {
    /// The codes of `CreateSession`, `SelectSources` and `Start`. Nobody answers one that is `None`.
    codes: Mutex<[Option<u32>; 3]>,
    /// The token that comes with a `Start` of code 0.
    token: Mutex<Option<&'static str>>,
    /// The tokens that came with `SelectSources`.
    sent: Mutex<Vec<Option<String>>>,
    starts: AtomicU32,
    /// The requests that were taken back.
    closed: AtomicU32,
}

struct Request(Arc<Answers>);
#[zbus::interface(name = "org.freedesktop.portal.Request")]
impl Request {
    fn close(&self) {
        self.0.closed.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct ScreenCast(Arc<Answers>);

impl ScreenCast {
    /// The request object, which answers right after the method has returned.
    async fn answer(
        &self,
        connection: &zbus::Connection,
        options: &Results,
        step: usize,
        results: Options<'static>,
    ) -> OwnedObjectPath {
        let token = text(options, "handle_token").unwrap();
        let path = OwnedObjectPath::try_from(format!("{OBJECT}/request/1/{token}")).unwrap();
        let server = connection.object_server();
        server.at(&path, Request(self.0.clone())).await.unwrap();
        if let Some(code) = self.0.codes.lock()[step] {
            let (connection, path) = (Connection::from(connection.clone()), path.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                let nobody = None::<&str>;
                let answer =
                    connection.emit_signal(nobody, &path, REQUEST, "Response", &(code, results));
                answer.unwrap();
            });
        }
        path
    }
}

#[zbus::interface(name = "org.freedesktop.portal.ScreenCast")]
impl ScreenCast {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        5
    }

    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        CURSOR_HIDDEN | CURSOR_EMBEDDED
    }

    async fn create_session(
        &self,
        options: Results,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> OwnedObjectPath {
        let session = format!("{OBJECT}/session/1/test");
        let results = Options::from([("session_handle", session.into())]);
        self.answer(connection, &options, 0, results).await
    }

    async fn select_sources(
        &self,
        _session: OwnedObjectPath,
        options: Results,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> OwnedObjectPath {
        self.0.sent.lock().push(text(&options, "restore_token"));
        self.answer(connection, &options, 1, Options::new()).await
    }

    async fn start(
        &self,
        _session: OwnedObjectPath,
        _parent: String,
        options: Results,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> OwnedObjectPath {
        self.0.starts.fetch_add(1, Ordering::SeqCst);
        let token = *self.0.token.lock();
        let results = token.map(|token| ("restore_token", token.into()));
        self.answer(connection, &options, 2, results.into_iter().collect())
            .await
    }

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
        Self::with_answers(folder, Arc::default())
    }

    fn with_answers(folder: &Path, answers: Arc<Answers>) -> Self {
        let mut bus = Self::start(folder);
        let desktop = Builder::address(bus.address.as_str())
            .and_then(|b| b.serve_at(OBJECT, Camera))
            .and_then(|b| b.serve_at(OBJECT, ScreenCast(answers)))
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

/// A capture whose portal is that of the test, and what is remembered.
fn capture_on(bus: &Bus, folder: &Path) -> (crate::Capture, TokenStore) {
    let paths = Paths::with_root(folder);
    let capture = crate::Capture::new(&paths);
    let platform = LinuxPlatform {
        portal: bus.questions(),
        wayland: true,
        ..LinuxPlatform::new(capture.tokens.clone())
    };
    let tokens = capture.tokens.clone();
    let platform = Arc::new(platform);
    (
        crate::Capture {
            platform,
            ..capture
        },
        tokens,
    )
}

#[test]
fn a_token_is_used_up_by_every_start_and_an_answer_is_no_fault() {
    let folder = tempfile::tempdir().unwrap();
    let answers = Arc::<Answers>::default();
    let bus = Bus::with_answers(folder.path(), answers.clone());
    let (capture, tokens) = capture_on(&bus, folder.path());
    let key = "portal:display:1";
    let spec = SourceSpec::Picker {
        target: PickTarget::Display,
        key: key.into(),
    };
    let open = |codes: [Option<u32>; 3], timeout: Duration| {
        *answers.codes.lock() = codes;
        tokens.set(key, Some("old")).unwrap();
        let options = CaptureOptions {
            timeout,
            ..CaptureOptions::default()
        };
        let error = capture.open(&spec, &options).unwrap_err();
        assert!(!error.is_unavailable() || error.refusal().is_none());
        (error, tokens.get(key))
    };
    let long = Duration::from_secs(20);
    let starts = || answers.starts.load(Ordering::SeqCst);
    let ok = Some(0);

    // Without a question the token is as good as before.
    let old = Some("old".to_owned());
    let cancelled = CaptureError::Cancelled;
    assert_eq!(
        open([Some(1), ok, ok], long),
        (cancelled.clone(), old.clone())
    );
    let (fault, token) = open([Some(2), ok, ok], long);
    assert_eq!((fault.refusal(), token), (None, old.clone()), "{fault}");
    assert_eq!(
        open([ok, Some(1), ok], long),
        (cancelled.clone(), old.clone())
    );
    assert_eq!(
        open([ok, Some(2), ok], long),
        (CaptureError::Dismissed, old.clone())
    );
    assert_eq!(starts(), 0);

    assert_eq!(open([ok, ok, Some(1)], long), (cancelled, None));
    assert_eq!(
        open([ok, ok, Some(2)], long),
        (CaptureError::Dismissed, None)
    );
    assert_eq!(starts(), 2);
    assert!(answers.sent.lock().iter().all(|sent| *sent == old));

    // Nobody answers: the question is taken off the screen, and the token is used up as well.
    let (error, token) = open([ok, ok, None], Duration::from_secs(2));
    assert_eq!(
        error.refusal(),
        Some(crate::NotShared::Unanswered),
        "{error}"
    );
    assert_eq!((token, starts()), (None, 3));
    eventually(|| answers.closed.load(Ordering::SeqCst) == 1);

    // Chosen, and then it fails for another reason: the new token counts.
    *answers.token.lock() = Some("new");
    let (error, token) = open([ok, ok, ok], long);
    assert_eq!(error.refusal(), None, "{error}");
    assert_eq!(token.as_deref(), Some("new"));
}

/// The program may be ended while the dialog is open, and must not send the same token again then.
#[test]
fn a_token_is_forgotten_before_the_question() {
    let folder = tempfile::tempdir().unwrap();
    let answers = Arc::<Answers>::default();
    let bus = Bus::with_answers(folder.path(), answers.clone());
    let (capture, tokens) = capture_on(&bus, folder.path());
    let key = "portal:display:1";
    let spec = SourceSpec::Picker {
        target: PickTarget::Display,
        key: key.into(),
    };
    // Some portals ask at the second step, the others at the third.
    for codes in [[Some(0), None, None], [Some(0), Some(0), None]] {
        *answers.codes.lock() = codes;
        tokens.set(key, Some("old")).unwrap();
        let sent = answers.sent.lock().len();
        let starts = answers.starts.load(Ordering::SeqCst);
        let options = CaptureOptions {
            timeout: Duration::from_secs(4),
            ..CaptureOptions::default()
        };
        std::thread::scope(|scope| {
            let opening = scope.spawn(|| capture.open(&spec, &options).map(drop));
            eventually(|| match codes[1] {
                None => answers.sent.lock().len() > sent,
                Some(_) => answers.starts.load(Ordering::SeqCst) > starts,
            });
            assert_eq!(answers.sent.lock().last(), Some(&Some("old".to_owned())));
            assert_eq!(tokens.get(key), None);
            let error = opening.join().unwrap().unwrap_err();
            assert_eq!(error.refusal(), Some(crate::NotShared::Unanswered));
        });
    }
}

/// Only where it is sure that nobody can be asked, a picker shows something without a question.
#[test]
fn a_picker_that_could_ask_has_nothing_in_its_place() {
    let folder = tempfile::tempdir().unwrap();
    let bus = Bus::with_portal(folder.path());
    let platform = |wayland| LinuxPlatform {
        portal: bus.questions(),
        wayland,
        ..LinuxPlatform::new(TokenStore::new(&Paths::with_root(folder.path())))
    };
    let x11 = platform(false);
    for target in [PickTarget::Display, PickTarget::Window, PickTarget::Any] {
        assert_eq!(x11.without_question(target), None);
        assert_eq!(platform(true).without_question(target), None);
    }
    assert!(!x11.has_no_picker(PickTarget::Display) && !x11.has_no_picker(PickTarget::Any));
    drop(bus);
    let bus = Bus::start(folder.path());
    let bare = LinuxPlatform {
        portal: bus.questions(),
        ..x11
    };
    assert!(bare.has_no_picker(PickTarget::Display) && bare.has_no_picker(PickTarget::Any));
    assert_eq!(bare.without_question(PickTarget::Window), None);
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
