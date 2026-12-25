//! The clipboard of Windows. **Not run on this OS yet.**
//!
//! A window that nobody sees is on the list of `AddClipboardFormatListener`, which posts it a
//! message after every change. Everything about the clipboard happens on the thread of that window:
//! the clipboard belongs to a window, and only one program can have it open at a time.
//!
//! Formats are translated to MIME types and back:
//!
//! | Windows | here |
//! |---|---|
//! | `CF_UNICODETEXT` | plain text |
//! | `HTML Format` | `text/html`, without its header |
//! | `Rich Text Format` | `text/rtf` |
//! | `PNG`, or else `CF_DIBV5` or `CF_DIB` | `image/png` |
//! | `CF_HDROP` | `text/uri-list` |

use super::{Backend, Current, Offer, Received, Selection, Sink, USUAL_PASTE, Unread};
use crate::content::{Content, HTML, PNG, RTF, TEXT, URIS, uris_of};
use crate::error::{ClipboardError, Result};
use crate::ignore::SourceApp;
use flume::{Receiver, Sender};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, GlobalFree, HGLOBAL, HWND};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, EnumClipboardFormats,
    GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::{DROPFILES, DragQueryFileW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, GetWindowThreadProcessId,
    HWND_MESSAGE, MSG, PostMessageW, WM_APP, WM_CLIPBOARDUPDATE,
};

/// Tells the thread of the window that there is an [`Order`].
const WM_ORDER: u32 = WM_APP + 1;

/// How often the clipboard is tried when another program has it open, and how long between.
const TRIES: u32 = 20;
const BETWEEN_TRIES: Duration = Duration::from_millis(10);

/// How long a caller waits for the thread.
const ANSWER: Duration = Duration::from_secs(5);

/// Marks of content that is not for a history. The first two are Microsoft's; the last is an older
/// custom that password managers follow.
const EXCLUDE: &str = "ExcludeClipboardContentFromMonitorProcessing";
const CAN_INCLUDE: &str = "CanIncludeInClipboardHistory";
const CAN_UPLOAD: &str = "CanUploadToCloudClipboard";
const VIEWER_IGNORE: &str = "Clipboard Viewer Ignore";

/// The numbers of the formats that have a name.
struct Formats {
    html: u32,
    rtf: u32,
    png: u32,
    exclude: u32,
    can_include: u32,
    can_upload: u32,
    viewer_ignore: u32,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn register(name: &str) -> u32 {
    let name = wide(name);
    // SAFETY: `name` ends with a zero and lives until the call returns.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

impl Formats {
    fn register() -> Self {
        Self {
            html: register("HTML Format"),
            rtf: register("Rich Text Format"),
            png: register("PNG"),
            exclude: register(EXCLUDE),
            can_include: register(CAN_INCLUDE),
            can_upload: register(CAN_UPLOAD),
            viewer_ignore: register(VIEWER_IGNORE),
        }
    }

    /// The MIME type for a format, if it is one that is read.
    fn mime(&self, format: u32) -> Option<&'static str> {
        match format {
            f if f == u32::from(CF_UNICODETEXT) => Some(TEXT),
            f if f == u32::from(CF_HDROP) => Some(URIS),
            f if f == u32::from(CF_DIB) || f == u32::from(CF_DIBV5) || f == self.png => Some(PNG),
            f if f == self.html => Some(HTML),
            f if f == self.rtf => Some(RTF),
            _ => None,
        }
    }
}

/// The open clipboard, which is closed at the end.
struct Open;

impl Open {
    fn new(window: HWND) -> Result<Self> {
        for _ in 0..TRIES {
            // SAFETY: `window` belongs to this thread.
            if unsafe { OpenClipboard(window) } != 0 {
                return Ok(Self);
            }
            std::thread::sleep(BETWEEN_TRIES);
        }
        Err(last_error("opening the clipboard"))
    }

