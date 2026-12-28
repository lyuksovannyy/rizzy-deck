//! Descriptions of sources and of how to capture them.

use crate::error::CaptureError;
use deck_core::color::Rgb;
use deck_core::media::{SourceInfo, SourceKind};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

/// Width and height in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub struct Size {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl Size {
    /// A size.
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// The largest size with the same proportions that fits into `limit`, never larger than the
    /// size itself and never zero.
    ///
    /// ```
    /// use deck_capture::Size;
    /// assert_eq!(Size::new(2560, 1440).fit(Size::new(1920, 1920)), Size::new(1920, 1080));
    /// assert_eq!(Size::new(640, 480).fit(Size::new(1920, 1080)), Size::new(640, 480));
    /// ```
    #[must_use]
    pub fn fit(self, limit: Size) -> Size {
        let (w, h) = (u64::from(self.width), u64::from(self.height));
        let (max_w, max_h) = (u64::from(limit.width), u64::from(limit.height));
        if w <= max_w && h <= max_h || w == 0 || h == 0 {
            return self;
        }
        let round = |a: u64, b: u64| ((a + b / 2) / b).max(1);
        // The results are at most the limits, so they fit into 32 bits.
        if w * max_h > h * max_w {
            Size::new(max_w.max(1) as u32, round(h * max_w, w) as u32)
        } else {
            Size::new(round(w * max_h, h) as u32, max_h.max(1) as u32)
        }
    }

    pub(crate) fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

/// Frames per second as a fraction, because cameras do run at 30000/1001.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FrameRate {
    /// Frames.
    pub num: u32,
    /// In this many seconds.
    pub den: u32,
}

impl FrameRate {
    /// 30 frames per second.
    pub const FPS_30: Self = Self::new(30, 1);
    /// 60 frames per second.
    pub const FPS_60: Self = Self::new(60, 1);

    /// `num / den` frames per second.
    pub const fn new(num: u32, den: u32) -> Self {
        Self { num, den }
    }

    /// Frames per second; zero for a fraction that is no rate.
    pub fn fps(self) -> f64 {
        if self.den == 0 {
            0.0
        } else {
            f64::from(self.num) / f64::from(self.den)
        }
    }

    /// The time from one frame to the next, a second for a fraction that is no rate.
    pub fn interval(self) -> Duration {
        let fps = self.fps();
        if fps > 0.0 {
            Duration::from_secs_f64(1.0 / fps)
        } else {
            Duration::from_secs(1)
        }
    }
}

impl Default for FrameRate {
    fn default() -> Self {
        Self::FPS_60
    }
}

impl fmt::Display for FrameRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.den == 1 {
            write!(f, "{} fps", self.num)
        } else {
            write!(f, "{:.2} fps", self.fps())
        }
    }
}

/// How a camera transfers its pictures. All of them arrive as BGRA.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CameraEncoding {
    /// One JPEG per frame: high resolutions over USB 2, some decoding work.
    Mjpeg,
    /// Uncompressed 4:2:2, Y U Y V.
    Yuyv,
    /// Uncompressed 4:2:2, U Y V Y.
    Uyvy,
    /// Uncompressed 4:2:0 with interleaved chroma.
    Nv12,
    /// Uncompressed 4:2:0 with three planes.
    I420,
    /// Uncompressed 32-bit colors, blue first.
    Bgra,
    /// Uncompressed 32-bit colors, red first.
    Rgba,
    /// Uncompressed 24-bit colors, blue first.
    Bgr,
    /// Uncompressed 24-bit colors, red first.
    Rgb,
    /// Brightness only.
    Gray,
    /// Whatever the OS converts for us, by its own name.
    Other(String),
}

/// One mode of a camera.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CameraFormat {
    /// Picture size.
    pub size: Size,
    /// Frame rate.
    pub frame_rate: FrameRate,
    /// How the pictures are transferred.
    pub encoding: CameraEncoding,
}

impl fmt::Display for CameraFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {:?}", self.size, self.frame_rate, self.encoding)
    }
}

/// What the system's picker is asked to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PickTarget {
    /// Displays only.
    Display,
    /// Windows only.
    Window,
    /// Both.
    Any,
}

