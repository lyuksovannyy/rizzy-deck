//! The clipboard of an X11 session.
//!
//! The XFIXES extension tells when a selection gets a new owner. The content is then asked of the
//! owner, one target after another; large ones come in pieces (`INCR`). What is put on the clipboard
//! here is handed out the same way.
//!
//! There are two connections with a thread each. One watches and reads, and may have to wait for a
//! slow application. The other owns the clipboard and must answer meanwhile.

use super::pipes::{self, Waker, Woken};
use super::{Backend, Current, MAX_SAVED, Offer, Received, Selection, Sink, Unread};
use crate::content::{Content, KDE_SECRET};
use crate::error::{ClipboardError, Result};
use deck_core::platform::PlatformError;
use flume::{Receiver, Sender};
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent,
    Window, WindowClass,
};
use x11rb::protocol::{ErrorKind, Event, xfixes};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

x11rb::atom_manager! {
    /// The names that this needs.
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        MULTIPLE,
        TIMESTAMP,
        ATOM_PAIR,
        INCR,
        _RIZZY_DECK_CLIPBOARD,
    }
}

/// How long an application may take to hand over everything that was asked for.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// How long it may take for one target when somebody waits for it.
const QUICK_READ_TIMEOUT: Duration = Duration::from_millis(500);

/// How long the primary selection has to stay the same before it is read; it changes while text is
/// being selected.
const PRIMARY_REST: Duration = Duration::from_millis(400);

/// How long an application may take between the pieces of a large content that it reads here.
const GIVE_TIMEOUT: Duration = Duration::from_secs(10);

fn error(error: impl std::fmt::Display) -> ClipboardError {
    ClipboardError::Service(format!("the X server: {error}"))
}

/// A connection with a window that nobody sees.
struct Client {
    connection: RustConnection,
    window: Window,
    atoms: Atoms,
    /// Events that came while something else was waited for.
    pending: VecDeque<Event>,
}

impl Client {
    fn open() -> Result<Self> {
        let (connection, screen) = x11rb::connect(None).map_err(error)?;
        let atoms = Atoms::new(&connection)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id().map_err(error)?;
        let events = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        connection
            .create_window(
                0,
                window,
                root,
                -1,
                -1,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &events,
            )
            .map_err(error)?
            .check()
            .map_err(error)?;
        Ok(Self {
            connection,
            window,
            atoms,
            pending: VecDeque::new(),
        })
    }

    fn selection(&self, selection: Selection) -> Atom {
        match selection {
            Selection::Clipboard => self.atoms.CLIPBOARD,
            Selection::Primary => AtomEnum::PRIMARY.into(),
        }
    }

    /// The next event that is there already.
    fn poll(&mut self) -> Result<Option<Event>> {
        match self.pending.pop_front() {
            Some(event) => Ok(Some(event)),
            None => self.connection.poll_for_event().map_err(error),
        }
    }

    /// Waits for the event that `find` takes, and keeps the others for later.
    fn wait_for<T>(
        &mut self,
        until: Instant,
        mut find: impl FnMut(&Event) -> Option<T>,
    ) -> Result<Option<T>> {
        loop {
            while let Some(event) = self.connection.poll_for_event().map_err(error)? {
                if let Some(found) = find(&event) {
                    return Ok(Some(found));
                }
                self.pending.push_back(event);
            }
            let [ready] = pipes::wait([self.connection.stream()], Some(until))
                .map_err(|error| ClipboardError::os("waiting for the X server", error))?;
            if !ready {
                return Ok(None);
            }
        }
    }

