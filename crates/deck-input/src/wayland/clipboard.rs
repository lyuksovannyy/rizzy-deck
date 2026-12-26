//! Pasting text: put it on the clipboard, press the paste shortcut, put the old content back.
//!
//! It uses `ext-data-control-v1`, or the older `wlr-data-control-v1`, which work without a window.
//! The text is marked as a secret the way password managers do it, so that Klipper and others that
//! know the mark do not keep it in their history.
//!
//! A Wayland clipboard lives in the client that owns it, so after pasting a thread keeps serving
//! the old content until something else is copied. If the app quits before that, the clipboard is
//! empty, unless the desktop keeps a copy (KDE Plasma does).

use super::{connect, dispatch_until, error};
use crate::error::{InputError, Result};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::OFlags;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_client::globals::{BindError, GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::data_control::v1::client as ext;
use wayland_protocols_wlr::data_control::v1::client as wlr;

const SERVICE: &str = "the clipboard";

/// The types that applications ask for when they want text.
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
];

/// The mark of a secret, and its content.
const SECRET: (&str, &str) = ("x-kde-passwordManagerHint", "secret");

/// Tells our own clipboard history (`deck_clipboard::role`) that this is no password that somebody
/// copied, but a text that is gone again in a moment.
const PASSING: &str = "application/x-rizzy-deck-passing";

/// More than this is not kept from the old clipboard; the types that fit are.
const MAX_SAVED: usize = 64 * 1024 * 1024;

/// How long the owner of the old clipboard may take to hand over one type.
const SAVE_TIMEOUT: Duration = Duration::from_millis(500);

/// How long clipboard managers get to look at the new clipboard before the paste shortcut, so that
/// they are not mistaken for the application that pastes.
const MANAGER_PAUSE: Duration = Duration::from_millis(60);

/// How long after the last request the old content comes back. Some applications ask for more than
/// one type.
const AFTER_PASTE: Duration = Duration::from_millis(150);

/// Data by MIME type.
type Content = Arc<Vec<(String, Vec<u8>)>>;

#[derive(Default)]
struct State {
    /// The types of every offer that was announced.
    offers: HashMap<u32, Vec<String>>,
    /// The offer that is on the clipboard.
    selection: Option<Offer>,
    /// The last time an application was given text.
    last_text: Option<Instant>,
    /// How often the content that is on the clipboard now was replaced.
    cancelled: u32,
    /// The compositor took the device away.
    finished: bool,
}

#[derive(Clone)]
enum Offer {
    Ext(ext::ext_data_control_offer_v1::ExtDataControlOfferV1),
    Wlr(wlr::zwlr_data_control_offer_v1::ZwlrDataControlOfferV1),
}

impl Offer {
    fn id(&self) -> u32 {
        match self {
            Self::Ext(offer) => offer.id().protocol_id(),
            Self::Wlr(offer) => offer.id().protocol_id(),
        }
    }

    fn receive(&self, mime: String, fd: &OwnedFd) {
        match self {
            Self::Ext(offer) => offer.receive(mime, fd.as_fd()),
            Self::Wlr(offer) => offer.receive(mime, fd.as_fd()),
        }
    }

    fn destroy(&self) {
        match self {
            Self::Ext(offer) => offer.destroy(),
            Self::Wlr(offer) => offer.destroy(),
        }
    }
}

enum Device {
    Ext {
        manager: ext::ext_data_control_manager_v1::ExtDataControlManagerV1,
        device: ext::ext_data_control_device_v1::ExtDataControlDeviceV1,
    },
    Wlr {
        manager: wlr::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
        device: wlr::zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    },
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: ignore wl_seat::WlSeat);

impl State {
    fn select(&mut self, offer: Option<Offer>) {
        if let Some(old) = std::mem::replace(&mut self.selection, offer) {
            self.offers.remove(&old.id());
            old.destroy();
        }
    }

