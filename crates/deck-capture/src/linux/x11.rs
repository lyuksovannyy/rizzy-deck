//! X11: polls the server for pictures of a monitor or window.
//!
//! Pictures come through shared memory (MIT-SHM 1.2, passing a `memfd`), or over the socket when
//! the server is remote or old. Windows are captured from their Composite pixmap, so that other
//! windows on top do not show. The pointer is drawn from its XFixes image.
//!
//! Run here only against Xwayland, which shows X windows but a black desktop.

use super::mapping::Mapping;
use crate::convert::{CursorImage, Layout, RawImage};
use crate::error::CaptureError;
use crate::ffmpeg::{Area, FfmpegInput};
use crate::source::{CaptureOptions, CaptureSource, Size, SourceSpec, match_window};
use crate::still::{ScreenPlace, Still};
use crate::stream::{Backend, CaptureStream, Sink, StopSignal, spawn};
use deck_core::media::{MediaClock, VideoFrame};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use std::fmt::Display;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::errors::ReplyError;
use x11rb::protocol::composite::{self, ConnectionExt as _};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, Drawable, ImageFormat, ImageOrder, MapState, Window,
};
use x11rb::rust_connection::RustConnection;

fn failed(context: &'static str) -> impl Fn(ReplyError) -> CaptureError {
    move |error| CaptureError::backend(format!("X11: {context}"), error)
}

/// A request that could not even be sent.
fn unsent(error: impl Display) -> CaptureError {
    CaptureError::backend("X11: the connection is broken", error)
}

struct Server {
    connection: RustConnection,
    root: Window,
}

impl Server {
    fn connect() -> Result<Self, CaptureError> {
        let (connection, screen) = RustConnection::connect(None)
            .map_err(|error| CaptureError::backend("cannot connect to the X server", error))?;
        let root = connection.setup().roots[screen].root;
        Ok(Self { connection, root })
    }

    /// The size of all monitors together.
    fn size(&self) -> Option<Size> {
        let mut roots = self.connection.setup().roots.iter();
        let screen = roots.find(|screen| screen.root == self.root)?;
        Some(Size::new(
            screen.width_in_pixels.into(),
            screen.height_in_pixels.into(),
        ))
    }