    /// Asks the owner of a selection for one target.
    fn convert(
        &mut self,
        selection: Atom,
        target: Atom,
        limit: usize,
        until: Instant,
    ) -> Result<Result<Vec<u8>, Unread>> {
        let (window, property) = (self.window, self.atoms._RIZZY_DECK_CLIPBOARD);
        self.connection
            .delete_property(window, property)
            .map_err(error)?;
        self.connection
            .convert_selection(window, selection, target, property, CURRENT_TIME)
            .map_err(error)?;
        self.connection.flush().map_err(error)?;
        let answer = self.wait_for(until, |event| match event {
            Event::SelectionNotify(event)
                if event.selection == selection && event.target == target =>
            {
                Some(event.property)
            }
            _ => None,
        })?;
        if answer.is_none_or(|property| property == NONE) {
            return Ok(Err(Unread::Failed));
        }
        // Deleting the property is what asks for the first piece, so the events from before it are
        // about the property that said INCR.
        self.pending
            .retain(|event| !matches!(event, Event::PropertyNotify(_)));
        let (kind, data) = self.take_property()?;
        if kind != self.atoms.INCR {
            return Ok(match data.len() > limit {
                true => Err(Unread::TooLarge),
                false => Ok(data),
            });
        }
        let mut data = Vec::new();
        loop {
            let piece = self.wait_for(until, |event| match event {
                Event::PropertyNotify(event)
                    if event.atom == property && event.state == Property::NEW_VALUE =>
                {
                    Some(())
                }
                _ => None,
            })?;
            if piece.is_none() {
                return Ok(Err(Unread::Failed));
            }
            let (_, piece) = self.take_property()?;
            if piece.is_empty() {
                return Ok(Ok(data));
            }
            data.extend_from_slice(&piece);
            if data.len() > limit {
                // The owner stops when nobody deletes the property any more.
                return Ok(Err(Unread::TooLarge));
            }
        }
    }

    /// Reads and deletes the property that owners write to.
    fn take_property(&self) -> Result<(Atom, Vec<u8>)> {
        let property = self.atoms._RIZZY_DECK_CLIPBOARD;
        let reply = self
            .connection
            .get_property(true, self.window, property, AtomEnum::ANY, 0, u32::MAX / 4)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        Ok((reply.type_, reply.value))
    }

    /// The targets of the owner, with their names.
    fn targets(&mut self, selection: Atom, until: Instant) -> Result<Vec<(Atom, String)>> {
        let targets = self.atoms.TARGETS;
        let Ok(data) = self.convert(selection, targets, 64 * 1024, until)? else {
            return Ok(Vec::new());
        };
        let mut cookies = Vec::new();
        for bytes in data.as_chunks().0 {
            let atom = Atom::from_ne_bytes(*bytes);
            if atom != NONE {
                cookies.push((atom, self.connection.get_atom_name(atom).map_err(error)?));
            }
        }
        let mut targets = Vec::new();
        for (atom, cookie) in cookies {
            // An application may name an atom that does not exist.
            if let Ok(reply) = cookie.reply() {
                targets.push((atom, String::from_utf8_lossy(&reply.name).into_owned()));
            }
        }
        Ok(targets)
    }

    /// Whether the owner marked the content as a secret.
    fn is_sensitive(targets: &[(Atom, String)]) -> bool {
        targets.iter().any(|(_, name)| name == KDE_SECRET)
    }
}

/// Targets that are about the transfer and not content.
fn is_content(name: &str) -> bool {
    !matches!(
        name,
        "TARGETS" | "MULTIPLE" | "TIMESTAMP" | "SAVE_TARGETS" | "DELETE" | "INSERT_SELECTION"
    )
}

/// What the callers share with the thread that owns the clipboard.
#[derive(Default)]
struct Shared {
    clipboard: Mutex<Clipboard>,
    read: Condvar,
}

#[derive(Default)]
struct Clipboard {
    ours: Option<Arc<Content>>,
    read_at: Option<Instant>,
}

/// A thread and the way to end it.
struct Worker {
    stop: Sender<()>,
    waker: Waker,
    thread: std::thread::JoinHandle<()>,
}

impl Worker {
    fn stop(self) {
        let _ = self.stop.send(());
        self.waker.wake();
        if self.thread.join().is_err() {
            log::error!("a thread of the clipboard panicked");
        }
    }
}

/// The clipboard of an X11 session.
pub(super) struct X11 {
    shared: Arc<Shared>,
    puts: Sender<(Arc<Content>, Sender<Result<()>>)>,
    owner: Mutex<Option<Worker>>,
    watcher: Mutex<Option<Worker>>,
    owner_window: Window,
}