    /// The formats that the owner put there, the best first.
    fn formats(&self) -> Vec<u32> {
        let mut formats = Vec::new();
        let mut format = 0;
        loop {
            // SAFETY: the clipboard is open.
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                return formats;
            }
            formats.push(format);
        }
    }

    /// The bytes of a format that is a block of memory.
    fn read(&self, format: u32, limit: usize) -> Result<Vec<u8>, Unread> {
        // SAFETY: the clipboard is open. The handle stays valid until it is closed, and all formats
        // that are asked for here are memory blocks.
        unsafe {
            let handle = GetClipboardData(format);
            if handle.is_null() {
                return Err(Unread::Failed);
            }
            let size = GlobalSize(handle);
            if size > limit {
                return Err(Unread::TooLarge);
            }
            let data = GlobalLock(handle);
            if data.is_null() {
                return Err(Unread::Failed);
            }
            let copy = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
            GlobalUnlock(handle);
            Ok(copy)
        }
    }

    fn read_text(&self, limit: usize) -> Result<Vec<u8>, Unread> {
        let data = self.read(u32::from(CF_UNICODETEXT), limit.saturating_mul(2))?;
        let units: Vec<u16> = data
            .as_chunks()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|unit| *unit != 0)
            .collect();
        // Lines end with "\r\n" here; the history has them like everywhere else.
        let text = String::from_utf16_lossy(&units).replace("\r\n", "\n");
        match text.len() > limit {
            true => Err(Unread::TooLarge),
            false => Ok(text.into_bytes()),
        }
    }

    fn read_files(&self) -> Result<Vec<u8>, Unread> {
        // SAFETY: the clipboard is open, and the handle of this format is a list of files. The
        // buffer is as long as the call is told.
        let files = unsafe {
            let drop = GetClipboardData(u32::from(CF_HDROP));
            if drop.is_null() {
                return Err(Unread::Failed);
            }
            let count = DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0);
            let file = |index| {
                let length = DragQueryFileW(drop, index, std::ptr::null_mut(), 0);
                let mut name = vec![0_u16; length as usize + 1];
                let written = DragQueryFileW(drop, index, name.as_mut_ptr(), length + 1);
                name.truncate(written as usize);
                PathBuf::from(String::from_utf16_lossy(&name))
            };
            (0..count).map(file).collect::<Vec<_>>()
        };
        Ok(uris_of(&files).into_bytes())
    }

    fn read_image(&self, formats: &Formats, limit: usize) -> Result<Vec<u8>, Unread> {
        if let Ok(png) = self.read(formats.png, limit) {
            return Ok(png);
        }
        // Without compression it may be many times the limit and still fit as PNG.
        let raw = limit.saturating_mul(16);
        let dib = self
            .read(u32::from(CF_DIBV5), raw)
            .or_else(|_| self.read(u32::from(CF_DIB), raw))?;
        let png = png_of_dib(&dib).ok_or(Unread::Failed)?;
        match png.len() > limit {
            true => Err(Unread::TooLarge),
            false => Ok(png),
        }
    }

    fn read_mime(&self, formats: &Formats, mime: &str, limit: usize) -> Result<Vec<u8>, Unread> {
        match mime {
            TEXT => self.read_text(limit),
            HTML => {
                let data = self.read(formats.html, limit)?;
                Ok(html_of(&data).into_bytes())
            }
            RTF => {
                let mut data = self.read(formats.rtf, limit)?;
                while data.last() == Some(&0) {
                    data.pop();
                }
                Ok(data)
            }
            URIS => self.read_files(),
            PNG => self.read_image(formats, limit),
            _ => Err(Unread::Failed),
        }
    }

    fn is_sensitive(&self, formats: &Formats) -> bool {
        // SAFETY: the call only takes a number.
        let has = |format| unsafe { IsClipboardFormatAvailable(format) } != 0;
        if has(formats.exclude) || has(formats.viewer_ignore) {
            return true;
        }
        // A number that is zero for no. Something that is there and cannot be read means no too.
        has(formats.can_include)
            && self
                .read(formats.can_include, 64)
                .map_or(true, |data| data.iter().take(4).all(|byte| *byte == 0))
    }

    fn write(&self, format: u32, data: &[u8]) -> Result<()> {
        // SAFETY: the block is as large as what is copied into it. The system owns it after
        // `SetClipboardData` succeeded, and it is freed here otherwise.
        unsafe {
            let block: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1));
            if block.is_null() {
                return Err(last_error("making room for the clipboard"));
            }
            let to = GlobalLock(block);
            if to.is_null() {
                let error = last_error("making room for the clipboard");
                GlobalFree(block);
                return Err(error);
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), to.cast::<u8>(), data.len());
            GlobalUnlock(block);
            if SetClipboardData(format, block).is_null() {
                let error = last_error("filling the clipboard");
                GlobalFree(block);
                return Err(error);
            }
        }
        Ok(())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened it.
        unsafe { CloseClipboard() };
    }
}