    fn require(&self, extension: &'static str) -> Result<(), CaptureError> {
        match self.connection.extension_information(extension) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(CaptureError::backend(
                "X11",
                format!("the X server has no {extension} extension"),
            )),
            Err(error) => Err(unsent(error)),
        }
    }

    fn monitors(&self) -> Result<Vec<Monitor>, CaptureError> {
        self.require(randr::X11_EXTENSION_NAME)?;
        let reply = self
            .connection
            .randr_get_monitors(self.root, true)
            .map_err(unsent)?
            .reply()
            .map_err(failed("cannot list monitors"))?;
        reply
            .monitors
            .iter()
            .map(|monitor| {
                let name = self
                    .connection
                    .get_atom_name(monitor.name)
                    .map_err(unsent)?
                    .reply()
                    .map_err(failed("cannot name a monitor"))?;
                Ok(Monitor {
                    name: String::from_utf8_lossy(&name.name).into_owned(),
                    primary: monitor.primary,
                    area: Area {
                        x: monitor.x.into(),
                        y: monitor.y.into(),
                        size: Size::new(monitor.width.into(), monitor.height.into()),
                    },
                })
            })
            .collect()
    }

    fn atom(&self, name: &str) -> Result<Atom, CaptureError> {
        Ok(self
            .connection
            .intern_atom(false, name.as_bytes())
            .map_err(unsent)?
            .reply()
            .map_err(failed("cannot intern an atom"))?
            .atom)
    }

    /// The top-level windows the window manager knows, with program and title.
    fn windows(&self) -> Result<Vec<CaptureSource>, CaptureError> {
        let list = self
            .connection
            .get_property(
                false,
                self.root,
                self.atom("_NET_CLIENT_LIST")?,
                AtomEnum::WINDOW,
                0,
                4096,
            )
            .map_err(unsent)?
            .reply()
            .map_err(failed("cannot list windows"))?;
        let (utf8_title, utf8) = (self.atom("_NET_WM_NAME")?, self.atom("UTF8_STRING")?);
        let mut sources = Vec::new();
        for window in list.value32().into_iter().flatten() {
            let text = |property: Atom, kind: Atom| {
                let reply = self
                    .connection
                    .get_property(false, window, property, kind, 0, 1024)
                    .ok()?
                    .reply()
                    .ok()?;
                Some(reply.value).filter(|value| !value.is_empty())
            };
            // A window may close at any moment; it is then simply not listed.
            let Some(geometry) = self
                .connection
                .get_geometry(window)
                .map_err(unsent)?
                .reply()
                .ok()
            else {
                continue;
            };
            let title = text(utf8_title, utf8)
                .or_else(|| text(AtomEnum::WM_NAME.into(), AtomEnum::ANY.into()))
                .map(|title| String::from_utf8_lossy(&title).into_owned())
                .unwrap_or_default();
            // Instance and class, each with a zero after it.
            let app = text(AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())
                .and_then(|class| {
                    let class = class.split(|byte| *byte == 0).nth(1)?;
                    Some(String::from_utf8_lossy(class).into_owned())
                })
                .unwrap_or_default();
            let id = format!("x11:{window}");
            let name = if title.is_empty() { &app } else { &title };
            let name = if name.is_empty() { &id } else { name }.clone();
            let detail = app.clone();
            let spec = SourceSpec::Window {
                id: id.clone(),
                app,
                title,
            };
            sources.push(
                CaptureSource::new(spec, &id, name)
                    .detail(detail)
                    .sized(Size::new(geometry.width.into(), geometry.height.into())),
            );
        }
        Ok(sources)
    }

    fn find_window(&self, id: &str, app: &str, title: &str) -> Result<Window, CaptureError> {
        let windows = self.windows()?;
        match_window(&windows, id, app, title)
            .map(|window| window.info.id.as_str())
            // Without a window manager there is no list, but the id is still good.
            .or(app.is_empty().then_some(id))
            .and_then(|id| id.strip_prefix("x11:")?.parse().ok())
            .ok_or_else(|| CaptureError::NotFound(format!("the window \"{title}\"")))
    }
}

struct Monitor {
    name: String,
    primary: bool,
    area: Area,
}

pub(super) fn displays() -> Result<Vec<CaptureSource>, CaptureError> {
    let monitors = Server::connect()?.monitors()?;
    Ok(monitors
        .into_iter()
        .map(|monitor| {
            let spec = SourceSpec::Display {
                id: monitor.name.clone(),
            };
            let mut detail = monitor.area.size.to_string();
            if monitor.primary {
                detail.push_str(", primary");
            }
            CaptureSource::new(spec, &format!("x11:{}", monitor.name), monitor.name)
                .detail(detail)
                .sized(monitor.area.size)
        })
        .collect())
}

pub(super) fn windows() -> Result<Vec<CaptureSource>, CaptureError> {
    Server::connect()?.windows()
}

/// The monitor called `id`, or the primary one.
fn find_monitor(server: &Server, id: Option<&str>) -> Result<Monitor, CaptureError> {
    let mut monitors = server.monitors()?;
    let index = match id {
        Some(id) => monitors.iter().position(|monitor| monitor.name == id),
        None => monitors
            .iter()
            .position(|monitor| monitor.primary)
            .or(Some(0)),
    };
    index
        .filter(|index| *index < monitors.len())
        .map(|index| monitors.swap_remove(index))
        .ok_or_else(|| CaptureError::NotFound(format!("the display {}", id.unwrap_or_default())))
}

/// The name of the primary monitor.
pub(super) fn primary_display() -> Result<String, CaptureError> {
    Ok(find_monitor(&Server::connect()?, None)?.name)
}

pub(super) fn open_primary_display(
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    open_monitor(None, options)
}