fn pipe_error(error: std::io::Error) -> ClipboardError {
    ClipboardError::os("making a pipe", error)
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map_err(|error| ClipboardError::os("starting a thread", error))
}

impl X11 {
    /// Connects to the X server of the session.
    pub fn open() -> Result<Self> {
        let client = Client::open()?;
        let extension = client
            .connection
            .extension_information(xfixes::X11_EXTENSION_NAME)
            .map_err(error)?;
        if extension.is_none() {
            return Err(PlatformError::unsupported(
                "The clipboard history",
                "the X server has no XFIXES extension, which tells when something was copied",
            )
            .into());
        }
        let shared = Arc::new(Shared::default());
        let (puts, to_put) = flume::unbounded();
        let (stop, stopped) = flume::bounded(1);
        let (waker, woken) = pipes::waker().map_err(pipe_error)?;
        let owner_window = client.window;
        let owner = Owner {
            client,
            shared: shared.clone(),
            to_put,
            stopped,
            woken,
            giving: Vec::new(),
            since: CURRENT_TIME,
        };
        let thread = spawn("deck-clipboard", move || owner.run())?;
        Ok(Self {
            shared,
            puts,
            owner: Mutex::new(Some(Worker {
                stop,
                waker,
                thread,
            })),
            watcher: Mutex::default(),
            owner_window,
        })
    }
}

impl Backend for X11 {
    fn name(&self) -> &'static str {
        "XFIXES"
    }

    fn has_primary(&self) -> bool {
        true
    }

    fn watch(&self, sink: Arc<dyn Sink>) -> Result<()> {
        let client = Client::open()?;
        let connection = &client.connection;
        connection
            .xfixes_query_version(5, 0)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        for selection in Selection::BOTH {
            let selection = client.selection(selection);
            let events = SelectionEventMask::SET_SELECTION_OWNER;
            connection
                .xfixes_select_selection_input(client.window, selection, events)
                .map_err(error)?
                .check()
                .map_err(error)?;
        }
        let (stop, stopped) = flume::bounded(1);
        let (waker, woken) = pipes::waker().map_err(pipe_error)?;
        let watcher = Watcher {
            client,
            ours: self.owner_window,
            stopped,
            woken,
            sink: sink.clone(),
        };
        let thread = spawn("deck-clipboard-read", move || {
            if let Err(error) = watcher.run() {
                sink.lost(error);
            }
        })?;
        *self.watcher.lock() = Some(Worker {
            stop,
            waker,
            thread,
        });
        Ok(())
    }

    fn set(&self, content: &Content, passing: bool) -> Result<()> {
        let mut content = content.offered();
        if passing {
            content.set(KDE_SECRET, *b"secret");
        }
        let (done, set) = flume::bounded(1);
        self.puts
            .send((Arc::new(content), done))
            .map_err(|_| ClipboardError::Stopped)?;
        match &*self.owner.lock() {
            Some(owner) => owner.waker.wake(),
            None => return Err(ClipboardError::Stopped),
        }
        set.recv_timeout(QUICK_READ_TIMEOUT * 4)
            .map_err(|_| ClipboardError::Service("the X server did not answer".into()))?
    }

    fn current(&self) -> Result<Current> {
        if let Some(content) = self.shared.clipboard.lock().ours.clone() {
            let sensitive = content.get(KDE_SECRET).is_some();
            let content = Content::clone(&content);
            return Ok(Current { content, sensitive });
        }
        let mut client = Client::open()?;
        let clipboard = client.atoms.CLIPBOARD;
        let targets = client.targets(clipboard, Instant::now() + QUICK_READ_TIMEOUT)?;
        let sensitive = Client::is_sensitive(&targets);
        let mut content = Content::new();
        for (atom, name) in targets {
            let left = MAX_SAVED - content.size();
            let until = Instant::now() + QUICK_READ_TIMEOUT;
            if is_content(&name)
                && let Ok(data) = client.convert(clipboard, atom, left, until)?
            {
                content.set(name, data);
            }
        }
        Ok(Current { content, sensitive })
    }

    fn is_ours(&self) -> bool {
        self.shared.clipboard.lock().ours.is_some()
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
        for worker in [&self.watcher, &self.owner] {
            let worker = worker.lock().take();
            if let Some(worker) = worker {
                worker.stop();
            }
        }
    }
}

