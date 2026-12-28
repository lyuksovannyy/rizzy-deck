//! The clipboard of an X11 session.
//!
//! The XFIXES extension tells when a selection gets a new owner. The content is then asked of the
//! owner, one target after another; large ones come in pieces (`INCR`). What is put on the clipboard
//! here is handed out the same way.
//!
//! There are two connections with a thread each. One watches and reads, and may have to wait for a
//! slow application. The other owns the clipboard and must answer meanwhile.

use super::pipes::{self, Waker, Woken};
use super::{Backend, Current, MAX_SAVED, Offer, PutId, Received, Selection, Sink, Unread};
use super::{is_content, offer_of, selected_text, text_wanted};
use crate::content::{Content, KDE_SECRET};
use crate::error::{ClipboardError, Result, Skipped};
use crate::ignore::Focus;
use crate::role::Role;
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
/// The same for all targets together.
const CURRENT_TIMEOUT: Duration = Duration::from_secs(3);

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
    pending: VecDeque<Noticed>,
    /// Knows where the user is when something is copied.
    sink: Option<Arc<dyn Sink>>,
}

/// An event, and where the user was when it came, if it says that something was copied.
struct Noticed {
    event: Event,
    source: Focus,
    at: Instant,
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
            sink: None,
        })
    }

    fn selection(&self, selection: Selection) -> Atom {
        match selection {
            Selection::Clipboard => self.atoms.CLIPBOARD,
            Selection::Primary => AtomEnum::PRIMARY.into(),
        }
    }

    /// The next event that is there already.
    fn poll(&mut self) -> Result<Option<Noticed>> {
        if let Some(noticed) = self.pending.pop_front() {
            return Ok(Some(noticed));
        }
        let event = self.connection.poll_for_event().map_err(error)?;
        Ok(event.map(|event| self.notice(event)))
    }

    fn notice(&self, event: Event) -> Noticed {
        let source = match (&event, &self.sink) {
            (Event::XfixesSelectionNotify(_), Some(sink)) => sink.focus(),
            _ => Focus::default(),
        };
        Noticed {
            event,
            source,
            at: Instant::now(),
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
                let noticed = self.notice(event);
                self.pending.push_back(noticed);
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
            .retain(|noticed| !matches!(noticed.event, Event::PropertyNotify(_)));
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

    /// The window that has a selection.
    fn owner(&self, selection: Atom) -> Result<Window> {
        let owner = self.connection.get_selection_owner(selection);
        Ok(owner.map_err(error)?.reply().map_err(error)?.owner)
    }

    /// Whether the owner marked the content as a secret.
    fn is_sensitive(targets: &[(Atom, String)]) -> bool {
        targets.iter().any(|(_, name)| name == KDE_SECRET)
    }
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
    /// Counts what was put there.
    puts: u64,
    read_at: Option<Instant>,
    /// How often another application copied something, since this watches.
    changes: u64,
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
        super::join(self.thread);
    }
}

/// The clipboard of an X11 session.
pub(super) struct X11 {
    shared: Arc<Shared>,
    puts: Sender<(Arc<Content>, Sender<Result<PutId>>)>,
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
        let mut client = Client::open()?;
        client.sink = Some(sink.clone());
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
            shared: self.shared.clone(),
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

    fn set(&self, content: &Content, passing: bool) -> Result<PutId> {
        let content = offer_of(content, passing);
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
            let content = Content::clone(&content).without_notes();
            return Ok(Current {
                content,
                sensitive,
                unread: Vec::new(),
            });
        }
        let mut client = Client::open()?;
        let clipboard = client.atoms.CLIPBOARD;
        if client.owner(clipboard)? == NONE {
            return Ok(Current::default());
        }
        let end = Instant::now() + CURRENT_TIMEOUT;
        let targets = client.targets(clipboard, Instant::now() + QUICK_READ_TIMEOUT)?;
        let mut current = Current {
            sensitive: Client::is_sensitive(&targets),
            ..Current::default()
        };
        if targets.is_empty() {
            // There is something, and its owner does not say what.
            current.unread.push("TARGETS".to_owned());
        }
        for (atom, name) in targets {
            if !is_content(&name) {
                continue;
            }
            let left = MAX_SAVED - current.content.size();
            let until = end.min(Instant::now() + QUICK_READ_TIMEOUT);
            match client.convert(clipboard, atom, left, until)? {
                Ok(data) => current.content.set(name, data),
                Err(_) => current.unread.push(name),
            }
        }
        Ok(current)
    }

    fn changes(&self) -> u64 {
        self.shared.clipboard.lock().changes
    }

    fn primary_text(&self) -> Result<Option<String>> {
        let mut client = Client::open()?;
        let primary = client.selection(Selection::Primary);
        if client.owner(primary)? == NONE {
            return Ok(None);
        }
        let until = Instant::now() + QUICK_READ_TIMEOUT;
        let targets = client.targets(primary, until)?;
        if Client::is_sensitive(&targets) {
            return Err(ClipboardError::NotKept(Skipped::Sensitive));
        }
        let names: Vec<String> = targets.iter().map(|(_, name)| name.clone()).collect();
        let Some(want) = text_wanted(&names) else {
            return Ok(None);
        };
        let target = targets.iter().find(|(_, name)| *name == want.offered);
        let Some((target, _)) = target else {
            return Ok(None);
        };
        selected_text(client.convert(primary, *target, want.limit, until)?)
    }

    fn has(&self, put: PutId) -> bool {
        let clipboard = self.shared.clipboard.lock();
        clipboard.ours.is_some() && clipboard.puts == put.0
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
    shared: Arc<Shared>,
    stopped: Receiver<()>,
    woken: Woken,
    sink: Arc<dyn Sink>,
}