/// The monitor under this point of the desktop, or else the primary one.
fn monitor_at(monitors: &[Monitor], (x, y): (i32, i32)) -> Option<&Monitor> {
    let is_there = |monitor: &&Monitor| {
        let area = monitor.area;
        let inside = |at: i32, start: i32, len: u32| {
            at >= start && i64::from(at) < i64::from(start) + i64::from(len)
        };
        inside(x, area.x, area.size.width) && inside(y, area.y, area.size.height)
    };
    let monitor = monitors.iter().find(is_there);
    monitor
        .or_else(|| monitors.iter().find(|monitor| monitor.primary))
        .or(monitors.first())
}

/// One picture of the monitor that the pointer is on.
pub(super) fn still(timeout: Duration) -> Result<Still, CaptureError> {
    let server = Server::connect()?;
    let pointer = server
        .connection
        .query_pointer(server.root)
        .map_err(unsent)?
        .reply()
        .map_err(failed("cannot ask for the pointer"))?;
    let monitors = server.monitors()?;
    let monitor = monitor_at(&monitors, (pointer.root_x.into(), pointer.root_y.into()))
        .ok_or_else(|| CaptureError::NotFound("a display".into()))?;
    let options = CaptureOptions {
        cursor: false,
        timeout,
        ..CaptureOptions::default()
    };
    let frame = open_display(&monitor.name, &options)?.next_frame(timeout)?;
    let screen = ScreenPlace {
        name: monitor.name.clone(),
        corner: Some((monitor.area.x, monitor.area.y)),
        desktop: server.size(),
    };
    Ok(Still::of_screen(frame, Some(screen)))
}

pub(super) fn open_display(
    id: &str,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    open_monitor(Some(id.to_owned()), options)
}

fn open_monitor(
    id: Option<String>,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let cursor = options.cursor;
    spawn(Backend::X11, options, move |sink, stop| {
        let server = Server::connect()?;
        let monitor = find_monitor(&server, id.as_deref())?;
        // Ask by name from now on, also when the primary display was meant.
        let id = monitor.name;
        let mut area = monitor.area;
        let mut grabber = Grabber::new(&server, cursor)?;
        let mut frames = 0u32;
        run(sink, stop, |sink| {
            // The resolution rarely changes, so looking once in a while is enough.
            frames = frames.wrapping_add(1);
            if frames.is_multiple_of(60) {
                area = find_monitor(&server, Some(&id))?.area;
            }
            grabber
                .grab(sink, server.root, area, (area.x, area.y))
                .map(Some)
        })
    })
}

pub(super) fn open_window(
    id: &str,
    app: &str,
    title: &str,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let cursor = options.cursor;
    let (id, app, title) = (id.to_owned(), app.to_owned(), title.to_owned());
    spawn(Backend::X11, options, move |sink, stop| {
        let server = Server::connect()?;
        let window = server.find_window(&id, &app, &title)?;
        let connection = &server.connection;
        server.require(composite::X11_EXTENSION_NAME)?;
        connection
            .composite_query_version(0, 4)
            .map_err(unsent)?
            .reply()
            .map_err(failed("Composite does not answer"))?;
        // Makes the server keep the whole window in a pixmap. Ends with the connection.
        connection
            .composite_redirect_window(window, composite::Redirect::AUTOMATIC)
            .map_err(unsent)?
            .check()
            .map_err(failed("cannot redirect the window"))?;
        let mut grabber = Grabber::new(&server, cursor)?;
        let mut pixmap: Option<(u32, Size)> = None;
        run(sink, stop, |sink| {
            let gone = |_| CaptureError::Ended("the window was closed".into());
            let attributes = connection
                .get_window_attributes(window)
                .map_err(unsent)?
                .reply()
                .map_err(gone)?;
            if attributes.map_state != MapState::VIEWABLE {
                // Minimized: nothing to see, and its pixmap is gone.
                if let Some((old, _)) = pixmap.take() {
                    connection.free_pixmap(old).map_err(unsent)?;
                }
                return Ok(None);
            }
            let geometry = connection
                .get_geometry(window)
                .map_err(unsent)?
                .reply()
                .map_err(gone)?;
            let size = Size::new(geometry.width.into(), geometry.height.into());
            // A pixmap keeps the size the window had when it was named.
            let drawable = match pixmap {
                Some((pixmap, known)) if known == size => pixmap,
                _ => {
                    if let Some((old, _)) = pixmap.take() {
                        connection.free_pixmap(old).map_err(unsent)?;
                    }
                    let new = connection.generate_id().map_err(unsent)?;
                    let named = connection
                        .composite_name_window_pixmap(window, new)
                        .map_err(unsent)?;
                    if named.check().is_err() {
                        return Ok(None);
                    }
                    pixmap = Some((new, size));
                    new
                }
            };
            let position = connection
                .translate_coordinates(window, server.root, 0, 0)
                .map_err(unsent)?
                .reply()
                .map_err(gone)?;
            let area = Area {
                x: geometry.border_width.into(),
                y: geometry.border_width.into(),
                size,
            };
            let origin = (position.dst_x.into(), position.dst_y.into());
            grabber.grab(sink, drawable, area, origin).map(Some)
        })
    })
}