    fn send(&mut self, content: &Content, mime: &str, fd: OwnedFd) {
        if TEXT_TYPES.contains(&mime) {
            self.last_text = Some(Instant::now());
        }
        let content = content.clone();
        let mime = mime.to_owned();
        // The reader may be slow or stuck, which must not hold up the Wayland connection.
        std::thread::spawn(move || {
            let Some((_, data)) = content.iter().find(|(name, _)| *name == mime) else {
                return;
            };
            if let Err(error) = write_all(fd, data) {
                log::debug!("an application stopped reading the clipboard: {error}");
            }
        });
    }
}

/// The two protocols are the same but for the names.
macro_rules! data_control {
    ($variant:ident, $manager:ty, $device:ty, $device_mod:path, $source:ty, $source_mod:path,
     $offer:ty, $offer_mod:path) => {
        delegate_noop!(State: $manager);

        impl Dispatch<$device, ()> for State {
            fn event(
                state: &mut Self,
                _: &$device,
                event: <$device as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                use $device_mod as module;
                match event {
                    module::Event::DataOffer { id } => {
                        state.offers.insert(id.id().protocol_id(), Vec::new());
                    }
                    module::Event::Selection { id } => state.select(id.map(Offer::$variant)),
                    module::Event::PrimarySelection { id: Some(offer) } => {
                        state.offers.remove(&offer.id().protocol_id());
                        offer.destroy();
                    }
                    module::Event::Finished => state.finished = true,
                    _ => {}
                }
            }

            event_created_child!(State, $device, [0 => ($offer, ())]);
        }

        impl Dispatch<$offer, ()> for State {
            fn event(
                state: &mut Self,
                offer: &$offer,
                event: <$offer as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                use $offer_mod as module;
                if let module::Event::Offer { mime_type } = event {
                    let types = state.offers.entry(offer.id().protocol_id()).or_default();
                    types.push(mime_type);
                }
            }
        }

        impl Dispatch<$source, Content> for State {
            fn event(
                state: &mut Self,
                source: &$source,
                event: <$source as Proxy>::Event,
                content: &Content,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                use $source_mod as module;
                match event {
                    module::Event::Send { mime_type, fd } => state.send(content, &mime_type, fd),
                    module::Event::Cancelled => {
                        state.cancelled += 1;
                        source.destroy();
                    }
                    _ => {}
                }
            }
        }
    };
}

data_control!(
    Ext,
    ext::ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext::ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext::ext_data_control_device_v1,
    ext::ext_data_control_source_v1::ExtDataControlSourceV1,
    ext::ext_data_control_source_v1,
    ext::ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext::ext_data_control_offer_v1
);
data_control!(
    Wlr,
    wlr::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    wlr::zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    wlr::zwlr_data_control_device_v1,
    wlr::zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
    wlr::zwlr_data_control_source_v1,
    wlr::zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    wlr::zwlr_data_control_offer_v1
);

/// A connection to the clipboard.
struct Clipboard {
    queue: EventQueue<State>,
    state: State,
    device: Device,
}