/// A source as a scene stores it: enough to open it again after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceSpec {
    /// A display the OS let us list.
    Display {
        /// From the listing.
        id: String,
    },
    /// A window the OS let us list.
    Window {
        /// From the listing. Only valid as long as the window lives.
        id: String,
        /// The program, to find the window again after a restart.
        #[serde(default)]
        app: String,
        /// The title, likewise.
        #[serde(default)]
        title: String,
    },
    /// A display or window the user chooses in the system's picker, which is the only way on
    /// Wayland. The choice is remembered under `key`: opening the same key again does not ask
    /// again, unless the desktop has forgotten the permission or the source is gone.
    Picker {
        /// What to offer.
        target: PickTarget,
        /// The name the choice is remembered under. Give every source of a scene its own, for
        /// example its [`SourceId`](deck_core::media::SourceId).
        key: String,
    },
    /// A camera.
    Camera {
        /// From the listing.
        id: String,
    },
    /// A camera through the PipeWire camera portal (Linux), for sandboxes without `/dev/video*`
    /// and for sensors that need libcamera. Listed if there is no other camera.
    PortalCamera {
        /// The PipeWire node name; the first camera if `None`.
        #[serde(default)]
        name: Option<String>,
    },
    /// A still picture from a PNG or JPEG file.
    Image {
        /// The file.
        path: PathBuf,
    },
    /// A single color.
    Color {
        /// The color.
        color: Rgb,
        /// 0 is transparent, 255 opaque.
        alpha: u8,
        /// Picture size.
        size: Size,
    },
    /// Color bars with a moving block and a frame counter.
    TestPattern {
        /// Picture size.
        size: Size,
    },
}

impl SourceSpec {
    /// The kind of picture it gives.
    pub fn kind(&self) -> SourceKind {
        match self {
            Self::Display { .. }
            | Self::Picker {
                target: PickTarget::Display | PickTarget::Any,
                ..
            } => SourceKind::Display,
            Self::Window { .. } | Self::Picker { .. } => SourceKind::Window,
            Self::Camera { .. } | Self::PortalCamera { .. } => SourceKind::Camera,
            Self::Image { .. } | Self::TestPattern { .. } => SourceKind::Image,
            Self::Color { .. } => SourceKind::Color,
        }
    }
}

/// Why the user is not asked again for a source until they ask for it themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotShared {
    /// The desktop ended its question before anything was chosen.
    Dismissed,
    /// The user did not answer in time.
    Unanswered,
    /// The user, or the desktop for them, stopped a source that was shared.
    Stopped,
    /// It was not asked for, because the user had just refused another source that nobody had asked
    /// for.
    Skipped,
    /// The system does not let this program have it. The system remembers that itself.
    NoPermission,
    /// The user closed the question of the desktop without choosing. A stored reason that this version does
    /// not know counts as this, too: it is a no in any case.
    #[serde(other)]
    Declined,
}

impl fmt::Display for NotShared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Declined => "it is not shared: the question of the desktop was closed",
            Self::Dismissed => "it is not shared: the desktop closed its question",
            Self::Unanswered => "it is not shared: the question of the desktop was not answered",
            Self::Stopped => "it is not shared: sharing was stopped",
            Self::Skipped => "it is not shared: the question for another source was closed",
            Self::NoPermission => "it is not shared: the system does not allow it",
        })
    }
}

/// An entry of a source listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSource {
    /// Identity, kind and names for display.
    pub info: SourceInfo,
    /// What to open.
    pub spec: SourceSpec,
    /// The size, if the OS tells before opening.
    pub size: Option<Size>,
    /// The modes of a camera, best first; empty for everything else, or when a camera does not say.
    pub formats: Vec<CameraFormat>,
}

impl CaptureSource {
    pub(crate) fn new(spec: SourceSpec, id: &str, name: impl Into<String>) -> Self {
        Self {
            info: SourceInfo::new(id, spec.kind(), name),
            spec,
            size: None,
            formats: Vec::new(),
        }
    }

    pub(crate) fn detail(mut self, detail: impl Into<String>) -> Self {
        self.info = self.info.with_detail(detail);
        self
    }