/// Calls `grab` once per frame interval until it fails or the stream is closed.
fn run(
    sink: &mut Sink,
    stop: &StopSignal,
    mut grab: impl FnMut(&Sink) -> Result<Option<VideoFrame>, CaptureError>,
) -> Result<(), CaptureError> {
    let mut due = Instant::now();
    let mut failures = 0;
    loop {
        match grab(sink) {
            Ok(Some(frame)) => {
                failures = 0;
                sink.deliver(frame);
            }
            Ok(None) => {}
            // While a window is resized or a monitor changes, the server refuses single pictures.
            Err(CaptureError::Backend { context, message }) if failures < 10 => {
                log::debug!("{context}: {message}");
                failures += 1;
                sink.damaged();
            }
            Err(error) => return Err(error),
        }
        if failures == 0 {
            sink.ready();
        }
        due = (due + sink.interval()).max(Instant::now());
        if stop.wait_until(due) {
            return Ok(());
        }
    }
}

/// Fetches pictures of drawables.
struct Grabber<'a> {
    server: &'a Server,
    big_endian: bool,
    shared_memory: bool,
    segment: Option<(shm::Seg, Mapping, usize)>,
    cursor: Option<CursorTracker>,
}

impl<'a> Grabber<'a> {
    fn new(server: &'a Server, cursor: bool) -> Result<Self, CaptureError> {
        let connection = &server.connection;
        // Passing a memfd needs version 1.2.
        let shared_memory = server.require(shm::X11_EXTENSION_NAME).is_ok()
            && connection
                .shm_query_version()
                .map_err(unsent)?
                .reply()
                .is_ok_and(|version| (version.major_version, version.minor_version) >= (1, 2));
        let cursor = if cursor && server.require(xfixes::X11_EXTENSION_NAME).is_ok() {
            connection
                .xfixes_query_version(5, 0)
                .map_err(unsent)?
                .reply()
                .map_err(failed("XFixes does not answer"))?;
            Some(CursorTracker::default())
        } else {
            None
        };
        Ok(Self {
            server,
            big_endian: connection.setup().image_byte_order == ImageOrder::MSB_FIRST,
            shared_memory,
            segment: None,
            cursor,
        })
    }

    /// One picture of `area` of a drawable, whose top left corner is at `origin` on the desktop.
    fn grab(
        &mut self,
        sink: &Sink,
        drawable: Drawable,
        area: Area,
        origin: (i32, i32),
    ) -> Result<VideoFrame, CaptureError> {
        let pts = MediaClock::now();
        if let Some(cursor) = &mut self.cursor {
            cursor.update(self.server, origin)?;
        }
        if self.shared_memory {
            match self.grab_shared(sink, drawable, area, pts) {
                Ok(frame) => Ok(frame),
                // A remote server has the extension, but cannot use our memory.
                Err(error) if self.segment.is_none() => {
                    log::info!("no shared memory with the X server: {error}");
                    self.shared_memory = false;
                    self.grab_copied(sink, drawable, area, pts)
                }
                Err(error) => Err(error),
            }
        } else {
            self.grab_copied(sink, drawable, area, pts)
        }
    }

