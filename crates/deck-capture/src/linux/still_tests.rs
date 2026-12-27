//! Still pictures from a pretended KWin and a pretended portal, on a bus of their own. No picture of a real
//! screen is taken: every one is made up here.

use super::super::portal::{BUS_NAME, OBJECT, REQUEST};
use super::super::test_bus::Daemon;
use super::*;
use parking_lot::Mutex;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{OwnedFd as BusFd, OwnedObjectPath, OwnedValue, Value};

const LONG: Duration = Duration::from_secs(20);

fn own(value: impl Into<Value<'static>>) -> OwnedValue {
    OwnedValue::try_from(value.into()).unwrap()
}

/// What the desktop does, and what it was asked.
#[derive(Default)]
struct State {
    /// What KWin refuses with, if so.
    kwin_error: Option<&'static str>,
    /// KWin holds on to the pipe and sends nothing.
    kwin_hangs: bool,
    /// The options that came with each picture from KWin: native resolution, pointer, hiding.
    kwin_calls: Vec<[bool; 3]>,
    version: u32,
    targets: u32,
    /// The answers of the portal, in order: the code, and the address of the picture. Nobody answers when
    /// there is none left.
    answers: Vec<(u32, Option<String>)>,
    /// The interactive option and the target of each request.
    asked: Vec<(Option<bool>, Option<u32>)>,
    asked_at: Option<Instant>,
    closed: usize,
    registered: Vec<String>,
}

type Shared = Arc<Mutex<State>>;

struct Kwin(Shared);

#[zbus::interface(name = "org.kde.KWin.ScreenShot2")]
impl Kwin {
    #[zbus(name = "CaptureActiveScreen")]
    fn capture_active_screen(&self, options: Results, pipe: BusFd) -> zbus::fdo::Result<Results> {
        let mut state = self.0.lock();
        let is = |name: &str| bool::try_from(&options[name]).unwrap();
        (state.kwin_calls)
            .push(["native-resolution", "include-cursor", "hide-caller-windows"].map(is));
        if let Some(error) = state.kwin_error {
            return Err(zbus::fdo::Error::AccessDenied(error.into()));
        }
        // 500x400 pixels with padding: more than a pipe holds.
        let (width, height, stride) = (500_usize, 400_usize, 2048_usize);
        let mut data = vec![0xEE; stride * height];
        for y in 0..height {
            for x in 0..width {
                data[y * stride + x * 4..][..4].copy_from_slice(&[x as u8, y as u8, 7, 0]);
            }
        }
        let hangs = state.kwin_hangs;
        std::thread::spawn(move || {
            // KWin sends the picture after its answer.
            std::thread::sleep(Duration::from_millis(30));
            let mut pipe = std::fs::File::from(OwnedFd::from(pipe));
            if hangs {
                std::thread::sleep(Duration::from_secs(6));
            } else {
                pipe.write_all(&data).unwrap();
            }
        });
        Ok(Results::from([
            ("type".into(), own("raw")),
            ("width".into(), own(width as u32)),
            ("height".into(), own(height as u32)),
            ("stride".into(), own(stride as u32)),
            ("format".into(), own(16_u32)),
            ("scale".into(), own(1.25_f64)),
            ("screen".into(), own("DP-3")),
        ]))
    }
}

struct Registry(Shared);

#[zbus::interface(name = "org.freedesktop.host.portal.Registry")]
impl Registry {
    fn register(&self, app: String, _options: Results) {
        self.0.lock().registered.push(app);
    }
}

struct Request(Shared);

#[zbus::interface(name = "org.freedesktop.portal.Request")]
impl Request {
    fn close(&self) {
        self.0.lock().closed += 1;
    }
}

struct Screenshots(Shared);

#[zbus::interface(name = "org.freedesktop.portal.Screenshot")]
impl Screenshots {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        self.0.lock().version
    }

    #[zbus(property)]
    fn available_targets(&self) -> u32 {
        self.0.lock().targets
    }

    async fn screenshot(
        &self,
        parent: String,
        options: Results,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> OwnedObjectPath {
        assert_eq!(parent, "");
        let answer = {
            let mut state = self.0.lock();
            let interactive = options.get("interactive");
            let target = options.get("target");
            state.asked_at = Some(Instant::now());
            state.asked.push((
                interactive.map(|it| bool::try_from(it).unwrap()),
                target.map(|it| u32::try_from(it).unwrap()),
            ));
            (!state.answers.is_empty()).then(|| state.answers.remove(0))
        };
        let token = text(&options, "handle_token").unwrap();
        let path = OwnedObjectPath::try_from(format!("{OBJECT}/request/1/{token}")).unwrap();
        let server = connection.object_server();
        server.at(&path, Request(self.0.clone())).await.unwrap();
        if let Some((code, uri)) = answer {
            let (connection, path) = (Connection::from(connection.clone()), path.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                let results: Options<'_> = uri.iter().map(|uri| ("uri", uri.into())).collect();
                connection
                    .emit_signal(None::<&str>, &path, REQUEST, "Response", &(code, results))
                    .unwrap();
            });
        }
        path
    }
}