impl Clipboard {
    fn open() -> Result<Self> {
        let connection = connect()?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection).map_err(error)?;
        let device = bind(&globals, &queue.handle())?;
        let mut state = State::default();
        // The current clipboard is announced right away.
        queue.roundtrip(&mut state).map_err(error)?;
        Ok(Self {
            queue,
            state,
            device,
        })
    }

    /// Reads what is on the clipboard.
    fn save(&mut self) -> Result<Vec<(String, Vec<u8>)>> {
        let Some(offer) = self.state.selection.clone() else {
            return Ok(Vec::new());
        };
        let types = self
            .state
            .offers
            .get(&offer.id())
            .cloned()
            .unwrap_or_default();
        let mut saved: Vec<(String, Vec<u8>)> = Vec::new();
        let mut left = MAX_SAVED;
        for mime in types {
            if saved.iter().any(|(name, _)| *name == mime) {
                continue;
            }
            let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)
                .map_err(|error| InputError::os("making a pipe for the clipboard", error))?;
            offer.receive(mime.clone(), &writer);
            drop(writer);
            self.queue.flush().map_err(error)?;
            match read_all(reader, left, Instant::now() + SAVE_TIMEOUT) {
                Ok(data) => {
                    left -= data.len();
                    saved.push((mime, data));
                }
                Err(error) => log::warn!("the clipboard loses its {mime} content: {error}"),
            }
        }
        Ok(saved)
    }

    /// Puts content on the clipboard; nothing clears it.
    fn set(&mut self, content: Vec<(String, Vec<u8>)>) {
        let content: Content = Arc::new(content);
        let qh = self.queue.handle();
        let types = content.iter().map(|(mime, _)| mime.clone());
        match &self.device {
            Device::Ext { manager, device } => {
                let source = (!content.is_empty()).then(|| {
                    let source = manager.create_data_source(&qh, content.clone());
                    types.for_each(|mime| source.offer(mime));
                    source
                });
                device.set_selection(source.as_ref());
            }
            Device::Wlr { manager, device } => {
                let source = (!content.is_empty()).then(|| {
                    let source = manager.create_data_source(&qh, content.clone());
                    types.for_each(|mime| source.offer(mime));
                    source
                });
                device.set_selection(source.as_ref());
            }
        }
    }

    fn dispatch(
        &mut self,
        deadline: Option<Instant>,
        done: impl FnMut(&mut State) -> bool,
    ) -> Result<bool> {
        dispatch_until(&mut self.queue, &mut self.state, deadline, done).map_err(error)
    }

    /// Serves the content that was set until something else is copied.
    fn serve(mut self) {
        let before = self.state.cancelled;
        let result = self.dispatch(None, |state| state.cancelled > before || state.finished);
        if let Err(error) = result {
            log::debug!("stopped serving the clipboard: {error}");
        }
    }
}

fn bind(globals: &GlobalList, qh: &QueueHandle<State>) -> Result<Device> {
    let missing = |_: BindError| {
        InputError::unsupported(
            "pasting through the clipboard",
            "the compositor has neither ext-data-control-v1 nor wlr-data-control-v1",
        )
    };
    let seat: wl_seat::WlSeat = globals.bind(qh, 1..=1, ()).map_err(missing)?;
    if let Ok(manager) = globals
        .bind::<ext::ext_data_control_manager_v1::ExtDataControlManagerV1, _, _>(qh, 1..=1, ())
    {
        let device = manager.get_data_device(&seat, qh, ());
        return Ok(Device::Ext { manager, device });
    }
    let manager: wlr::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 =
        globals.bind(qh, 1..=2, ()).map_err(missing)?;
    let device = manager.get_data_device(&seat, qh, ());
    Ok(Device::Wlr { manager, device })
}

/// Writes everything, however slowly the other side reads.
fn write_all(fd: OwnedFd, data: &[u8]) -> std::io::Result<()> {
    // The application made the pipe. If it did so with O_NONBLOCK, this end has the flag too, and
    // writing would stop when the pipe is full.
    let flags = rustix::fs::fcntl_getfl(&fd)?;
    rustix::fs::fcntl_setfl(&fd, flags - OFlags::NONBLOCK)?;
    std::fs::File::from(fd).write_all(data)
}

/// Reads a pipe to its end, unless it takes too long or is too long.
fn read_all(fd: OwnedFd, limit: usize, deadline: Instant) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::from(fd);
    let mut data = Vec::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec::try_from(left).map_err(std::io::Error::other)?;
        let mut fds = [PollFd::new(&file, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Err(std::io::ErrorKind::TimedOut.into()),
            Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(error) => return Err(error.into()),
        }
        match file.read(&mut buffer)? {
            0 => return Ok(data),
            count if data.len() + count > limit => {
                return Err(std::io::ErrorKind::FileTooLarge.into());
            }
            count => data.extend_from_slice(&buffer[..count]),
        }
    }
}

/// Whether the compositor lets this process change the clipboard.
pub(crate) fn check() -> Result<()> {
    Clipboard::open().map(drop)
}