    fn grab_shared(
        &mut self,
        sink: &Sink,
        drawable: Drawable,
        area: Area,
        pts: Duration,
    ) -> Result<VideoFrame, CaptureError> {
        let connection = &self.server.connection;
        let len = area.size.pixels() as usize * 4;
        if self.segment.as_ref().is_none_or(|(_, _, size)| *size < len) {
            if let Some((old, ..)) = self.segment.take() {
                connection.shm_detach(old).map_err(unsent)?;
            }
            let io = |error| CaptureError::backend("cannot make shared memory", error);
            let memory = memfd_create("deck-capture", MemfdFlags::CLOEXEC).map_err(io)?;
            ftruncate(&memory, len as u64).map_err(io)?;
            let mapping = Mapping::new(&memory, 0, len)
                .map_err(|error| CaptureError::backend("cannot map shared memory", error))?;
            let segment = connection.generate_id().map_err(unsent)?;
            connection
                .shm_attach_fd(segment, memory, false)
                .map_err(unsent)?
                .check()
                .map_err(failed("cannot share memory"))?;
            self.segment = Some((segment, mapping, len));
        }
        let Some((segment, mapping, _)) = &self.segment else {
            return Err(CaptureError::backend("X11", "no shared memory"));
        };
        let (x, y, width, height) = request(area)?;
        let reply = connection
            .shm_get_image(
                drawable,
                x,
                y,
                width,
                height,
                !0,
                ImageFormat::Z_PIXMAP.into(),
                *segment,
                0,
            )
            .map_err(unsent)?
            .reply()
            .map_err(failed("cannot get a picture"))?;
        // SAFETY: the server writes only while it handles a request, and the only one has been
        // answered.
        let data = unsafe { mapping.bytes() };
        let layout = layout_of(reply.depth, self.big_endian)?;
        let image = RawImage::packed(data, area.size, layout);
        finish(sink, &image, self.cursor.as_ref(), pts)
    }

    fn grab_copied(
        &self,
        sink: &Sink,
        drawable: Drawable,
        area: Area,
        pts: Duration,
    ) -> Result<VideoFrame, CaptureError> {
        let (x, y, width, height) = request(area)?;
        let reply = self
            .server
            .connection
            .get_image(ImageFormat::Z_PIXMAP, drawable, x, y, width, height, !0)
            .map_err(unsent)?
            .reply()
            .map_err(failed("cannot get a picture"))?;
        let layout = layout_of(reply.depth, self.big_endian)?;
        let image = RawImage::packed(&reply.data, area.size, layout);
        finish(sink, &image, self.cursor.as_ref(), pts)
    }
}

fn layout_of(depth: u8, big_endian: bool) -> Result<Layout, CaptureError> {
    match (depth, big_endian) {
        (24, false) => Ok(Layout::Bgrx),
        (24, true) => Ok(Layout::Xrgb),
        (32, false) => Ok(Layout::Bgra),
        (32, true) => Ok(Layout::Argb),
        _ => Err(CaptureError::NoUsableFormat {
            source_name: "the X server".into(),
            detail: format!("a color depth of {depth} bits, 24 or 32 are needed"),
        }),
    }
}

/// Makes the frame and draws the pointer into it.
fn finish(
    sink: &Sink,
    image: &RawImage<'_>,
    cursor: Option<&CursorTracker>,
    pts: Duration,
) -> Result<VideoFrame, CaptureError> {
    sink.describe(format!("X11 {:?}", image.layout), image.size);
    sink.convert_with(image, None, pts, |pixels, size| {
        if let Some(cursor) = cursor {
            cursor.image.draw(pixels, size, cursor.position);
        }
        size
    })
}

