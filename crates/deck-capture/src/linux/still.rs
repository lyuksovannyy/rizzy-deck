//! One picture of a Wayland screen. What is there differs between the desktops, so the ways are tried in
//! this order:
//!
//! | Way | Where | Who selects the area |
//! |---|---|---|
//! | `CaptureActiveScreen` of KWin | KDE. From Plasma 6.8 on, older ones refuse it | we |
//! | Screenshot portal, version 3, with the target "area" | desktops that offer it | the desktop |
//! | Screenshot portal, interactive | GNOME; Hyprland and wlroots only with `slurp`, without which they take the whole screen silently | the desktop |
//! | Screenshot portal | all others, and as the next best | we |
//! | the first frame of the ScreenCast portal | only without a Screenshot portal | we |
//!
//! Something that does not work leads to the next way. A user who says no never does.
//!
//! KWin asks no question and leaves no file. The portal writes the picture to a file, usually in the
//! folder for pictures, which is deleted here as soon as it is read.

use super::portal::{self, Options, Portal, Results, Until, broken, handle_token, refused, text};
use crate::convert::{Layout, RawImage, to_bgra};
use crate::error::CaptureError;
use crate::generators::{decode_image, is_image};
use crate::source::Size;
use crate::still::{FADED, ScreenPlace, Still, StillRequest};
use deck_core::executables;
use deck_core::media::{MediaClock, PixelFormat, VideoFrame};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::ffi::OsString;
use std::io::{PipeReader, Read as _};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use zbus::zvariant::Fd;

const SCREENSHOT: &str = "org.freedesktop.portal.Screenshot";
/// The bit of `AvailableTargets`, and the value of `target`, for an area that the user selects.
const TARGET_AREA: u32 = 4;

/// The name of KWin's service and of its interface.
const KWIN: &str = "org.kde.KWin.ScreenShot2";
const KWIN_OBJECT: &str = "/org/kde/KWin/ScreenShot2";
/// How long KWin may take for its answer, and for the picture. It asks nobody.
const KWIN_PATIENCE: Duration = Duration::from_secs(4);
/// More than any screen has.
const MOST_BYTES: usize = 1 << 30;

/// What there is to ask for a picture.
#[derive(Debug, Default)]
pub(super) struct Desktop {
    /// Instead of the bus of the session.
    pub address: Option<String>,
    /// The value of `XDG_CURRENT_DESKTOP`, such as "ubuntu:GNOME".
    pub names: String,
    /// Whether this program can be started, instead of a look into the `PATH`.
    pub slurp: Option<bool>,
}

impl Desktop {
    pub fn of_session() -> Self {
        Self {
            names: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            ..Self::default()
        }
    }

    fn is_one_of(&self, names: &[&str]) -> bool {
        let mut own = self.names.split(':');
        own.any(|own| names.iter().any(|name| own.eq_ignore_ascii_case(name)))
    }

    /// Whether the interactive screenshot of this desktop lets the user select an area. Nothing is known
    /// of others than these.
    fn has_area_tool(&self) -> bool {
        // These start slurp for that, and take the whole screen without a word if it is missing.
        const WITH_SLURP: [&str; 6] = ["Hyprland", "sway", "wlroots", "Wayfire", "river", "labwc"];
        let has_slurp = || {
            self.slurp
                .unwrap_or_else(|| executables::find("slurp").is_some())
        };
        self.is_one_of(&["GNOME"]) || self.is_one_of(&WITH_SLURP) && has_slurp()
    }
}

/// What to ask the Screenshot portal for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// An area, which the desktop has to offer.
    Area,
    /// Whatever the user does with the desktop's own tool.
    Interactive,
    /// The whole screen.
    Whole,
}

/// The ways for a portal of this version and with these targets, best first.
fn ways(desktop: &Desktop, can_pick_area: bool, version: u32, targets: u32) -> Vec<Way> {
    let mut ways = Vec::new();
    if can_pick_area && version >= 3 && targets & TARGET_AREA != 0 {
        ways.push(Way::Area);
    }
    if can_pick_area && version >= 2 && desktop.has_area_tool() {
        ways.push(Way::Interactive);
    }
    ways.push(Way::Whole);
    ways
}