/// A desktop with KWin, if it is KDE, and a portal, if it has a version.
struct Stage {
    folder: tempfile::TempDir,
    state: Shared,
    desktop: Desktop,
    _services: Connection,
    _daemon: Daemon,
}

impl Stage {
    fn new(names: &str, version: u32) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let daemon = Daemon::start(folder.path());
        let state = Shared::default();
        state.lock().version = version;
        let mut builder = Builder::address(daemon.address.as_str()).unwrap();
        if names.contains("KDE") {
            builder = builder.serve_at(KWIN_OBJECT, Kwin(state.clone())).unwrap();
            builder = builder.name(KWIN).unwrap();
        }
        if version > 0 {
            let screenshots = Screenshots(state.clone());
            builder = builder.serve_at(OBJECT, screenshots).unwrap();
            builder = builder.serve_at(OBJECT, Registry(state.clone())).unwrap();
            builder = builder.name(BUS_NAME).unwrap();
        }
        Self {
            desktop: Desktop {
                address: Some(daemon.address.clone()),
                names: names.into(),
                slurp: Some(false),
            },
            folder,
            state,
            _services: builder.build().unwrap(),
            _daemon: daemon,
        }
    }

    /// A PNG file of this many pixels across, one high, and its address.
    fn picture(&self, name: &str, width: u32) -> (PathBuf, String) {
        let file = self.folder.path().join(name);
        let output = std::fs::File::create(&file).unwrap();
        let mut encoder = png::Encoder::new(output, width, 1);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().unwrap();
        let pixels = [10, 20, 30].repeat(width as usize);
        writer.write_image_data(&pixels).unwrap();
        let address = format!("file://{}", file.display()).replace(' ', "%20");
        (file, address)
    }

    fn answer(&self, code: u32, address: Option<String>) {
        self.state.lock().answers.push((code, address));
    }

    fn take(&self, can_pick_area: bool) -> Result<Still, CaptureError> {
        let request = StillRequest {
            can_pick_area,
            ..StillRequest::default()
        };
        take(&self.desktop, &request, LONG, |_| {
            panic!("no screen is shared")
        })
    }

    fn asked(&self) -> Vec<(Option<bool>, Option<u32>)> {
        std::mem::take(&mut self.state.lock().asked)
    }
}

const WHOLE: (Option<bool>, Option<u32>) = (Some(false), None);
const INTERACTIVE: (Option<bool>, Option<u32>) = (Some(true), None);
const AREA: (Option<bool>, Option<u32>) = (None, Some(4));

#[test]
fn kwin_gives_the_screen_without_the_portal() {
    let stage = Stage::new("KDE", 3);
    stage.state.lock().targets = 7;
    let still = stage.take(true).unwrap();
    let frame = &still.frame;
    assert_eq!((frame.width(), frame.height()), (500, 400));
    // Red first and with padding there, blue first here.
    let pixel = |x: usize, y: usize| &frame.data()[(y * 500 + x) * 4..][..4];
    assert_eq!(pixel(0, 0), [7, 0, 0, 255]);
    assert_eq!(pixel(499, 399), [7, 143, 243, 255]);
    let screen = ScreenPlace::named("DP-3");
    assert_eq!((still.screen, still.is_area), (Some(screen), false));
    assert_eq!(stage.asked(), []);

    let request = StillRequest {
        hide_own_windows: true,
        can_pick_area: true,
    };
    take(&stage.desktop, &request, LONG, |_| panic!()).unwrap();
    let calls = &stage.state.lock().kwin_calls;
    assert_eq!(*calls, [[true, false, false], [true, false, true]]);
}

#[test]
fn a_kwin_that_refuses_or_hangs_leads_to_the_portal() {
    let stage = Stage::new("KDE", 2);
    stage.state.lock().kwin_error = Some("The process is not authorized to take a screenshot");
    let (file, address) = stage.picture("Screenshot 1.png", 3);
    stage.answer(0, Some(address));
    let still = stage.take(true).unwrap();
    assert_eq!(still.frame.data()[..4], [30, 20, 10, 255]);
    assert_eq!((still.frame.width(), still.is_area), (3, false));
    assert_eq!((still.screen, still.left_behind), (None, None));
    assert!(!file.exists());
    assert_eq!(stage.asked(), [WHOLE]);
    assert_eq!(stage.state.lock().registered, ["rizzy-deck"]);

    {
        let mut state = stage.state.lock();
        (state.kwin_error, state.kwin_hangs) = (None, true);
    }
    let (_, address) = stage.picture("2.png", 4);
    stage.answer(0, Some(address));
    assert_eq!(stage.take(true).unwrap().frame.width(), 4);
}

