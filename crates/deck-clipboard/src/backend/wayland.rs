//! The clipboard of a Wayland session, through the data-control protocol.
//!
//! An ordinary Wayland client sees the clipboard only while one of its windows has the keyboard.
//! `ext-data-control-v1`, and `wlr-data-control-unstable-v1` before it, show it to a program in the
//! background. KDE Plasma, Sway, Hyprland, niri, COSMIC and others have one of them; GNOME has
//! neither, and there the error of [`Wayland::open`] says so.
//!
//! One thread talks to the compositor. Reading what an application copied happens on another one,
//! because the application may be slow, and so does handing out what was put on the clipboard here.
//!
//! It is written on `wayland-client` rather than on a crate for clipboards: those either set and get
//! once and cannot watch, or bring an event loop of their own.

use super::pipes::{self, Waker, Woken};
use super::{Backend, Current, MAX_SAVED, Offer, PutId, Received, Selection, Sink, Unread};
use crate::content::{Content, KDE_SECRET, is_transfer};
use crate::error::{ClipboardError, Result};
use crate::ignore::Focus;
use deck_core::platform::PlatformError;
use flume::{Receiver, Sender};
use parking_lot::{Condvar, Mutex};
use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::globals::{BindError, GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::data_control::v1::client as ext;
use wayland_protocols_wlr::data_control::v1::client as wlr;

/// A type that nobody asks for. It tells that the clipboard has something of this process, whose
/// number is in its name.
const OURS: &str = "application/x-rizzy-deck-clipboard-";

/// How long an application may take to hand over everything that was asked for.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// How long it may take for one type when somebody waits for it.
const QUICK_READ_TIMEOUT: Duration = Duration::from_millis(500);
/// The same for all types together.
const CURRENT_TIMEOUT: Duration = Duration::from_secs(3);

/// The primary selection changes with every letter while text is being selected. It is read when it
/// has been the same for this long.
const PRIMARY_REST: Duration = Duration::from_millis(400);

fn error(error: impl std::fmt::Display) -> ClipboardError {
    ClipboardError::Service(format!("the Wayland compositor: {error}"))
}

/// Content that applications ask for.
type Served = Arc<Content>;

/// What the threads and the callers share.
#[derive(Default)]
struct Shared {
    clipboard: Mutex<Clipboard>,
    read: Condvar,
}

struct Clipboard {
    /// What is on each clipboard now.
    offers: [Option<Announced>; 2],
    /// What was put on the clipboard here, while it is there.
    ours: Option<(ObjectId, Served)>,
    /// Which one that is.
    put: PutId,
    /// When an application last read it.
    read_at: Option<Instant>,
}

impl Default for Clipboard {
    fn default() -> Self {
        Self {
            offers: [None, None],
            ours: None,
            put: PutId(0),
            read_at: None,
        }
    }
}

/// Something that was copied, with its types.
#[derive(Clone)]
struct Announced {
    offer: Arc<Handle>,
    types: Arc<Vec<String>>,
    /// Where the user was at that moment.
    source: Focus,
}

/// An offer, which is destroyed when nobody needs it any more.
struct Handle(Protocol);

enum Protocol {
    Ext(ext::ext_data_control_offer_v1::ExtDataControlOfferV1),
    Wlr(wlr::zwlr_data_control_offer_v1::ZwlrDataControlOfferV1),
}

impl Handle {
    fn receive(&self, mime: &str, fd: &OwnedFd) {
        match &self.0 {
            Protocol::Ext(offer) => offer.receive(mime.to_owned(), fd.as_fd()),
            Protocol::Wlr(offer) => offer.receive(mime.to_owned(), fd.as_fd()),
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        match &self.0 {
            Protocol::Ext(offer) => offer.destroy(),
            Protocol::Wlr(offer) => offer.destroy(),
        }
    }
}

impl Announced {
    fn read(
        &self,
        connection: &Connection,
        mime: &str,
        limit: usize,
        until: Instant,
    ) -> Result<Vec<u8>, Unread> {
        let failed = |error: &dyn std::fmt::Display| {
            log::debug!("cannot read {mime} from the clipboard: {error}");
            Unread::Failed
        };
        let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)
            .map_err(|error| failed(&error))?;
        self.offer.receive(mime, &writer);
        // The application has the only other end of it then, and closing it ends the reading.
        connection.flush().map_err(|error| failed(&error))?;
        drop(writer);
        pipes::read_all(reader, limit, until).map_err(|error| match error.kind() {
            std::io::ErrorKind::FileTooLarge => Unread::TooLarge,
            _ => failed(&error),
        })
    }

    fn is_sensitive(&self) -> bool {
        self.types.iter().any(|mime| mime == KDE_SECRET)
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

/// What the thread at the compositor knows.
struct State {
    shared: Arc<Shared>,
    /// The types of every offer that was announced and is not on a clipboard yet.
    announced: HashMap<ObjectId, (Handle, Vec<String>)>,
    /// Reads what applications copied.
    reader: Sender<(Selection, Option<Announced>)>,
    /// Is told about them, from the first [`Order::Watch`] on.
    sink: Option<Arc<dyn Sink>>,
    /// The compositor took the device away.
    finished: bool,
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
    fn select(&mut self, selection: Selection, offer: Option<ObjectId>) {
        let announced = offer.and_then(|id| self.announced.remove(&id));
        let announced = announced.map(|(offer, types)| Announced {
            offer: Arc::new(offer),
            types: Arc::new(types),
            source: self
                .sink
                .as_ref()
                .map(|sink| sink.focus())
                .unwrap_or_default(),
        });
        self.shared.clipboard.lock().offers[selection.index()] = announced.clone();
        let is_ours = |announced: &Announced| {
            let mine = own_type();
            announced.types.contains(&mine)
        };
        // The reader has to know that the last one is gone, whoever replaced it.
        let _ = (self.reader).send((selection, announced.filter(|offer| !is_ours(offer))));
    }

    fn send(&mut self, content: &Served, mime: &str, fd: OwnedFd) {
        if mime != KDE_SECRET {
            self.shared.clipboard.lock().read_at = Some(Instant::now());
            self.shared.read.notify_all();
        }
        let Some(data) = content.get(mime).cloned() else {
            return;
        };
        let write = move || {
            if let Err(error) = pipes::write_all(fd, &data) {
                log::debug!("an application stopped reading the clipboard: {error}");
            }
        };
        // The reader may be slow or stuck, which must not hold up the Wayland connection.
        let thread = std::thread::Builder::new().name("deck-clipboard-give".to_owned());
        if let Err(error) = thread.spawn(write) {
            log::warn!("cannot hand out the clipboard: {error}");
        }
    }

    fn cancelled(&mut self, source: &ObjectId) {
        let mut clipboard = self.shared.clipboard.lock();
        if clipboard.ours.as_ref().is_some_and(|(id, _)| id == source) {
            clipboard.ours = None;
            self.shared.read.notify_all();
        }
    }
}

fn own_type() -> String {
    format!("{OURS}{}", std::process::id())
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
                        let handle = Handle(Protocol::$variant(id.clone()));
                        state.announced.insert(id.id(), (handle, Vec::new()));
                    }
                    module::Event::Selection { id } => {
                        state.select(Selection::Clipboard, id.map(|offer| offer.id()));
                    }
                    module::Event::PrimarySelection { id } => {
                        state.select(Selection::Primary, id.map(|offer| offer.id()));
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
                if let module::Event::Offer { mime_type } = event
                    && let Some((_, types)) = state.announced.get_mut(&offer.id())
                    && !types.contains(&mime_type)
                {
                    types.push(mime_type);
                }
            }
        }

        impl Dispatch<$source, Served> for State {
            fn event(
                state: &mut Self,
                source: &$source,
                event: <$source as Proxy>::Event,
                content: &Served,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                use $source_mod as module;
                match event {
                    module::Event::Send { mime_type, fd } => state.send(content, &mime_type, fd),
                    module::Event::Cancelled => {
                        state.cancelled(&source.id());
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

fn bind(globals: &GlobalList, qh: &QueueHandle<State>) -> Result<(Device, &'static str, bool)> {
    let missing = |_: BindError| {
        PlatformError::unsupported(
            "The clipboard history",
            "this desktop does not let programs in the background see the clipboard: its Wayland \
             compositor has neither ext-data-control-v1 nor wlr-data-control-unstable-v1. KDE \
             Plasma, Sway and Hyprland have one; GNOME does not, so use a GNOME session on X11, or \
             another desktop",
        )
    };
    let seat: wl_seat::WlSeat = globals.bind(qh, 1..=1, ()).map_err(missing)?;
    if let Ok(manager) = globals
        .bind::<ext::ext_data_control_manager_v1::ExtDataControlManagerV1, _, _>(qh, 1..=1, ())
    {
        let device = manager.get_data_device(&seat, qh, ());
        return Ok((Device::Ext { manager, device }, "ext-data-control-v1", true));
    }
    let manager: wlr::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 =
        globals.bind(qh, 1..=2, ()).map_err(missing)?;
    let has_primary = manager.version() >= 2;
    let device = manager.get_data_device(&seat, qh, ());
    Ok((
        Device::Wlr { manager, device },
        "wlr-data-control-unstable-v1",
        has_primary,
    ))
}

/// What the callers want from the thread at the compositor.
enum Order {
    Set(Served, Sender<PutId>),
    Watch(Arc<dyn Sink>),
    Stop,
}

/// The clipboard of a Wayland session.
pub(super) struct Wayland {
    name: &'static str,
    has_primary: bool,
    connection: Connection,
    shared: Arc<Shared>,
    orders: Sender<Order>,
    waker: Waker,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Wayland {
    /// Connects to the compositor of the session.
    pub fn open() -> Result<Self> {
        let connection = Connection::connect_to_env().map_err(error)?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection).map_err(error)?;
        let (device, name, has_primary) = bind(&globals, &queue.handle())?;
        let shared = Arc::new(Shared::default());
        let (reader, to_read) = flume::unbounded();
        let mut state = State {
            shared: shared.clone(),
            announced: HashMap::new(),
            reader,
            sink: None,
            finished: false,
        };
        // The current clipboard is announced right away. It was copied before, so it is not news.
        queue.roundtrip(&mut state).map_err(error)?;
        let _ = to_read.drain();
        let (orders, ordered) = flume::unbounded();
        let (waker, woken) =
            pipes::waker().map_err(|error| ClipboardError::os("making a pipe", error))?;
        let compositor = Compositor {
            connection: connection.clone(),
            queue,
            state,
            device,
            ordered,
            woken,
            to_read,
        };
        let thread = std::thread::Builder::new()
            .name("deck-clipboard".to_owned())
            .spawn(move || compositor.run())
            .map_err(|error| ClipboardError::os("starting a thread", error))?;
        Ok(Self {
            name,
            has_primary,
            connection,
            shared,
            orders,
            waker,
            thread: Mutex::new(Some(thread)),
        })
    }

    fn order(&self, order: Order) -> Result<()> {
        self.orders
            .send(order)
            .map_err(|_| ClipboardError::Stopped)?;
        self.waker.wake();
        Ok(())
    }
}

impl Backend for Wayland {
    fn name(&self) -> &'static str {
        self.name
    }

    fn watch(&self, sink: Arc<dyn Sink>) -> Result<()> {
        self.order(Order::Watch(sink))
    }

    fn has_primary(&self) -> bool {
        self.has_primary
    }

    fn set(&self, content: &Content, passing: bool) -> Result<PutId> {
        let mut content = content.offered();
        if passing {
            content.set(KDE_SECRET, *b"secret");
        }
        if !content.is_empty() {
            content.set(own_type(), *b"");
        }
        let (done, set) = flume::bounded(1);
        self.order(Order::Set(Arc::new(content), done))?;
        set.recv_timeout(QUICK_READ_TIMEOUT * 4)
            .map_err(|_| ClipboardError::Service("the Wayland compositor did not answer".into()))
    }

    fn current(&self) -> Result<Current> {
        let (ours, offer) = {
            let clipboard = self.shared.clipboard.lock();
            let ours = clipboard.ours.as_ref().map(|(_, content)| content.clone());
            (ours, clipboard.offers[0].clone())
        };
        if let Some(content) = ours {
            let mut content = Content::clone(&content);
            content.remove(&own_type());
            let sensitive = content.get(KDE_SECRET).is_some();
            return Ok(Current {
                content,
                sensitive,
                unread: Vec::new(),
            });
        }
        let Some(offer) = offer else {
            return Ok(Current::default());
        };
        let mut current = Current {
            sensitive: offer.is_sensitive(),
            ..Current::default()
        };
        let end = Instant::now() + CURRENT_TIMEOUT;
        for mime in offer.types.iter().filter(|mime| !is_transfer(mime)) {
            let left = MAX_SAVED - current.content.size();
            let until = end.min(Instant::now() + QUICK_READ_TIMEOUT);
            match offer.read(&self.connection, mime, left, until) {
                Ok(data) => current.content.set(mime.clone(), data),
                Err(_) => current.unread.push(mime.clone()),
            }
        }
        Ok(current)
    }

    fn has(&self, put: PutId) -> bool {
        let clipboard = self.shared.clipboard.lock();
        clipboard.ours.is_some() && clipboard.put == put
    }

    fn wait_until_read(&self, since: Instant, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let mut clipboard = self.shared.clipboard.lock();
        let not_read = |clipboard: &mut Clipboard| {
            clipboard.ours.is_some() && clipboard.read_at.is_none_or(|at| at < since)
        };
        (self.shared.read).wait_while_until(&mut clipboard, not_read, until);
        clipboard.read_at.is_some_and(|at| at >= since)
    }

    fn stop(&self) {
        let _ = self.order(Order::Stop);
        let thread = self.thread.lock().take();
        if let Some(thread) = thread {
            super::join(thread);
        }
    }
}

impl Drop for Wayland {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The thread at the compositor.
struct Compositor {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    device: Device,
    ordered: Receiver<Order>,
    woken: Woken,
    /// For the reader, which starts with the first [`Order::Watch`].
    to_read: Receiver<(Selection, Option<Announced>)>,
}

impl Compositor {
    fn run(mut self) {
        let ended = self.serve();
        // Nothing here is on the clipboard any more once the connection is gone.
        self.state.shared.clipboard.lock().ours = None;
        if let (Err(error), Some(sink)) = (ended, self.state.sink.take()) {
            sink.lost(error);
        }
    }

    /// Handles events and orders until it is told to stop or the connection breaks.
    fn serve(&mut self) -> Result<()> {
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(error)?;
            self.woken.clear();
            while let Ok(order) = self.ordered.try_recv() {
                match order {
                    Order::Set(content, done) => {
                        let put = self.set(content);
                        // An error of the compositor shows here.
                        self.queue.roundtrip(&mut self.state).map_err(error)?;
                        let _ = done.send(put);
                    }
                    Order::Watch(new) => {
                        self.state.sink = Some(new.clone());
                        let reader = Reader {
                            connection: self.connection.clone(),
                            shared: self.state.shared.clone(),
                            sink: new,
                        };
                        let to_read = self.to_read.clone();
                        std::thread::Builder::new()
                            .name("deck-clipboard-read".to_owned())
                            .spawn(move || reader.run(&to_read))
                            .map_err(|error| ClipboardError::os("starting a thread", error))?;
                    }
                    Order::Stop => return Ok(()),
                }
            }
            if self.state.finished {
                return Err(error("it took the clipboard away"));
            }
            self.queue.flush().map_err(error)?;
            // `None` means that there are events to dispatch already.
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let [events, _] = pipes::wait([&guard.connection_fd(), &self.woken], None)
                .map_err(|error| ClipboardError::os("waiting for the compositor", error))?;
            if !events {
                continue;
            }
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(error(e)),
            }
        }
    }

    fn set(&mut self, content: Served) -> PutId {
        let qh = self.queue.handle();
        let types = content.formats().iter().map(|format| format.mime.clone());
        // The source that was there is cancelled after this one is on the clipboard.
        let id = match &self.device {
            Device::Ext { manager, device } => {
                let source = (!content.is_empty()).then(|| {
                    let source = manager.create_data_source(&qh, content.clone());
                    types.for_each(|mime| source.offer(mime));
                    source
                });
                device.set_selection(source.as_ref());
                source.map(|source| source.id())
            }
            Device::Wlr { manager, device } => {
                let source = (!content.is_empty()).then(|| {
                    let source = manager.create_data_source(&qh, content.clone());
                    types.for_each(|mime| source.offer(mime));
                    source
                });
                device.set_selection(source.as_ref());
                source.map(|source| source.id())
            }
        };
        let mut clipboard = self.state.shared.clipboard.lock();
        clipboard.ours = id.map(|id| (id, content));
        clipboard.read_at = None;
        clipboard.put.0 += 1;
        clipboard.put
    }
}

/// The thread that reads what applications copied.
struct Reader {
    connection: Connection,
    shared: Arc<Shared>,
    sink: Arc<dyn Sink>,
}

impl Reader {
    fn run(self, to_read: &Receiver<(Selection, Option<Announced>)>) {
        let mut primary: Option<(Instant, Announced)> = None;
        loop {
            let next = match &primary {
                Some((at, _)) => to_read.recv_deadline(*at),
                None => to_read.recv().map_err(Into::into),
            };
            match next {
                Ok((Selection::Clipboard, Some(offer))) => self.read(Selection::Clipboard, &offer),
                Ok((Selection::Clipboard, None)) => {}
                Ok((Selection::Primary, offer)) => {
                    primary = offer.map(|offer| (Instant::now() + PRIMARY_REST, offer));
                }
                Err(flume::RecvTimeoutError::Timeout) => {
                    if let Some((_, offer)) = primary.take() {
                        self.read(Selection::Primary, &offer);
                    }
                }
                Err(flume::RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn is_current(&self, selection: Selection, offer: &Announced) -> bool {
        let clipboard = self.shared.clipboard.lock();
        let current = clipboard.offers[selection.index()].as_ref();
        current.is_some_and(|current| Arc::ptr_eq(&current.offer, &offer.offer))
    }

    fn read(&self, selection: Selection, announced: &Announced) {
        // Something newer waits already.
        if !self.is_current(selection, announced) {
            return;
        }
        let offer = Offer {
            selection,
            types: announced.types.to_vec(),
            sensitive: announced.is_sensitive(),
            source: announced.source.clone(),
        };
        let wants = self.sink.offered(&offer);
        if wants.is_empty() {
            return;
        }
        let until = Instant::now() + READ_TIMEOUT;
        let received = wants.into_iter().map(|want| {
            let data = announced.read(&self.connection, &want.offered, want.limit, until);
            let data = data.map(Arc::from);
            Received { want, data }
        });
        let received = received.collect();
        // An application that lost the clipboard meanwhile may have stopped halfway.
        if self.is_current(selection, announced) {
            self.sink.received(&offer, received);
        }
    }
}