/// The protocol has 16-bit coordinates.
fn request(area: Area) -> Result<(i16, i16, u16, u16), CaptureError> {
    let narrow = || {
        Some((
            i16::try_from(area.x).ok()?,
            i16::try_from(area.y).ok()?,
            u16::try_from(area.size.width).ok()?,
            u16::try_from(area.size.height).ok()?,
        ))
    };
    narrow().ok_or_else(|| CaptureError::Invalid("an area outside of the X screen".into()))
}

/// The pointer, whose image is stored anew only when it changes.
#[derive(Default)]
struct CursorTracker {
    serial: Option<u32>,
    image: CursorImage,
    /// Relative to the captured area.
    position: (i32, i32),
}

impl CursorTracker {
    fn update(&mut self, server: &Server, origin: (i32, i32)) -> Result<(), CaptureError> {
        let reply = server
            .connection
            .xfixes_get_cursor_image()
            .map_err(unsent)?
            .reply()
            .map_err(failed("cannot get the pointer"))?;
        if self.serial.replace(reply.cursor_serial) != Some(reply.cursor_serial) {
            self.image = CursorImage {
                // Premultiplied ARGB values: blue is the lowest byte.
                pixels: reply
                    .cursor_image
                    .iter()
                    .flat_map(|pixel| pixel.to_le_bytes())
                    .collect(),
                size: Size::new(reply.width.into(), reply.height.into()),
                hotspot: (reply.xhot.into(), reply.yhot.into()),
            };
        }
        self.position = (i32::from(reply.x) - origin.0, i32::from(reply.y) - origin.1);
        Ok(())
    }
}

/// The X display ffmpeg should connect to.
fn display_name() -> Result<String, CaptureError> {
    std::env::var("DISPLAY")
        .map_err(|_| CaptureError::backend("cannot find the X server", "DISPLAY is not set"))
}

pub(super) fn ffmpeg_display(id: Option<&str>) -> Result<FfmpegInput, CaptureError> {
    let monitor = find_monitor(&Server::connect()?, id)?;
    Ok(FfmpegInput::X11 {
        display: display_name()?,
        area: Some(monitor.area),
        window: None,
    })
}