#[test]
fn where_kwin_refuses_our_closed_windows_have_to_be_gone_first() {
    let stage = Stage::new("KDE", 2);
    stage.state.lock().kwin_error = Some("not authorized");
    let (_, address) = stage.picture("a.png", 1);
    stage.answer(0, Some(address));
    let request = StillRequest {
        hide_own_windows: true,
        can_pick_area: true,
    };
    let began = Instant::now();
    take(&stage.desktop, &request, LONG, |_| panic!()).unwrap();
    let asked = stage.state.lock().asked_at.unwrap();
    assert!(asked - began >= FADED, "{:?}", asked - began);
}

#[test]
fn only_the_file_of_the_picture_is_deleted() {
    let stage = Stage::new("COSMIC", 2);
    let (file, address) = stage.picture("a.png", 1);
    let (other, _) = stage.picture("b.png", 1);
    stage.answer(0, Some(address));
    stage.take(false).unwrap();
    assert!(!file.exists() && other.exists());

    // Something that is no picture stays, whatever the portal says.
    let text = stage.folder.path().join("notes.txt");
    std::fs::write(&text, "mine").unwrap();
    stage.answer(0, Some(format!("file://{}", text.display())));
    let error = stage.take(false).unwrap_err();
    assert!(matches!(error, CaptureError::Image { .. }), "{error}");
    assert!(text.exists());

    // Nor is anything fetched from elsewhere.
    stage.answer(0, Some("https://example.org/a.png".into()));
    assert!(stage.take(false).is_err());
    stage.answer(0, None);
    assert!(stage.take(false).is_err());
}

#[test]
fn a_file_that_cannot_be_deleted_is_named() {
    use std::os::unix::fs::PermissionsExt as _;
    let stage = Stage::new("COSMIC", 2);
    let folder = stage.folder.path().join("fixed");
    std::fs::create_dir(&folder).unwrap();
    let (file, address) = stage.picture("fixed/a.png", 2);
    let allow = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o555);
    // Nothing stops the administrator.
    let is_stopped = std::fs::File::create(folder.join("probe")).is_err();
    stage.answer(0, Some(address));
    let still = stage.take(false).unwrap();
    allow(0o755);
    assert_eq!(still.frame.width(), 2);
    if is_stopped {
        assert_eq!(still.left_behind, Some(file.clone()));
    }

    // It is a picture of the screen, too, when only a part of it can be read.
    let whole = std::fs::read(&file).unwrap_or_else(|_| {
        stage.picture("fixed/a.png", 2);
        std::fs::read(&file).unwrap()
    });
    std::fs::write(&file, &whole[..whole.len() / 2]).unwrap();
    allow(0o555);
    stage.answer(0, Some(format!("file://{}", file.display())));
    let error = stage.take(false).unwrap_err();
    allow(0o755);
    if is_stopped {
        assert!(matches!(&error, CaptureError::LeftBehind { path, .. } if *path == file));
        assert!(error.to_string().contains(&*file.to_string_lossy()));
        assert!(!error.is_unavailable() && error.refusal().is_none());
    }
}

#[test]
fn a_no_of_the_user_is_the_end() {
    let stage = Stage::new("ubuntu:GNOME", 3);
    stage.state.lock().targets = 5;
    for (code, error) in [(1, CaptureError::Cancelled), (2, CaptureError::Dismissed)] {
        stage.answer(code, None);
        assert_eq!(stage.take(true).unwrap_err(), error);
        assert_eq!(stage.asked(), [AREA]);
    }
    stage.answer(2, None);
    let denied = stage.take(false).unwrap_err();
    assert!(
        matches!(denied, CaptureError::PermissionDenied { .. }),
        "{denied}"
    );
    assert!(denied.refusal().is_some());
    stage.answer(1, None);
    assert_eq!(stage.take(false).unwrap_err(), CaptureError::Cancelled);
    assert_eq!(stage.asked(), [WHOLE, WHOLE]);
}

#[test]
fn what_does_not_work_leads_to_the_next_way() {
    let stage = Stage::new("GNOME", 3);
    stage.state.lock().targets = 4;
    // Two answers without a picture, and then one with it.
    stage.answer(0, None);
    stage.answer(0, None);
    let (_, address) = stage.picture("a.png", 6);
    stage.answer(0, Some(address));
    let still = stage.take(true).unwrap();
    assert_eq!((still.frame.width(), still.is_area), (6, false));
    assert_eq!(stage.asked(), [AREA, INTERACTIVE, WHOLE]);
}