/// Copies the text. It stays on the clipboard until something else is copied or this process ends;
/// see the [module](self) documentation.
pub(crate) fn copy(text: &str) -> Result<()> {
    let mut clipboard = Clipboard::open()?;
    clipboard.set(text_content(text));
    // An error of the compositor shows here.
    let state = &mut clipboard.state;
    clipboard.queue.roundtrip(state).map_err(error)?;
    std::thread::Builder::new()
        .name("deck-clipboard".into())
        .spawn(move || clipboard.serve())
        .map_err(|error| InputError::os("starting a thread for the clipboard", error))?;
    Ok(())
}

fn text_content(text: &str) -> Vec<(String, Vec<u8>)> {
    TEXT_TYPES
        .iter()
        .map(|mime| (mime.to_string(), text.into()))
        .collect()
}

/// Pastes the text into the focused application. `press` presses the paste shortcut.
pub(crate) fn paste(
    text: &str,
    timeout: Duration,
    press: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let mut clipboard = Clipboard::open()?;
    let old = clipboard.save()?;
    let mut content = text_content(text);
    content.push((SECRET.0.into(), SECRET.1.into()));
    content.push((PASSING.into(), Vec::new()));
    clipboard.set(content);
    clipboard.dispatch(Some(Instant::now() + MANAGER_PAUSE), |_| false)?;

    let pressed_at = Instant::now();
    let pressed = press();
    let mut taken = false;
    if pressed.is_ok() {
        let deadline = pressed_at + timeout;
        loop {
            // Up to the timeout for the first request, then a moment for more.
            let last = clipboard.state.last_text.filter(|at| *at >= pressed_at);
            taken = last.is_some();
            let until = last.map_or(deadline, |at| at + AFTER_PASTE);
            if Instant::now() >= until || clipboard.state.cancelled > 0 {
                break;
            }
            clipboard.dispatch(Some(until), |state| {
                state.cancelled > 0 || state.last_text > last
            })?;
        }
    }

    // If something else was copied meanwhile, that is newer than the old content.
    if clipboard.state.cancelled == 0 {
        let empty = old.is_empty();
        clipboard.set(old);
        // The text's source is cancelled by this; `serve` waits for the next one.
        clipboard.dispatch(Some(Instant::now() + Duration::from_secs(1)), |state| {
            state.cancelled > 0
        })?;
        if !empty {
            std::thread::Builder::new()
                .name("deck-clipboard".into())
                .spawn(move || clipboard.serve())
                .map_err(|error| InputError::os("starting a thread for the clipboard", error))?;
        }
    }
    pressed?;
    if !taken {
        return Err(InputError::service(
            SERVICE,
            "no application took the text after the paste shortcut; \
             the focused one may use another shortcut",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Replaces the clipboard of the session.
    #[test]
    #[ignore = "needs a Wayland session with data control"]
    fn copies_without_a_window() {
        copy("copied by a test").unwrap();
        let saved = Clipboard::open().unwrap().save().unwrap();
        let text = saved.iter().find(|(mime, _)| mime == "text/plain");
        assert_eq!(text.unwrap().1, b"copied by a test");
    }

    #[test]
    fn pipes_are_read_to_the_end_or_the_limit() {
        let read = |data: &'static [u8], limit| {
            let (reader, writer) = rustix::pipe::pipe().unwrap();
            std::fs::File::from(writer).write_all(data).unwrap();
            read_all(reader, limit, Instant::now() + Duration::from_secs(5))
        };
        assert_eq!(read(b"hello", 5).unwrap(), b"hello");
        assert!(read(b"hello", 4).is_err());
        assert_eq!(read(b"", 4).unwrap(), b"");

        let (reader, _writer) = rustix::pipe::pipe().unwrap();
        let error = read_all(reader, 10, Instant::now()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn non_blocking_pipes_get_everything() {
        let data: Vec<u8> = (0..200_000).map(|index| index as u8).collect();
        let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::NONBLOCK).unwrap();
        let written = data.clone();
        let writing = std::thread::spawn(move || write_all(writer, &written));
        // The pipe is full before anybody reads.
        std::thread::sleep(Duration::from_millis(50));
        let read = read_all(reader, usize::MAX, Instant::now() + Duration::from_secs(5));
        writing.join().unwrap().unwrap();
        assert!(read.unwrap() == data);
    }
}