pub(super) fn ffmpeg_window(id: &str, app: &str, title: &str) -> Result<FfmpegInput, CaptureError> {
    Ok(FfmpegInput::X11 {
        display: display_name()?,
        area: None,
        window: Some(Server::connect()?.find_window(id, app, title)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffmpeg;
    use x11rb::COPY_DEPTH_FROM_PARENT;
    use x11rb::protocol::xproto::{
        ConfigureWindowAux, CreateGCAux, CreateWindowAux, EventMask, Rectangle, WindowClass,
    };
    use x11rb::wrapper::ConnectionExt as _;

    const WAIT: Duration = Duration::from_secs(5);

    /// A window of one color with a red corner of 10 by 10 pixels.
    fn paint(server: &Server, window: Window, size: Size, color: u32) {
        let connection = &server.connection;
        for (color, w, h) in [(color, size.width, size.height), (0xFF_0000, 10, 10)] {
            let context = connection.generate_id().unwrap();
            let settings = CreateGCAux::new().foreground(color);
            connection.create_gc(context, window, &settings).unwrap();
            let area = Rectangle {
                x: 0,
                y: 0,
                width: w as u16,
                height: h as u16,
            };
            connection
                .poly_fill_rectangle(window, context, &[area])
                .unwrap();
            connection.free_gc(context).unwrap();
        }
        connection.sync().unwrap();
    }

    /// Waits for a frame of this size whose lower right corner has this color.
    fn expect(stream: &CaptureStream, size: Size, bgr: [u8; 3]) {
        let mut last = None;
        for _ in 0..60 {
            let frame = stream.next_frame(WAIT).unwrap();
            let end = frame.data().len() - 4;
            let found = (
                Size::new(frame.width(), frame.height()),
                [
                    frame.data()[end],
                    frame.data()[end + 1],
                    frame.data()[end + 2],
                ],
            );
            if found == (size, bgr) {
                assert_eq!(frame.data()[..4], [0, 0, 255, 255]);
                return;
            }
            last = Some(found);
        }
        panic!("the last frame was {last:?} instead of {:?}", (size, bgr));
    }

    #[test]
    #[ignore = "needs an X server, and shows a small window for a moment"]
    fn x11_window_capture() {
        let server = Server::connect().unwrap();
        let connection = &server.connection;
        let window = connection.generate_id().unwrap();
        let size = Size::new(200, 100);
        let settings = CreateWindowAux::new()
            .override_redirect(1)
            .event_mask(EventMask::EXPOSURE);
        connection
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                server.root,
                0,
                0,
                size.width as u16,
                size.height as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &settings,
            )
            .unwrap();
        connection.map_window(window).unwrap();
        connection.sync().unwrap();
        connection.wait_for_event().unwrap();
        paint(&server, window, size, 0x10_2030);

        let options = CaptureOptions {
            cursor: false,
            ..CaptureOptions::default()
        };
        let id = format!("x11:{window}");
        let stream = open_window(&id, "", "", &options).unwrap();
        expect(&stream, size, [0x30, 0x20, 0x10]);

        let input = ffmpeg_window(&id, "", "").unwrap();
        let program = ffmpeg::locate().unwrap();
        let other = ffmpeg::open(&program, &input, &options).unwrap();
        expect(&other, size, [0x30, 0x20, 0x10]);
        drop(other);

        let size = Size::new(150, 160);
        let change = ConfigureWindowAux::new()
            .width(size.width)
            .height(size.height);
        connection.configure_window(window, &change).unwrap();
        paint(&server, window, size, 0x00_FF00);
        expect(&stream, size, [0, 0xFF, 0]);

        connection.destroy_window(window).unwrap();
        connection.sync().unwrap();
        while stream.next_frame(WAIT).is_ok() {}
        assert!(
            matches!(stream.error(), Some(CaptureError::Ended(_))),
            "{stream:?}"
        );
    }

    #[test]
    #[ignore = "needs an X server"]
    fn x11_display_capture() {
        let display = displays().unwrap().swap_remove(0);
        let SourceSpec::Display { id } = &display.spec else {
            panic!("{display:?}");
        };
        let stream = open_display(id, &CaptureOptions::default()).unwrap();
        let frame = stream.next_frame(WAIT).unwrap();
        let size = Size::new(frame.width(), frame.height());
        assert_eq!(Some(size), display.size);
        windows().unwrap();
    }

    #[test]
    fn a_still_picture_is_of_the_monitor_with_the_pointer() {
        let monitor = |name: &str, x, width, primary| Monitor {
            name: name.into(),
            primary,
            area: Area {
                x,
                y: 0,
                size: Size::new(width, 1080),
            },
        };
        let monitors = [
            monitor("left", -1920, 1920, false),
            monitor("right", 0, 2560, true),
        ];
        let name = |at| monitor_at(&monitors, at).unwrap().name.as_str();
        assert_eq!(name((-1, 5)), "left");
        assert_eq!(name((-1920, 1079)), "left");
        assert_eq!(name((0, 0)), "right");
        // Where no monitor is, as one is not as high as the other.
        assert_eq!(name((-5, 1200)), "right");
        assert!(monitor_at(&[], (0, 0)).is_none());
    }

    #[test]
    fn areas_outside_of_the_protocol_are_refused() {
        let area = |x, width| Area {
            x,
            y: 0,
            size: Size::new(width, 1),
        };
        assert_eq!(request(area(-5, 65535)).unwrap(), (-5, 0, 65535, 1));
        assert!(request(area(40000, 1)).is_err());
        assert!(request(area(0, 65536)).is_err());
    }
}