impl Drop for X11 {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The thread that watches and reads.
struct Watcher {
    client: Client,
    /// The window that owns what this process put on the clipboard.
    ours: Window,
    stopped: Receiver<()>,
    woken: Woken,
    sink: Arc<dyn Sink>,
}

impl Watcher {
    fn run(mut self) -> Result<()> {
        let mut primary: Option<Instant> = None;
        loop {
            while let Some(event) = self.client.poll()? {
                let Event::XfixesSelectionNotify(event) = event else {
                    continue;
                };
                let is_foreign = event.owner != NONE && event.owner != self.ours;
                if event.selection == self.client.atoms.CLIPBOARD {
                    if is_foreign {
                        self.read(Selection::Clipboard)?;
                    }
                } else {
                    primary = is_foreign.then(|| Instant::now() + PRIMARY_REST);
                }
            }
            if primary.is_some_and(|at| at <= Instant::now()) {
                primary = None;
                self.read(Selection::Primary)?;
                continue;
            }
            pipes::wait([self.client.connection.stream(), &self.woken], primary)
                .map_err(|error| ClipboardError::os("waiting for the X server", error))?;
            self.woken.clear();
            if self.stopped.try_recv().is_ok() || self.stopped.is_disconnected() {
                return Ok(());
            }
        }
    }

    fn read(&mut self, selection: Selection) -> Result<()> {
        let until = Instant::now() + READ_TIMEOUT;
        let atom = self.client.selection(selection);
        let owner = |client: &Client| -> Result<Window> {
            let owner = client.connection.get_selection_owner(atom);
            Ok(owner.map_err(error)?.reply().map_err(error)?.owner)
        };
        let before = owner(&self.client)?;
        let targets = self.client.targets(atom, until)?;
        let content = targets.iter().filter(|(_, name)| is_content(name));
        let offer = Offer {
            selection,
            types: content.map(|(_, name)| name.clone()).collect(),
            sensitive: Client::is_sensitive(&targets),
            app: None,
        };
        let mut received = Vec::new();
        for want in self.sink.offered(&offer) {
            let target = targets.iter().find(|(_, name)| *name == want.offered);
            let data = match target {
                Some((target, _)) => self.client.convert(atom, *target, want.limit, until)?,
                None => Err(Unread::Failed),
            };
            received.push(Received {
                want,
                data: data.map(Arc::from),
            });
        }
        // The next event is about what another application copied meanwhile.
        if !received.is_empty() && owner(&self.client)? == before {
            self.sink.received(&offer, received);
        }
        Ok(())
    }
}

/// Content that goes to an application in pieces.
struct Giving {
    requestor: Window,
    property: Atom,
    target: Atom,
    data: Arc<[u8]>,
    sent: usize,
    /// When the application last took a piece.
    at: Instant,
}

/// The thread that owns the clipboard.
struct Owner {
    client: Client,
    shared: Arc<Shared>,
    to_put: Receiver<(Arc<Content>, Sender<Result<()>>)>,
    stopped: Receiver<()>,
    woken: Woken,
    giving: Vec<Giving>,
    /// The server's time when this became the owner.
    since: u32,
}

impl Owner {
    fn run(mut self) {
        let ended = self.serve();
        self.shared.clipboard.lock().ours = None;
        if let Err(error) = ended {
            log::warn!("the clipboard cannot be set any longer: {error}");
        }
    }