    pub(crate) fn sized(mut self, size: Size) -> Self {
        self.size = Some(size);
        self
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn formats(mut self, formats: Vec<CameraFormat>) -> Self {
        self.formats = formats;
        self
    }
}

/// What can be captured right now, and why some of it cannot.
#[derive(Debug, Clone, Default)]
pub struct SourceListing {
    /// The sources.
    pub sources: Vec<CaptureSource>,
    /// Problems that hide sources, such as a missing permission.
    pub problems: Vec<CaptureError>,
    /// The one of them that hides cameras.
    pub camera_problem: Option<CaptureError>,
}

impl SourceListing {
    pub(crate) fn add(&mut self, result: Result<Vec<CaptureSource>, CaptureError>) {
        match result {
            Ok(sources) => self.sources.extend(sources),
            Err(error) => self.problems.push(error),
        }
    }

    pub(crate) fn add_cameras(&mut self, result: Result<Vec<CaptureSource>, CaptureError>) {
        self.camera_problem = result.as_ref().err().cloned();
        self.add(result);
    }
}

/// Which implementation to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendChoice {
    /// The OS's own interface, then ffmpeg if that is unavailable.
    #[default]
    Auto,
    /// Only the OS's own interface.
    Native,
    /// Only ffmpeg.
    Ffmpeg,
}

/// How to capture a source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureOptions {
    /// The highest frame rate wanted. Screens send fewer frames when nothing changes.
    pub frame_rate: FrameRate,
    /// Whether the mouse pointer is in the picture of a display or window.
    pub cursor: bool,
    /// Larger pictures are scaled down to fit into this, keeping their proportions.
    pub max_size: Option<Size>,
    /// The mode of a camera; the best for `frame_rate` and `max_size` if `None`. A camera that does
    /// not have it uses the closest one.
    pub camera_format: Option<CameraFormat>,
    /// Which implementation to use.
    pub backend: BackendChoice,
    /// How long opening may take, the user's time in the system's picker included.
    pub timeout: Duration,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            frame_rate: FrameRate::FPS_60,
            cursor: true,
            max_size: None,
            camera_format: None,
            backend: BackendChoice::Auto,
            timeout: Duration::from_secs(120),
        }
    }
}

impl CaptureOptions {
    pub(crate) fn validate(&self) -> Result<(), CaptureError> {
        let fps = self.frame_rate.fps();
        if !(0.1..=1000.0).contains(&fps) {
            return Err(CaptureError::Invalid(format!(
                "a frame rate of {}/{} is out of range",
                self.frame_rate.num, self.frame_rate.den
            )));
        }
        if self.max_size.is_some_and(|size| size.pixels() == 0) {
            return Err(CaptureError::Invalid("the size limit is zero".into()));
        }
        Ok(())
    }
}

/// The best camera mode: the requested one if it exists, else the largest that needs no scaling to
/// fit `limit` and reaches `rate`, preferring uncompressed ones when both do.
pub fn choose_camera_format(
    formats: &[CameraFormat],
    wanted: Option<&CameraFormat>,
    limit: Size,
    rate: FrameRate,
) -> Option<CameraFormat> {
    if let Some(wanted) = wanted.filter(|wanted| formats.contains(wanted)) {
        return Some(wanted.clone());
    }
    // Requested, but that very mode is gone: keep at least its size and rate.
    let (limit, rate) = wanted.map_or((limit, rate), |w| (w.size, w.frame_rate));
    formats
        .iter()
        .max_by(|a, b| {
            let score = |format: &CameraFormat| {
                let fits = format.size.width <= limit.width && format.size.height <= limit.height;
                let fast = format.frame_rate.fps() + 0.5 >= rate.fps().min(24.0);
                // Among sizes too large, the smallest is best.
                let pixels = i64::try_from(format.size.pixels()).unwrap_or(i64::MAX);
                (fits, fast, if fits { pixels } else { -pixels })
            };
            let quality = |format: &CameraFormat| match format.encoding {
                CameraEncoding::Gray | CameraEncoding::Other(_) => 0,
                CameraEncoding::Mjpeg => 1,
                _ => 2,
            };
            let reached = |format: &CameraFormat| format.frame_rate.fps().min(rate.fps());
            // Above the wanted rate, slower is cheaper.
            let excess = |format: &CameraFormat| -(format.frame_rate.fps() - rate.fps()).max(0.0);
            score(a)
                .cmp(&score(b))
                .then(reached(a).total_cmp(&reached(b)))
                .then(quality(a).cmp(&quality(b)))
                .then(excess(a).total_cmp(&excess(b)))
        })
        .cloned()
}