#[test]
fn a_question_that_nobody_answers_is_taken_back() {
    let stage = Stage::new("GNOME", 2);
    let request = StillRequest {
        can_pick_area: true,
        ..StillRequest::default()
    };
    let short = Duration::from_millis(300);
    let error = take(&stage.desktop, &request, short, |_| panic!()).unwrap_err();
    assert!(matches!(error, CaptureError::Timeout { .. }), "{error}");
    assert!(error.refusal().is_some());
    assert_eq!(stage.state.lock().closed, 1);
    assert_eq!(stage.asked(), [INTERACTIVE]);
}

#[test]
fn without_a_screenshot_portal_a_screen_is_shared() {
    let stage = Stage::new("Hyprland", 0);
    let request = StillRequest::default();
    let shared = |result: Result<u32, CaptureError>| {
        take(&stage.desktop, &request, LONG, |left| {
            assert!(left > Duration::from_secs(5) && left <= LONG);
            let width = result?;
            let data = vec![0; width as usize * 4];
            let format = PixelFormat::Bgra8;
            let frame = VideoFrame::packed(width, 1, format, data, Duration::ZERO)?;
            Ok(Still::of_screen(frame, None))
        })
    };
    assert_eq!(shared(Ok(9)).unwrap().frame.width(), 9);
    let cancelled = CaptureError::Cancelled;
    assert_eq!(shared(Err(cancelled.clone())).unwrap_err(), cancelled);
    let missing = CaptureError::PortalMissing {
        reason: "nothing there".into(),
    };
    // It names what is to be installed.
    let error = shared(Err(missing)).unwrap_err().to_string();
    assert!(error.contains("xdg-desktop-portal"), "{error}");
}

#[test]
fn every_desktop_has_its_ways() {
    use Way::{Area, Interactive, Whole};
    let ways = |names: &str, slurp, version, targets| {
        let desktop = Desktop {
            address: None,
            names: names.into(),
            slurp: Some(slurp),
        };
        assert_eq!(ways(&desktop, false, version, targets), [Whole]);
        ways(&desktop, true, version, targets)
    };
    assert_eq!(ways("ubuntu:GNOME", false, 2, 0), [Interactive, Whole]);
    assert_eq!(ways("GNOME", false, 3, 7), [Area, Interactive, Whole]);
    assert_eq!(
        ways("GNOME", false, 1, 0),
        [Whole],
        "too old to know the option"
    );
    for names in ["Hyprland", "sway", "sway:wlroots", "river"] {
        assert_eq!(ways(names, true, 2, 0), [Interactive, Whole], "{names}");
        assert_eq!(ways(names, false, 2, 0), [Whole], "{names}");
    }
    // Nothing is promised for one that nobody knows.
    assert_eq!(ways("COSMIC", true, 2, 0), [Whole]);
    assert_eq!(ways("", true, 3, 3), [Whole]);
    assert_eq!(ways("KDE", true, 3, 4), [Area, Whole]);
}

#[test]
fn formats_of_kwin_are_known_or_refused() {
    let about = |format: u32| {
        Results::from([
            ("type".into(), own("raw")),
            ("width".into(), own(1_u32)),
            ("height".into(), own(2_u32)),
            ("stride".into(), own(8_u32)),
            ("format".into(), own(format)),
        ])
    };
    let data = [1, 2, 3, 0, 0, 0, 0, 0, 4, 5, 6, 0];
    for format in [4, 5, 6] {
        let frame = kwin_frame(&about(format), &data).unwrap();
        assert_eq!(frame.data()[..], [1, 2, 3, 255, 4, 5, 6, 255], "{format}");
    }
    for format in [16, 17, 18] {
        let frame = kwin_frame(&about(format), &data).unwrap();
        assert_eq!(frame.data()[..], [3, 2, 1, 255, 6, 5, 4, 255], "{format}");
    }
    let unknown = kwin_frame(&about(21), &data).unwrap_err();
    assert!(matches!(unknown, CaptureError::NoUsableFormat { .. }));
    assert!(unknown.is_unavailable(), "the portal is next");
    assert!(kwin_frame(&about(4), &data[..9]).is_err(), "cut off");
    let mut strange = about(4);
    strange.insert("type".into(), own("png"));
    assert!(kwin_frame(&strange, &data).unwrap_err().is_unavailable());
    assert!(kwin_frame(&Results::new(), &data).is_err());
}

#[test]
fn addresses_of_files_are_read() {
    let file = |address| local_file(address);
    let path = |path: &str| Some(Path::new(path).to_owned());
    assert_eq!(file("file:///tmp/a%20b%C3%A9.png"), path("/tmp/a bé.png"));
    assert_eq!(file("file://localhost/a"), path("/a"));
    for bad in [
        "file://elsewhere/a",
        "http://localhost/a",
        "/tmp/a",
        "file:///a%2",
        "file:///a%zz",
        "file:///a%00b",
        "file://",
    ] {
        assert_eq!(file(bad), None, "{bad}");
    }
}