/// Takes the picture. `cast` gets a frame of a shared screen within the time that it is given.
pub(super) fn take(
    desktop: &Desktop,
    request: &StillRequest,
    timeout: Duration,
    cast: impl FnOnce(Duration) -> Result<Still, CaptureError>,
) -> Result<Still, CaptureError> {
    let began = Instant::now();
    let end = began + timeout;
    if desktop.is_one_of(&["KDE"]) {
        match from_kwin(
            desktop.address.as_deref(),
            request,
            KWIN_PATIENCE.min(timeout),
        ) {
            Ok(still) => return Ok(still),
            // Before Plasma 6.8 it only serves the programs of KDE.
            Err(error) => {
                log::info!("KWin gave no picture of the screen: {error}");
                // Nobody else leaves our windows out, so those that closed just now have to be gone.
                if request.hide_own_windows {
                    std::thread::sleep(FADED.saturating_sub(began.elapsed()));
                }
            }
        }
    }
    let connected = Portal::connect_to(desktop.address.as_deref()).and_then(|portal| {
        // So that a permission is asked for by name, and remembered for this program.
        portal.register();
        let version = portal.property::<u32>(SCREENSHOT, "version")?;
        Ok((portal, version.ok_or_else(no_screenshots)?))
    });
    let (portal, version) = match connected {
        Ok(connected) => connected,
        Err(missing @ CaptureError::PortalMissing { .. }) => {
            let left = end.saturating_duration_since(Instant::now());
            return cast(left).map_err(|error| match error.is_unavailable() {
                true => {
                    log::info!("nor did sharing the screen work: {error}");
                    missing
                }
                false => error,
            });
        }
        Err(error) => return Err(error),
    };
    let targets = match version {
        3.. => portal
            .property(SCREENSHOT, "AvailableTargets")?
            .unwrap_or(0),
        _ => 0,
    };
    let mut last = no_screenshots();
    for way in ways(desktop, request.can_pick_area, version, targets) {
        match from_portal(&portal, way, Until::Time(end, timeout)) {
            Err(error) if error.is_unavailable() => {
                log::info!("the portal gave no picture of the screen ({way:?}): {error}");
                last = error;
            }
            result => return result,
        }
    }
    Err(last)
}

fn no_screenshots() -> CaptureError {
    CaptureError::PortalMissing {
        reason: "it has no Screenshot support for this desktop; install the portal backend for it \
                 (xdg-desktop-portal-kde, -gnome, -wlr, -hyprland)"
            .into(),
    }
}

/// Asks KWin for the screen that the user is at.
fn from_kwin(
    address: Option<&str>,
    request: &StillRequest,
    patience: Duration,
) -> Result<Still, CaptureError> {
    let connection = portal::connect(address, patience)?;
    let failed = |error| CaptureError::backend("KWin", error);
    let (reader, writer) = std::io::pipe()
        .map_err(|error| CaptureError::backend("cannot make a pipe for KWin", error))?;
    let options = Options::from([
        ("native-resolution", true.into()),
        ("include-cursor", false.into()),
        ("hide-caller-windows", request.hide_own_windows.into()),
    ]);
    let end = Instant::now() + patience;
    let (reply, data) = std::thread::scope(|scope| {
        // From before the call on, or KWin might wait for room in the pipe.
        let data = scope.spawn(move || read_until(reader, end));
        let body = (options, Fd::from(OwnedFd::from(writer)));
        let reply = connection.call_method(
            Some(KWIN),
            KWIN_OBJECT,
            Some(KWIN),
            "CaptureActiveScreen",
            &body,
        );
        // The last end for writing but KWin's own, so that the reader hears when it is done.
        drop(body);
        (reply, data.join())
    });
    portal::close(connection);
    let about: Results = reply
        .map_err(|error| failed(error.to_string()))?
        .body()
        .deserialize()
        .map_err(|error| failed(error.to_string()))?;
    let data = data
        .map_err(|_| failed("the picture was not read".into()))?
        .map_err(|error| failed(error.to_string()))?;
    let frame = kwin_frame(&about, &data)?;
    let screen = text(&about, "screen").map(|name| ScreenPlace::named(name));
    Ok(Still::of_screen(frame, screen))
}

/// Reads until the other end is closed.
fn read_until(mut reader: PipeReader, end: Instant) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let wait = Timespec::try_from(left).map_err(std::io::Error::other)?;
        let ready = match poll(&mut [PollFd::new(&reader, PollFlags::IN)], Some(&wait)) {
            Err(rustix::io::Errno::INTR) => continue,
            ready => ready?,
        };
        if ready == 0 {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let start = data.len();
        if start > MOST_BYTES {
            return Err(std::io::Error::other("the picture has no end"));
        }
        data.resize(start + (1 << 20), 0);
        // Does not block, as there is something, and gets no more than the pipe holds.
        let read = reader.read(&mut data[start..])?;
        data.truncate(start + read);
        if read == 0 {
            return Ok(data);
        }
    }
}