impl CaptureOptions {
    /// The camera mode these options lead to.
    #[cfg_attr(
        not(any(target_os = "linux", windows, target_os = "macos")),
        allow(dead_code)
    )]
    pub(crate) fn camera_mode(&self, formats: &[CameraFormat]) -> Option<CameraFormat> {
        /// The largest size worth reading from a camera that nobody gave a limit for.
        const DEFAULT_LIMIT: Size = Size::new(1920, 1080);
        choose_camera_format(
            formats,
            self.camera_format.as_ref(),
            self.max_size.unwrap_or(DEFAULT_LIMIT),
            self.frame_rate,
        )
    }

    /// The mode to ask ffmpeg's camera grabbers for, which give up instead of choosing one that
    /// is close. `formats` may be empty if the camera cannot be asked.
    #[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn ffmpeg_camera_mode(&self, formats: &[CameraFormat]) -> Option<CameraFormat> {
        self.camera_mode(formats)
            .or_else(|| self.camera_format.clone())
    }
}

/// Finds a window again whose id has changed: the same program with the same title, or else the
/// only window of that program.
#[cfg_attr(
    not(any(target_os = "linux", windows, target_os = "macos")),
    allow(dead_code)
)]
pub(crate) fn match_window<'a>(
    windows: &'a [CaptureSource],
    wanted_id: &str,
    wanted_app: &str,
    wanted_title: &str,
) -> Option<&'a CaptureSource> {
    let fields = |source: &'a CaptureSource| match &source.spec {
        SourceSpec::Window { id, app, title } => Some((id.as_str(), app.as_str(), title.as_str())),
        _ => None,
    };
    // An id can be reused by another program, so an id alone is no proof if the program is known.
    let same_id = windows.iter().find(|window| {
        fields(window).is_some_and(|(id, app, _)| {
            id == wanted_id && (wanted_app.is_empty() || app == wanted_app)
        })
    });
    if same_id.is_some() || wanted_app.is_empty() {
        return same_id;
    }
    let mut of_app = windows
        .iter()
        .filter(|window| fields(window).is_some_and(|(_, app, _)| app == wanted_app));
    of_app
        .clone()
        .find(|window| fields(window).is_some_and(|(_, _, title)| title == wanted_title))
        .or_else(|| of_app.next().filter(|_| of_app.next().is_none()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(w: u32, h: u32, fps: u32, encoding: CameraEncoding) -> CameraFormat {
        CameraFormat {
            size: Size::new(w, h),
            frame_rate: FrameRate::new(fps, 1),
            encoding,
        }
    }

    #[test]
    fn a_problem_with_cameras_is_told_from_others() {
        let mut listing = SourceListing::default();
        let screens = CaptureError::NotFound("the display".into());
        listing.add(Err(screens.clone()));
        listing.add_cameras(Ok(Vec::new()));
        assert_eq!(listing.camera_problem, None);
        let denied = CaptureError::PermissionDenied {
            what: "/dev/video0".into(),
            hint: "ask".into(),
        };
        listing.add_cameras(Err(denied.clone()));
        assert_eq!(listing.camera_problem, Some(denied.clone()));
        assert_eq!(listing.problems, [screens, denied]);
    }

    #[test]
    fn fit_keeps_proportions_and_never_enlarges() {
        let fit = |w, h, mw, mh| Size::new(w, h).fit(Size::new(mw, mh));
        assert_eq!(fit(3840, 2160, 1920, 1080), Size::new(1920, 1080));
        assert_eq!(fit(1080, 1920, 1920, 1080), Size::new(608, 1080));
        assert_eq!(fit(10000, 1, 100, 100), Size::new(100, 1));
        assert_eq!(fit(100, 100, 200, 50), Size::new(50, 50));
        assert_eq!(fit(99, 50, 100, 50), Size::new(99, 50));
    }

    #[test]
    fn camera_choice_prefers_size_then_rate_then_quality() {
        use CameraEncoding::{Mjpeg, Yuyv};
        let modes = [
            mode(640, 480, 30, Yuyv),
            mode(1920, 1080, 5, Yuyv),
            mode(1920, 1080, 30, Mjpeg),
            mode(1920, 1080, 60, Mjpeg),
            mode(1280, 720, 30, Yuyv),
            mode(1280, 720, 30, Mjpeg),
            mode(3840, 2160, 30, Mjpeg),
        ];
        let hd = Size::new(1920, 1080);
        let pick =
            |limit, fps| choose_camera_format(&modes, None, limit, FrameRate::new(fps, 1)).unwrap();
        assert_eq!(pick(hd, 30), mode(1920, 1080, 30, Mjpeg));
        assert_eq!(pick(hd, 60), mode(1920, 1080, 60, Mjpeg));
        assert_eq!(pick(Size::new(1280, 720), 30), mode(1280, 720, 30, Yuyv));
        // Nothing fits: the smallest is the least to scale.
        assert_eq!(pick(Size::new(320, 240), 30), mode(640, 480, 30, Yuyv));
        let wanted = mode(1920, 1080, 5, Yuyv);
        assert_eq!(
            choose_camera_format(&modes, Some(&wanted), hd, FrameRate::FPS_60),
            Some(wanted)
        );
        // The remembered mode is gone, but its size is not.
        let gone = mode(1280, 720, 25, Mjpeg);
        assert_eq!(
            choose_camera_format(&modes, Some(&gone), hd, FrameRate::FPS_60)
                .unwrap()
                .size,
            Size::new(1280, 720)
        );
        assert_eq!(choose_camera_format(&[], None, hd, FrameRate::FPS_30), None);
    }

    #[test]
    fn ffmpeg_always_gets_a_mode_the_camera_has() {
        use CameraEncoding::Nv12;
        let modes = [mode(1920, 1080, 30, Nv12), mode(1280, 720, 60, Nv12)];
        let options = CaptureOptions::default();
        assert_eq!(options.ffmpeg_camera_mode(&modes), Some(modes[0].clone()));
        let small = CaptureOptions {
            max_size: Some(Size::new(1280, 720)),
            ..CaptureOptions::default()
        };
        assert_eq!(small.ffmpeg_camera_mode(&modes), Some(modes[1].clone()));
        // The camera does not tell its modes.
        assert_eq!(options.ffmpeg_camera_mode(&[]), None);
        let chosen = CaptureOptions {
            camera_format: Some(modes[1].clone()),
            ..CaptureOptions::default()
        };
        assert_eq!(chosen.ffmpeg_camera_mode(&[]), Some(modes[1].clone()));
    }

    #[test]
    fn windows_are_found_again() {
        let window = |id: &str, app: &str, title: &str| {
            CaptureSource::new(
                SourceSpec::Window {
                    id: id.into(),
                    app: app.into(),
                    title: title.into(),
                },
                id,
                title,
            )
        };
        let all = [
            window("1", "editor", "a.rs"),
            window("2", "editor", "b.rs"),
            window("3", "game", "Game"),
        ];
        let find = |id, app, title| match_window(&all, id, app, title).map(|w| w.info.id.as_str());
        assert_eq!(find("2", "editor", "old title"), Some("2"));
        assert_eq!(find("9", "editor", "a.rs"), Some("1"));
        assert_eq!(find("9", "editor", "c.rs"), None);
        assert_eq!(find("9", "game", "Game - paused"), Some("3"));
        // The id now belongs to another program.
        assert_eq!(find("1", "game", "Game"), Some("3"));
        assert_eq!(find("1", "", ""), Some("1"));
        assert_eq!(find("7", "", ""), None);
    }

    #[test]
    fn specs_survive_a_round_trip() {
        for spec in [
            SourceSpec::Picker {
                target: PickTarget::Window,
                key: "scene/1".into(),
            },
            SourceSpec::PortalCamera { name: None },
            SourceSpec::Color {
                color: Rgb::new(1, 2, 3),
                alpha: 128,
                size: Size::new(4, 4),
            },
        ] {
            let json = deck_core::serde_json::to_string(&spec).unwrap();
            assert_eq!(
                deck_core::serde_json::from_str::<SourceSpec>(&json).unwrap(),
                spec
            );
        }
    }

    #[test]
    fn bad_options_are_refused() {
        let zero = CaptureOptions {
            frame_rate: FrameRate::new(30, 0),
            ..CaptureOptions::default()
        };
        assert!(zero.validate().is_err());
        let empty = CaptureOptions {
            max_size: Some(Size::new(0, 10)),
            ..CaptureOptions::default()
        };
        assert!(empty.validate().is_err());
        assert!(CaptureOptions::default().validate().is_ok());
    }
}