fn last_error(what: &'static str) -> ClipboardError {
    ClipboardError::os(what, std::io::Error::last_os_error())
}

/// A bitmap without its file header, as PNG.
fn png_of_dib(dib: &[u8]) -> Option<Vec<u8>> {
    use image::codecs::bmp::BmpDecoder;
    let decoder = BmpDecoder::new_without_file_header(std::io::Cursor::new(dib)).ok()?;
    let image = image::DynamicImage::from_decoder(decoder).ok()?;
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// An image as a bitmap without its file header. What is transparent becomes white, because most
/// programs do not look at the transparency of a bitmap; the ones that do take the PNG.
fn dib_of(image: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(image).ok()?.into_rgba8();
    let mut flat = image::RgbImage::new(image.width(), image.height());
    for (from, to) in image.pixels().zip(flat.pixels_mut()) {
        let [r, g, b, a] = from.0;
        let over = |c: u8| {
            let (c, a) = (u32::from(c), u32::from(a));
            ((c * a + 255 * (255 - a) + 127) / 255) as u8
        };
        to.0 = [over(r), over(g), over(b)];
    }
    let mut bmp = std::io::Cursor::new(Vec::new());
    flat.write_to(&mut bmp, image::ImageFormat::Bmp).ok()?;
    const FILE_HEADER: usize = 14;
    bmp.into_inner().get(FILE_HEADER..).map(<[u8]>::to_vec)
}

/// Takes HTML out of the format that Windows wraps it in: a header with the offsets of its parts.
fn html_of(data: &[u8]) -> String {
    let text = String::from_utf8_lossy(data);
    let offset = |name: &str| {
        let rest = &text[text.find(name)? + name.len()..];
        let digits = rest.trim_start().split(|c: char| !c.is_ascii_digit());
        digits.into_iter().next()?.parse::<usize>().ok()
    };
    let part = |start: &str, end: &str| {
        let part = data.get(offset(start)?..offset(end)?)?;
        Some(String::from_utf8_lossy(part).into_owned())
    };
    part("StartFragment:", "EndFragment:")
        .or_else(|| part("StartHTML:", "EndHTML:"))
        .unwrap_or_else(|| text.trim_end_matches('\0').to_owned())
}

/// Wraps HTML the way Windows wants it.
fn wrap_html(html: &str) -> Vec<u8> {
    const BEFORE: &str = "<html><body>\r\n<!--StartFragment-->";
    const AFTER: &str = "<!--EndFragment-->\r\n</body></html>";
    let header = |html: usize, fragment: usize, fragment_end: usize, end: usize| {
        format!(
            "Version:0.9\r\nStartHTML:{html:010}\r\nEndHTML:{end:010}\r\n\
             StartFragment:{fragment:010}\r\nEndFragment:{fragment_end:010}\r\n"
        )
    };
    let start = header(0, 0, 0, 0).len();
    let fragment = start + BEFORE.len();
    let fragment_end = fragment + html.len();
    let end = fragment_end + AFTER.len();
    let header = header(start, fragment, fragment_end, end);
    format!("{header}{BEFORE}{html}{AFTER}\0").into_bytes()
}

/// A list of files as `CF_HDROP` has it: a header, the names, and an empty one at the end.
fn drop_files(files: &[PathBuf]) -> Vec<u8> {
    let header = std::mem::size_of::<DROPFILES>();
    let mut data = vec![0_u8; header];
    // `pFiles` is the first field and says where the names start; `fWide` is the last.
    data[..4].copy_from_slice(&(header as u32).to_le_bytes());
    data[header - 4..].copy_from_slice(&1_u32.to_le_bytes());
    for file in files {
        for unit in wide(&file.to_string_lossy()) {
            data.extend_from_slice(&unit.to_le_bytes());
        }
    }
    data.extend_from_slice(&[0, 0]);
    data
}

/// The program that put something on the clipboard.
fn owner() -> Option<SourceApp> {
    let mut path = [0_u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: the handles are checked, the process handle is closed, and the buffer is as long as
    // the call is told.
    let is_known = unsafe {
        let window = GetClipboardOwner();
        if window.is_null() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let known = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) != 0;
        CloseHandle(process);
        known
    };
    if !is_known {
        return None;
    }
    let path = String::from_utf16_lossy(&path[..length as usize]);
    let file = path.rsplit('\\').next().unwrap_or(&path);
    let name = file.strip_suffix(".exe").unwrap_or(file);
    // The first letter as people write it: "firefox.exe" is "Firefox".
    let mut chars = name.chars();
    let name = chars.next().map(|first| first.to_uppercase().chain(chars));
    Some(SourceApp {
        name: name.map(Iterator::collect).unwrap_or_default(),
        ids: vec![path],
    })
}

enum Order {
    Watch(Arc<dyn Sink>),
    Set(Content, bool, Sender<Result<()>>),
    Current(Sender<Result<Current>>),
    Stop,
}

/// The clipboard of Windows.
pub(super) struct Windows {
    orders: Sender<Order>,
    /// The window of the thread.
    window: AtomicIsize,
    /// The number of the clipboard's state after this process filled it.
    ours: Arc<AtomicU32>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Windows {
    /// Makes the window and starts listening.
    pub fn open() -> Result<Self> {
        let (orders, ordered) = flume::unbounded();
        let ours = Arc::new(AtomicU32::new(0));
        let (ready, made) = flume::bounded(1);
        let thread = {
            let ours = ours.clone();
            std::thread::Builder::new()
                .name("deck-clipboard".to_owned())
                .spawn(move || match Listener::new(ordered, ours) {
                    Ok(listener) => {
                        let _ = ready.send(Ok(listener.window as isize));
                        listener.run();
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                })
                .map_err(|error| ClipboardError::os("starting a thread", error))?
        };
        let window = made.recv().map_err(|_| ClipboardError::Stopped)??;
        Ok(Self {
            orders,
            window: AtomicIsize::new(window),
            ours,
            thread: Mutex::new(Some(thread)),
        })
    }

    fn order(&self, order: Order) -> Result<()> {
        self.orders
            .send(order)
            .map_err(|_| ClipboardError::Stopped)?;
        let window = self.window.load(Ordering::Relaxed) as HWND;
        // SAFETY: a window that is gone makes the call fail, and nothing is passed along.
        if unsafe { PostMessageW(window, WM_ORDER, 0, 0) } == 0 {
            return Err(last_error("reaching the clipboard's thread"));
        }
        Ok(())
    }

    fn ask<T>(&self, order: impl FnOnce(Sender<Result<T>>) -> Order) -> Result<T> {
        let (answer, answered) = flume::bounded(1);
        self.order(order(answer))?;
        answered
            .recv_timeout(ANSWER)
            .map_err(|_| ClipboardError::Service("another program keeps it open".into()))?
    }
}

impl Backend for Windows {
    fn name(&self) -> &'static str {
        "clipboard format listener"
    }

    fn watch(&self, sink: Arc<dyn Sink>) -> Result<()> {
        self.order(Order::Watch(sink))
    }

    fn set(&self, content: &Content, passing: bool) -> Result<()> {
        self.ask(|answer| Order::Set(content.clone(), passing, answer))
    }

    fn current(&self) -> Result<Current> {
        self.ask(Order::Current)
    }

    fn is_ours(&self) -> bool {
        // SAFETY: the call takes nothing.
        let now = unsafe { GetClipboardSequenceNumber() };
        now != 0 && now == self.ours.load(Ordering::Relaxed)
    }

    fn wait_until_read(&self, since: Instant, timeout: Duration) -> bool {
        std::thread::sleep(USUAL_PASTE.min(timeout).saturating_sub(since.elapsed()));
        true
    }

    fn stop(&self) {
        let _ = self.order(Order::Stop);
        let thread = self.thread.lock().take();
        if let Some(thread) = thread
            && thread.join().is_err()
        {
            log::error!("the thread of the clipboard panicked");
        }
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The window and its thread.
struct Listener {
    window: HWND,
    formats: Formats,
    ordered: Receiver<Order>,
    ours: Arc<AtomicU32>,
    sink: Option<Arc<dyn Sink>>,
    /// The state of the clipboard that was reported last.
    seen: u32,
}

impl Listener {
    fn new(ordered: Receiver<Order>, ours: Arc<AtomicU32>) -> Result<Self> {
        // A class that every process has: the messages that matter are posted, so they come out of
        // `GetMessageW` and need no procedure of the window.
        let class = wide("STATIC");
        // SAFETY: the class name ends with a zero and lives until the call returns.
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if window.is_null() {
            return Err(last_error("making a window for the clipboard"));
        }
        // From here on `Drop` destroys the window.
        let listener = Self {
            window,
            formats: Formats::register(),
            ordered,
            ours,
            sink: None,
            // SAFETY: the call takes nothing.
            seen: unsafe { GetClipboardSequenceNumber() },
        };
        // SAFETY: the window belongs to this thread.
        if unsafe { AddClipboardFormatListener(window) } == 0 {
            return Err(last_error("listening to the clipboard"));
        }
        Ok(listener)
    }

    fn run(mut self) {
        let mut message = MSG::default();
        loop {
            // SAFETY: `message` lives here, and the messages of all windows of this thread are
            // wanted.
            let got = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
            if got <= 0 {
                if let Some(sink) = &self.sink {
                    sink.lost(last_error("waiting for the clipboard"));
                }
                return;
            }
            match message.message {
                WM_CLIPBOARDUPDATE => self.changed(),
                WM_ORDER => {
                    while let Ok(order) = self.ordered.try_recv() {
                        match order {
                            Order::Watch(sink) => self.sink = Some(sink),
                            Order::Set(content, passing, answer) => {
                                let _ = answer.send(self.set(&content, passing));
                            }
                            Order::Current(answer) => {
                                let _ = answer.send(self.current());
                            }
                            Order::Stop => return,
                        }
                    }
                }
                // SAFETY: the message is the one that was just received.
                _ => unsafe {
                    DispatchMessageW(&message);
                },
            }
        }
    }

    fn sequence() -> u32 {
        // SAFETY: the call takes nothing.
        unsafe { GetClipboardSequenceNumber() }
    }

    fn changed(&mut self) {
        let now = Self::sequence();
        let is_ours = now == self.ours.load(Ordering::Relaxed);
        let is_new = std::mem::replace(&mut self.seen, now) != now;
        let Some(sink) = self.sink.clone() else {
            return;
        };
        if is_ours || !is_new {
            return;
        }
        if let Err(error) = self.read(&*sink, now) {
            log::debug!("cannot read the clipboard: {error}");
        }
    }

    fn read(&self, sink: &dyn Sink, now: u32) -> Result<()> {
        let offer = {
            let open = Open::new(self.window)?;
            let mut types: Vec<String> = Vec::new();
            for mime in open.formats().iter().filter_map(|f| self.formats.mime(*f)) {
                if !types.iter().any(|known| known == mime) {
                    types.push(mime.to_owned());
                }
            }
            Offer {
                selection: Selection::Clipboard,
                types,
                sensitive: open.is_sensitive(&self.formats),
                app: owner(),
            }
        };
        // Closed meanwhile, so that no other program has to wait.
        let wants = sink.offered(&offer);
        if wants.is_empty() {
            return Ok(());
        }
        let received = {
            let open = Open::new(self.window)?;
            if Self::sequence() != now {
                // The next message is about what is there now.
                return Ok(());
            }
            let received = wants.into_iter().map(|want| {
                let data = open.read_mime(&self.formats, &want.mime, want.limit);
                let data = data.map(Arc::from);
                Received { want, data }
            });
            received.collect()
        };
        sink.received(&offer, received);
        Ok(())
    }

    fn current(&self) -> Result<Current> {
        let open = Open::new(self.window)?;
        let mut content = Content::new();
        for format in open.formats() {
            if let Some(mime) = self.formats.mime(format)
                && content.get(mime).is_none()
                && let Ok(data) = open.read_mime(&self.formats, mime, super::MAX_SAVED)
            {
                content.set(mime, data);
            }
        }
        let sensitive = open.is_sensitive(&self.formats);
        Ok(Current { content, sensitive })
    }

    fn set(&self, content: &Content, passing: bool) -> Result<()> {
        {
            let open = Open::new(self.window)?;
            // SAFETY: the clipboard is open.
            if unsafe { EmptyClipboard() } == 0 {
                return Err(last_error("emptying the clipboard"));
            }
            if passing {
                open.write(self.formats.exclude, &[0; 4])?;
                open.write(self.formats.can_include, &[0; 4])?;
                open.write(self.formats.can_upload, &[0; 4])?;
            }
            if let Some(files) = content.files() {
                open.write(u32::from(CF_HDROP), &drop_files(&files))?;
            }
            for format in content.formats() {
                match format.mime.as_str() {
                    TEXT => {
                        let text = String::from_utf8_lossy(&format.data);
                        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
                        let units = wide(&text).into_iter().flat_map(u16::to_le_bytes);
                        let units: Vec<u8> = units.collect();
                        open.write(u32::from(CF_UNICODETEXT), &units)?;
                    }
                    HTML => {
                        let html = wrap_html(&String::from_utf8_lossy(&format.data));
                        open.write(self.formats.html, &html)?;
                    }
                    RTF => {
                        let mut rtf = format.data.to_vec();
                        rtf.push(0);
                        open.write(self.formats.rtf, &rtf)?;
                    }
                    mime if mime.starts_with("image/") => {
                        if mime == PNG {
                            open.write(self.formats.png, &format.data)?;
                        }
                        // Windows makes the other bitmap formats of this one.
                        if let Some(dib) = dib_of(&format.data) {
                            open.write(u32::from(CF_DIB), &dib)?;
                        }
                    }
                    _ => {}
                }
            }
        }
        self.ours.store(Self::sequence(), Ordering::Relaxed);
        Ok(())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: the window belongs to this thread and is not used after this.
        unsafe {
            RemoveClipboardFormatListener(self.window);
            DestroyWindow(self.window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_survives_its_header() {
        let html = "<b>größer</b>";
        assert_eq!(html_of(&wrap_html(html)), html);
        assert_eq!(html_of(b"<i>bare</i>\0"), "<i>bare</i>");
    }

    #[test]
    fn images_survive_as_bitmaps() {
        let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let dib = dib_of(png.get_ref()).unwrap();
        let back = image::load_from_memory(&png_of_dib(&dib).unwrap()).unwrap();
        assert_eq!(back.into_rgba8(), image);
    }

    #[test]
    fn lists_of_files_end_with_an_empty_name() {
        let data = drop_files(&[r"C:\a".into()]);
        let header = std::mem::size_of::<DROPFILES>();
        assert_eq!(data.len(), header + 2 * (4 + 1 + 1));
        assert!(data.ends_with(&[0; 4]));
    }
}