/// The picture that KWin has described and sent.
fn kwin_frame(about: &Results, data: &[u8]) -> Result<VideoFrame, CaptureError> {
    let number = |name: &str| about.get(name).and_then(|value| u32::try_from(value).ok());
    let found = || {
        let size = Size::new(number("width")?, number("height")?);
        Some((size, number("stride")?, number("format")?))
    };
    let is_raw = text(about, "type").is_some_and(|kind| kind == "raw");
    let (size, stride, format) = found()
        .filter(|_| is_raw)
        .ok_or_else(|| CaptureError::backend("KWin", "it did not describe its picture"))?;
    let layout = kwin_layout(format)?;
    let image = RawImage::with_stride(data, size, stride as usize, layout);
    let mut pixels = Vec::new();
    let size = to_bgra(&image, None, &mut pixels)?;
    let now = MediaClock::now();
    Ok(VideoFrame::packed(
        size.width,
        size.height,
        PixelFormat::Bgra8,
        pixels,
        now,
    )?)
}

/// The layout of a `QImage::Format`. A screen has nothing transparent, so its alpha means nothing.
fn kwin_layout(format: u32) -> Result<Layout, CaptureError> {
    match format {
        // RGB32, ARGB32 and ARGB32_Premultiplied are words, which begin with their lowest byte.
        4..=6 if cfg!(target_endian = "little") => Ok(Layout::Bgrx),
        4..=6 => Ok(Layout::Xrgb),
        // RGBX8888, RGBA8888 and RGBA8888_Premultiplied are bytes.
        16..=18 => Ok(Layout::Rgbx),
        _ => Err(CaptureError::NoUsableFormat {
            source_name: "KWin".into(),
            detail: format!("the format {format} of Qt"),
        }),
    }
}

/// Asks the portal, and takes the picture out of the file that it makes.
fn from_portal(portal: &Portal, way: Way, until: Until<'_>) -> Result<Still, CaptureError> {
    let mut options = Options::from([("handle_token", handle_token())]);
    match way {
        Way::Area => options.insert("target", TARGET_AREA.into()),
        Way::Interactive => options.insert("interactive", true.into()),
        Way::Whole => options.insert("interactive", false.into()),
    };
    let (code, results) = portal.request(SCREENSHOT, "Screenshot", &("", options), until)?;
    match (code, way) {
        (0, _) => {}
        // Not something the user has closed: access was denied, now or once and for all.
        (2.., Way::Whole) => {
            return Err(CaptureError::PermissionDenied {
                what: "the screen".into(),
                hint: "allow screenshots for Rizzy Deck in the privacy settings of the desktop"
                    .into(),
            });
        }
        (code, _) => return Err(refused(code)),
    }
    let address = text(&results, "uri").ok_or_else(|| broken("no picture"))?;
    let file = local_file(&address).ok_or_else(|| broken("the picture is not in a file here"))?;
    let (frame, left_behind) = collect(&file)?;
    Ok(Still {
        frame,
        is_area: way != Way::Whole,
        screen: None,
        left_behind,
    })
}

/// Reads the picture and deletes its file. Returns the file if that failed, also in the error if the picture
/// is of no use. One that is no picture is not touched.
fn collect(file: &Path) -> Result<(VideoFrame, Option<PathBuf>), CaptureError> {
    let bad = |reason: String| CaptureError::Image {
        path: file.to_owned(),
        reason,
    };
    let is_file = file.metadata().map_err(|error| bad(error.to_string()))?;
    if !is_file.is_file() {
        return Err(bad("it is no file".into()));
    }
    let bytes = std::fs::read(file).map_err(|error| bad(error.to_string()))?;
    let mut left_behind = None;
    if is_image(&bytes)
        && let Err(error) = std::fs::remove_file(file)
    {
        log::warn!("the screenshot of the desktop is still there: {error}");
        left_behind = Some(file.to_owned());
    }
    let frame = decode_image(&bytes).and_then(|(size, pixels, _)| {
        let (format, now) = (PixelFormat::Bgra8, MediaClock::now());
        VideoFrame::packed(size.width, size.height, format, pixels, now)
            .map_err(|error| error.to_string())
    });
    match (frame, left_behind) {
        (Ok(frame), left_behind) => Ok((frame, left_behind)),
        (Err(reason), Some(path)) => Err(CaptureError::LeftBehind { path, reason }),
        (Err(reason), None) => Err(bad(reason)),
    }
}

/// The path in a `file://` address of this computer.
fn local_file(address: &str) -> Option<PathBuf> {
    let rest = address.strip_prefix("file://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    if !host.is_empty() && host != "localhost" {
        return None;
    }
    let mut bytes = Vec::with_capacity(path.len());
    let mut left = path.as_bytes();
    while let Some((&byte, rest)) = left.split_first() {
        left = rest;
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let (digits, rest) = left.split_at_checked(2)?;
        left = rest;
        let digit = |byte: u8| char::from(byte).to_digit(16);
        let value = digit(digits[0])? * 16 + digit(digits[1])?;
        // At most 255. No path has a zero in it.
        bytes.push(u8::try_from(value).ok().filter(|byte| *byte != 0)?);
    }
    Some(OsString::from_vec(bytes).into())
}

#[cfg(test)]
#[path = "still_tests.rs"]
mod tests;