impl Watcher {
    fn run(mut self) -> Result<()> {
        let mut primary: Option<(Instant, Focus, Instant)> = None;
        loop {
            while let Some(Noticed { event, source, at }) = self.client.poll()? {
                let Event::XfixesSelectionNotify(event) = event else {
                    continue;
                };
                let is_foreign = event.owner != NONE && event.owner != self.ours;
                if event.selection == self.client.atoms.CLIPBOARD {
                    if is_foreign {
                        self.read(Selection::Clipboard, source, at)?;
                    }
                } else {
                    primary = is_foreign.then(|| (Instant::now() + PRIMARY_REST, source, at));
                }
            }
            if let Some((_, source, at)) = primary.take_if(|(until, ..)| *until <= Instant::now()) {
                self.read(Selection::Primary, source, at)?;
                continue;
            }
            let until = primary.as_ref().map(|(until, ..)| *until);
            pipes::wait([self.client.connection.stream(), &self.woken], until)
                .map_err(|error| ClipboardError::os("waiting for the X server", error))?;
            self.woken.clear();
            if self.stopped.try_recv().is_ok() || self.stopped.is_disconnected() {
                return Ok(());
            }
        }
    }

    fn read(&mut self, selection: Selection, source: Focus, at: Instant) -> Result<()> {
        let until = Instant::now() + READ_TIMEOUT;
        let atom = self.client.selection(selection);
        let before = self.client.owner(atom)?;
        let targets = self.client.targets(atom, until)?;
        let is_said = |name: &str| Role::of(name) != Role::Bookkeeping;
        let types = targets.iter().map(|(_, name)| name.clone());
        let offer = Offer {
            selection,
            types: types.filter(|name| is_said(name)).collect(),
            sensitive: Client::is_sensitive(&targets),
            source,
            at,
        };
        if selection == Selection::Clipboard && !offer.is_reoffer() {
            self.shared.clipboard.lock().changes += 1;
        }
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
        if !received.is_empty() && self.client.owner(atom)? == before {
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
    to_put: Receiver<(Arc<Content>, Sender<Result<PutId>>)>,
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
            while let Some(Noticed { event, .. }) = self.client.poll()? {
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

    fn put(&mut self, content: Arc<Content>) -> Result<PutId> {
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
            return Err(ClipboardError::NotTaken);
        }
        self.since = now;
        let mut shared = self.shared.clipboard.lock();
        shared.ours = is_owner.then_some(content);
        shared.read_at = None;
        shared.puts += 1;
        Ok(PutId(shared.puts))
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

/// `cargo test -p deck-clipboard --no-run`, then `scripts/clipboard-session.sh env -u WAYLAND_DISPLAY
/// <the test binary> --ignored --test-threads=1 private_xwayland`
#[cfg(test)]
mod private_xwayland {
    use super::*;

    /// Selects a text as another program, and stays its owner until the end of the process.
    fn select(content: Content) {
        let client = Client::open().unwrap();
        let primary = client.selection(Selection::Primary);
        let shared = Arc::new(Shared::default());
        shared.clipboard.lock().ours = Some(Arc::new(content));
        let (window, connection) = (client.window, &client.connection);
        connection
            .set_selection_owner(window, primary, CURRENT_TIME)
            .unwrap();
        assert_eq!(client.owner(primary).unwrap(), window);
        let (_, to_put) = flume::unbounded();
        let (stop, stopped) = flume::bounded(1);
        let (waker, woken) = pipes::waker().unwrap();
        // It answers for the clipboard, so that has to be the primary selection here.
        let mut client = client;
        client.atoms.CLIPBOARD = primary;
        let owner = Owner {
            client,
            shared,
            to_put,
            stopped,
            woken,
            giving: Vec::new(),
            since: CURRENT_TIME,
        };
        std::mem::forget((stop, waker));
        std::thread::spawn(move || owner.run());
    }

    /// As the viewer uses it, which does not watch the clipboard.
    #[test]
    #[ignore = "replaces the selection: run it with scripts/clipboard-session.sh"]
    fn a_picture_is_there_until_something_else_is_copied() {
        let is_private = std::env::var_os("RIZZY_DECK_CLIPBOARD_TEST").is_some_and(|on| on == "1");
        assert!(is_private, "use scripts/clipboard-session.sh");
        let (viewer, other) = (X11::open().unwrap(), X11::open().unwrap());
        let picture = Content::new().with("image/png", *b"a picture");
        let put = viewer.set(&picture, false).unwrap();
        let found = other.current().unwrap().content;
        assert_eq!(
            found.get("image/png").map(|it| &**it),
            Some(&b"a picture"[..])
        );
        assert!(viewer.has(put));
        other.set(&Content::text("other"), false).unwrap();
        // The server tells the old owner a moment later.
        std::thread::sleep(Duration::from_millis(300));
        assert!(!viewer.has(put));
    }

    #[test]
    #[ignore = "replaces the selection: run it with scripts/clipboard-session.sh"]
    fn the_selected_text_is_read_without_a_copy() {
        let is_private = std::env::var_os("RIZZY_DECK_CLIPBOARD_TEST").is_some_and(|on| on == "1");
        assert!(is_private, "use scripts/clipboard-session.sh");
        let clipboard = X11::open().unwrap();
        select(Content::text("ghbdtn vbh").offered());
        let text = clipboard.primary_text().unwrap();
        assert_eq!(text.as_deref(), Some("ghbdtn vbh"));
        select(offer_of(&Content::text("hunter2"), true));
        let refused = clipboard.primary_text().unwrap_err();
        assert!(matches!(
            refused,
            ClipboardError::NotKept(Skipped::Sensitive)
        ));
    }
}