    fn serve(&mut self) -> Result<()> {
        loop {
            while let Some(event) = self.client.poll()? {
                match event {
                    Event::SelectionRequest(request) => self.answer(&request)?,
                    Event::SelectionClear(event)
                        if event.selection == self.client.atoms.CLIPBOARD =>
                    {
                        self.shared.clipboard.lock().ours = None;
                        self.shared.read.notify_all();
                    }
                    Event::PropertyNotify(event) if event.state == Property::DELETE => {
                        self.go_on(event.window, event.atom)?;
                    }
                    // The window of an application that asked is gone.
                    Event::Error(error) if error.error_kind != ErrorKind::Window => {
                        log::debug!("the X server refused a part of the clipboard: {error:?}");
                    }
                    _ => {}
                }
            }
            while let Ok((content, done)) = self.to_put.try_recv() {
                let _ = done.send(self.put(content));
            }
            self.giving
                .retain(|giving| giving.at.elapsed() < GIVE_TIMEOUT);
            self.client.connection.flush().map_err(error)?;
            if !self.client.pending.is_empty() {
                continue;
            }
            pipes::wait([self.client.connection.stream(), &self.woken], None)
                .map_err(|error| ClipboardError::os("waiting for the X server", error))?;
            self.woken.clear();
            if self.stopped.try_recv().is_ok() || self.stopped.is_disconnected() {
                return Ok(());
            }
        }
    }

    /// The time of the server, which decides who became the owner last. Changing a property tells it.
    fn now(&mut self) -> Result<u32> {
        let (window, property) = (self.client.window, self.client.atoms._RIZZY_DECK_CLIPBOARD);
        self.client
            .connection
            .change_property8(PropMode::APPEND, window, property, AtomEnum::STRING, &[])
            .map_err(error)?;
        self.client.connection.flush().map_err(error)?;
        let until = Instant::now() + QUICK_READ_TIMEOUT;
        let time = self.client.wait_for(until, |event| match event {
            Event::PropertyNotify(event) if event.window == window => Some(event.time),
            _ => None,
        })?;
        Ok(time.unwrap_or(CURRENT_TIME))
    }

    fn put(&mut self, content: Arc<Content>) -> Result<()> {
        let now = self.now()?;
        let clipboard = self.client.atoms.CLIPBOARD;
        let connection = &self.client.connection;
        let owner = if content.is_empty() {
            NONE
        } else {
            self.client.window
        };
        connection
            .set_selection_owner(owner, clipboard, now)
            .map_err(error)?;
        let reply = connection.get_selection_owner(clipboard).map_err(error)?;
        let is_owner = reply.reply().map_err(error)?.owner == self.client.window;
        if !content.is_empty() && !is_owner {
            return Err(error("another program holds the clipboard"));
        }
        self.since = now;
        let mut shared = self.shared.clipboard.lock();
        shared.ours = is_owner.then_some(content);
        shared.read_at = None;
        Ok(())
    }

    /// Hands out what an application asks for.
    fn answer(&mut self, request: &SelectionRequestEvent) -> Result<()> {
        let content = self.shared.clipboard.lock().ours.clone();
        // An old application leaves the property out and means the target.
        let property = if request.property == NONE {
            request.target
        } else {
            request.property
        };
        let is_ours = request.selection == self.client.atoms.CLIPBOARD
            && (request.time == CURRENT_TIME || request.time >= self.since);
        let given = match &content {
            Some(content) if is_ours => {
                self.give(content, request.requestor, request.target, property)?
            }
            _ => false,
        };
        let event = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if given { property } else { NONE },
        };
        self.client
            .connection
            .send_event(false, request.requestor, EventMask::NO_EVENT, event)
            .map_err(error)?;
        Ok(())
    }

    /// Writes one target to a property of the application's window. Whether there is one.
    fn give(
        &mut self,
        content: &Content,
        requestor: Window,
        target: Atom,
        property: Atom,
    ) -> Result<bool> {
        let atoms = self.client.atoms;
        let connection = &self.client.connection;
        if target == atoms.TARGETS {
            let mut targets = vec![atoms.TARGETS, atoms.TIMESTAMP, atoms.MULTIPLE];
            for format in content.formats() {
                targets.push(self.atom(&format.mime)?);
            }
            connection
                .change_property32(
                    PropMode::REPLACE,
                    requestor,
                    property,
                    AtomEnum::ATOM,
                    &targets,
                )
                .map_err(error)?;
            return Ok(true);
        }
        if target == atoms.TIMESTAMP {
            let since = [self.since];
            connection
                .change_property32(
                    PropMode::REPLACE,
                    requestor,
                    property,
                    AtomEnum::INTEGER,
                    &since,
                )
                .map_err(error)?;
            return Ok(true);
        }
        if target == atoms.MULTIPLE {
            return self.give_several(content, requestor, property);
        }
        let mut found = None;
        for format in content.formats() {
            if self.atom(&format.mime)? == target {
                found = Some(format);
                break;
            }
        }
        let Some(format) = found else {
            return Ok(false);
        };
        if format.mime != KDE_SECRET {
            self.shared.clipboard.lock().read_at = Some(Instant::now());
            self.shared.read.notify_all();
        }
        let connection = &self.client.connection;
        if format.data.len() <= self.piece() {
            connection
                .change_property8(PropMode::REPLACE, requestor, property, target, &format.data)
                .map_err(error)?;
            return Ok(true);
        }
        // The application deletes the property when it is ready for the first piece.
        let events = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        connection
            .change_window_attributes(requestor, &events)
            .map_err(error)?;
        let size = [u32::try_from(format.data.len()).unwrap_or(u32::MAX)];
        connection
            .change_property32(PropMode::REPLACE, requestor, property, atoms.INCR, &size)
            .map_err(error)?;
        self.giving.push(Giving {
            requestor,
            property,
            target,
            data: format.data.clone(),
            sent: 0,
            at: Instant::now(),
        });
        Ok(true)
    }

    /// Several targets at once: the property has pairs of a target and a property for it.
    fn give_several(
        &mut self,
        content: &Content,
        requestor: Window,
        property: Atom,
    ) -> Result<bool> {
        let pair = self.client.atoms.ATOM_PAIR;
        let connection = &self.client.connection;
        let reply = connection
            .get_property(false, requestor, property, pair, 0, 1024)
            .map_err(error)?
            .reply();
        let Ok(reply) = reply else {
            return Ok(false);
        };
        let Some(mut answers) = reply.value32().map(Iterator::collect::<Vec<_>>) else {
            return Ok(false);
        };
        for [target, to] in answers.as_chunks_mut().0 {
            let is_simple = *target != self.client.atoms.MULTIPLE;
            if !is_simple || !self.give(content, requestor, *target, *to)? {
                *to = NONE;
            }
        }
        self.client
            .connection
            .change_property32(PropMode::REPLACE, requestor, property, pair, &answers)
            .map_err(error)?;
        Ok(true)
    }

    /// An application took a piece: gives it the next one, or an empty one as the end.
    fn go_on(&mut self, requestor: Window, property: Atom) -> Result<()> {
        let size = self.piece();
        let is_it = |giving: &Giving| giving.requestor == requestor && giving.property == property;
        let Some(index) = self.giving.iter().position(is_it) else {
            return Ok(());
        };
        let giving = &mut self.giving[index];
        let end = giving.data.len().min(giving.sent + size);
        let piece = &giving.data[giving.sent..end];
        self.client
            .connection
            .change_property8(PropMode::REPLACE, requestor, property, giving.target, piece)
            .map_err(error)?;
        let is_over = piece.is_empty();
        giving.sent = end;
        giving.at = Instant::now();
        if is_over {
            self.giving.remove(index);
        }
        Ok(())
    }

    /// The largest property that is written at once.
    fn piece(&self) -> usize {
        // Half of the limit leaves room for the request around it.
        (self.client.connection.maximum_request_bytes() / 2).clamp(4096, 256 * 1024)
    }

    fn atom(&self, name: &str) -> Result<Atom> {
        // The server knows each after the first time, and answers in microseconds.
        let reply = (self.client.connection)
            .intern_atom(false, name.as_bytes())
            .map_err(error)?;
        Ok(reply.reply().map_err(error)?.atom)
    }
}
