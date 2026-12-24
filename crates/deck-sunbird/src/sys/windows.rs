//! Windows: a named pipe with overlapped I/O, named shared memory and named events.
//!
//! Everything carries a security descriptor that admits this user only, and names contain the
//! process id and a counter, so that two runs never meet. Compiles, but was not run on Windows
//! yet.

use std::{
    collections::VecDeque,
    ffi::OsStr,
    io,
    marker::PhantomData,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
        ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ,
        GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_FAILED, WAIT_OBJECT_0,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Memory::{
            CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_BASIC_INFORMATION,
            MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, PAGE_READWRITE,
            UnmapViewOfFile, VirtualQuery,
        },
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
            PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
        },
        Threading::{
            CreateEventW, GetCurrentProcess, INFINITE, OpenEventW, OpenProcess, OpenProcessToken,
            PROCESS_QUERY_LIMITED_INFORMATION, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
            WaitForMultipleObjects, WaitForSingleObject,
        },
    },
};

use super::Received;
use crate::{endpoint::Endpoint, protocol::HandleRef};

/// Handles are named here, so none ever arrive.
pub(crate) type Handles = VecDeque<()>;
/// See [`Handles`].
pub(crate) type SendHandle<'a> = PhantomData<&'a ()>;

const SEND_TIMEOUT: Duration = Duration::from_secs(2);
/// Buffer of the pipe in each direction.
const PIPE_BUFFER: u32 = 64 << 10;
/// Start of the name of every shared object.
const PREFIX: &str = r"Local\rizzy-deck-";

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn check(result: windows_sys::core::BOOL) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Takes over a handle that a function returned, null or invalid being its error.
///
/// # Safety
/// `handle` must be such a result, of a function that has just run on this thread, and nobody
/// else may close it.
unsafe fn own(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: valid and ours, as the caller promises.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn is_code(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == Some(code as i32)
}

pub(crate) fn monotonic_ns() -> u64 {
    let (mut count, mut frequency) = (0i64, 0i64);
    // SAFETY: both point to integers that can be written to. The calls cannot fail since XP.
    unsafe {
        QueryPerformanceCounter(&raw mut count);
        QueryPerformanceFrequency(&raw mut frequency);
    }
    (count as u128 * 1_000_000_000 / frequency.max(1) as u128) as u64
}

/// The security identifier of the user a process runs as.
fn user_of(process: HANDLE) -> io::Result<String> {
    // SAFETY: every pointer is to a local of the right type, `buffer` is aligned for and large
    // enough to hold a TOKEN_USER with its SID (at most 68 bytes), and the string is copied
    // before it is freed.
    unsafe {
        let mut token = ptr::null_mut();
        check(OpenProcessToken(process, TOKEN_QUERY, &raw mut token))?;
        let token = own(token)?;
        let mut buffer = [0u64; 32];
        let mut len = 0;
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &raw mut len,
        ))?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = ptr::null_mut();
        check(ConvertSidToStringSidW(user.User.Sid, &raw mut text))?;
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(sid)
    }
}

fn current_user() -> io::Result<String> {
    // SAFETY: returns a constant that needs no closing.
    user_of(unsafe { GetCurrentProcess() })
}

pub(crate) fn default_endpoint() -> io::Result<PathBuf> {
    Ok(format!(r"\\.\pipe\rizzy-deck-sunbird-{}", current_user()?).into())
}

/// A security descriptor that admits only this user.
struct Private(PSECURITY_DESCRIPTOR);

impl Private {
    fn new() -> io::Result<Self> {
        let text = wide(format!("D:P(A;;GA;;;{})", current_user()?));
        let mut descriptor = ptr::null_mut();
        // SAFETY: `text` ends with a zero and `descriptor` receives a pointer that Drop frees.
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                ptr::null_mut(),
            )
        })?;
        Ok(Self(descriptor))
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion in `new`.
        unsafe { LocalFree(self.0) };
    }
}

fn millis(timeout: Option<Duration>) -> u32 {
    timeout.map_or(INFINITE, |t| {
        t.as_micros().div_ceil(1000).min(u128::from(INFINITE) - 1) as u32
    })
}

fn event(manual_reset: bool) -> io::Result<OwnedHandle> {
    // SAFETY: no attributes and no name are both allowed.
    unsafe {
        own(CreateEventW(
            ptr::null(),
            manual_reset.into(),
            0,
            ptr::null(),
        ))
    }
}

/// A name for a shared object that no other object has, now or later.
fn unique_name() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("{PREFIX}{}-{n}-{:x}", std::process::id(), monotonic_ns())
}

fn shared_name(name: &HandleRef) -> io::Result<Vec<u16>> {
    match name {
        HandleRef::Name(name) if name.starts_with(PREFIX) && !name.contains('\0') => Ok(wide(name)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not the name of an object of the plugin",
        )),
    }
}

/// Ends a wait of another thread. Waking before the wait starts counts, too.
#[derive(Debug, Clone)]
pub struct Waker(Arc<OwnedHandle>);

impl Waker {
    /// A waker nobody waits on yet.
    pub fn new() -> io::Result<Self> {
        Ok(Self(Arc::new(event(false)?)))
    }

    /// Ends the current wait, or the next one.
    pub fn wake(&self) {
        // SAFETY: an open event.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }

    /// Waits until woken; `false` if the time is up.
    pub fn wait(&self, timeout: Option<Duration>) -> bool {
        // SAFETY: an open event.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), millis(timeout)) == WAIT_OBJECT_0 }
    }
}

/// Overlapped operations of one handle, one at a time.
#[derive(Debug)]
struct Overlapped {
    done: OwnedHandle,
}

impl Overlapped {
    fn new() -> io::Result<Self> {
        Ok(Self { done: event(true)? })
    }

    /// Starts an operation and waits until it is done. `None` if it was called off because of
    /// the waker or the time.
    ///
    /// # Safety
    /// `start` must start at most one operation on `handle` with the given structure, and the
    /// memory it uses must stay valid until this returns.
    unsafe fn run(
        &mut self,
        handle: HANDLE,
        waker: Option<&Waker>,
        timeout: Option<Duration>,
        start: impl FnOnce(*mut OVERLAPPED) -> windows_sys::core::BOOL,
    ) -> io::Result<Option<usize>> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.done.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        let overlapped = &raw mut overlapped;
        if start(overlapped) == 0 {
            let error = io::Error::last_os_error();
            if !is_code(&error, ERROR_IO_PENDING) {
                return Err(error);
            }
        }
        // SAFETY: the operation is running or done. It ends before this returns, as
        // GetOverlappedResult waits for it, so the kernel never writes to freed memory.
        unsafe {
            let done = self.done.as_raw_handle();
            let handles = [done, waker.map_or(done, |w| w.0.as_raw_handle())];
            let count = if waker.is_some() { 2 } else { 1 };
            let result = WaitForMultipleObjects(count, handles.as_ptr(), 0, millis(timeout));
            if result != WAIT_OBJECT_0 {
                CancelIoEx(handle, overlapped);
            }
            let mut bytes = 0;
            match check(GetOverlappedResult(handle, overlapped, &raw mut bytes, 1)) {
                Ok(()) => Ok(Some(bytes as usize)),
                Err(e) if is_code(&e, ERROR_OPERATION_ABORTED) && result != WAIT_FAILED => Ok(None),
                Err(e) => Err(e),
            }
        }
    }
}

/// Listens on a named pipe.
#[derive(Debug)]
pub(crate) struct Listener {
    name: Vec<u16>,
    /// The instance the next client gets.
    next: Mutex<Option<OwnedHandle>>,
}

impl Listener {
    /// Fails while another one listens there.
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        let name = wide(endpoint.address());
        let first = Self::instance(&name, true)?;
        Ok(Self {
            name,
            next: Mutex::new(Some(first)),
        })
    }

    fn instance(name: &[u16], first: bool) -> io::Result<OwnedHandle> {
        let private = Private::new()?;
        let attributes = private.attributes();
        let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        // SAFETY: `name` ends with a zero and `attributes` points to a descriptor that lives
        // until the end of this function.
        unsafe {
            own(CreateNamedPipeW(
                name.as_ptr(),
                mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                // The connected client, one that waits, and one that is being closed.
                4,
                PIPE_BUFFER,
                PIPE_BUFFER,
                0,
                &raw const attributes,
            ))
        }
    }

    /// Waits for a connection; `None` when woken or late.
    pub fn accept(&self, waker: &Waker, timeout: Option<Duration>) -> io::Result<Option<Stream>> {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        let pipe = match next.take() {
            Some(pipe) => pipe,
            None => Self::instance(&self.name, false)?,
        };
        let mut overlapped = Overlapped::new()?;
        let until = timeout.map(|t| Instant::now() + t);
        loop {
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            let handle = pipe.as_raw_handle();
            // SAFETY: the operation uses no memory besides the structure.
            let connected = unsafe {
                overlapped.run(handle, Some(waker), left, |o| ConnectNamedPipe(handle, o))
            };
            match connected {
                Ok(Some(_)) => break,
                Ok(None) => {
                    *next = Some(pipe);
                    return Ok(None);
                }
                Err(e) if is_code(&e, ERROR_PIPE_CONNECTED) => break,
                Err(e) if is_code(&e, ERROR_NO_DATA) => {
                    // Somebody came and went.
                    // SAFETY: an open pipe.
                    check(unsafe { DisconnectNamedPipe(handle) })?;
                }
                Err(e) => return Err(e),
            }
        }
        // Without it the next call tries again.
        *next = Self::instance(&self.name, false).ok();
        Stream::new(pipe).map(Some)
    }
}

/// A connected control channel.
#[derive(Debug)]
pub(crate) struct Stream {
    pipe: OwnedHandle,
    overlapped: Overlapped,
}

impl Stream {
    fn new(pipe: OwnedHandle) -> io::Result<Self> {
        Ok(Self {
            pipe,
            overlapped: Overlapped::new()?,
        })
    }

    pub fn connect(endpoint: &Endpoint) -> io::Result<Self> {
        let name = wide(endpoint.address());
        // SAFETY: `name` ends with a zero. The server may learn who we are but not act as us.
        let pipe = unsafe {
            own(CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                ptr::null_mut(),
            ))?
        };
        let mut pid = 0;
        // SAFETY: an open pipe and a local to write to; the process handle is checked.
        let server = unsafe {
            check(GetNamedPipeServerProcessId(
                pipe.as_raw_handle(),
                &raw mut pid,
            ))?;
            own(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?
        };
        if user_of(server.as_raw_handle())? != current_user()? {
            let why = "the pipe belongs to another user";
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
        }
        Self::new(pipe)
    }

    /// Appends what arrives to `buffer`.
    pub fn receive(
        &mut self,
        buffer: &mut Vec<u8>,
        _handles: &mut Handles,
        waker: &Waker,
        timeout: Option<Duration>,
    ) -> io::Result<Received> {
        const ROOM: usize = PIPE_BUFFER as usize;
        let start = buffer.len();
        buffer.resize(start + ROOM, 0);
        let into = buffer[start..].as_mut_ptr();
        let pipe = self.pipe.as_raw_handle();
        // SAFETY: `into` has ROOM bytes, which stay where they are until `run` returns.
        let result = unsafe {
            self.overlapped.run(pipe, Some(waker), timeout, |o| {
                ReadFile(pipe, into, ROOM as u32, ptr::null_mut(), o)
            })
        };
        buffer.truncate(start + *result.as_ref().ok().and_then(Option::as_ref).unwrap_or(&0));
        match result {
            Ok(None | Some(0)) => Ok(Received::Nothing),
            Ok(Some(_)) => Ok(Received::Data),
            Err(e)
                if [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED]
                    .iter()
                    .any(|code| is_code(&e, *code)) =>
            {
                Ok(Received::Closed)
            }
            Err(e) => Err(e),
        }
    }

    /// Sends everything, or fails if the other side stops reading.
    pub fn send(&mut self, mut bytes: &[u8], _handles: &[SendHandle<'_>]) -> io::Result<()> {
        let until = Instant::now() + SEND_TIMEOUT;
        let pipe = self.pipe.as_raw_handle();
        while !bytes.is_empty() {
            let part = &bytes[..bytes.len().min(PIPE_BUFFER as usize)];
            let left = until.saturating_duration_since(Instant::now());
            // SAFETY: `part` is borrowed until after `run` returns.
            let sent = unsafe {
                self.overlapped.run(pipe, None, Some(left), |o| {
                    WriteFile(pipe, part.as_ptr(), part.len() as u32, ptr::null_mut(), o)
                })
            }?;
            match sent {
                Some(n) => bytes = &bytes[n..],
                None => return Err(io::ErrorKind::TimedOut.into()),
            }
        }
        Ok(())
    }
}

/// Memory shared with the other process, which opens it by name.
#[derive(Debug)]
pub(crate) struct SharedMemory {
    start: *mut u8,
    len: usize,
    name: String,
    /// The name lives as long as the handle.
    _mapping: OwnedHandle,
}

// SAFETY: this is only the address of a mapping that lives as long as the value. Who may touch
// which part of it is up to the ring that uses it.
unsafe impl Send for SharedMemory {}
// SAFETY: as above.
unsafe impl Sync for SharedMemory {}

impl SharedMemory {
    /// New memory full of zeros.
    pub fn create(len: usize) -> io::Result<Self> {
        if len == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let name = unique_name();
        let private = Private::new()?;
        let attributes = private.attributes();
        let wide_name = wide(&name);
        // SAFETY: the name ends with a zero and the attributes outlive the call.
        let mapping = unsafe {
            let mapping = own(CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                &raw const attributes,
                PAGE_READWRITE,
                (len as u64 >> 32) as u32,
                len as u32,
                wide_name.as_ptr(),
            ));
            if io::Error::last_os_error().raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            mapping?
        };
        Self::map(mapping, name, len)
    }

    /// Memory the other side created, which must have at least `len` bytes.
    pub fn open(name: &HandleRef, _handles: &mut Handles, len: usize) -> io::Result<Self> {
        let wide_name = shared_name(name)?;
        if len == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // SAFETY: the name ends with a zero.
        let mapping = unsafe { own(OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, wide_name.as_ptr()))? };
        Self::map(mapping, String::new(), len)
    }

    fn map(mapping: OwnedHandle, name: String, len: usize) -> io::Result<Self> {
        // SAFETY: maps all of an open mapping at an address of the system's choice. If that is
        // less than expected, it is unmapped before anybody sees it.
        unsafe {
            let view = MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            let memory = Self {
                start: view.Value.cast(),
                len,
                name,
                _mapping: mapping,
            };
            let mut info = MEMORY_BASIC_INFORMATION::default();
            let size = size_of_val(&info);
            if VirtualQuery(view.Value, &raw mut info, size) == 0 || info.RegionSize < len {
                let why = "shared memory is smaller than announced";
                return Err(io::Error::new(io::ErrorKind::InvalidData, why));
            }
            Ok(memory)
        }
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.start
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// How to tell the other side about it.
    pub fn handle(&self) -> (HandleRef, Option<SendHandle<'_>>) {
        (HandleRef::Name(self.name.clone()), None)
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        let view = MEMORY_MAPPED_VIEW_ADDRESS {
            Value: self.start.cast(),
        };
        // SAFETY: this is the view made in `map`, and nobody uses it any more.
        unsafe { UnmapViewOfFile(view) };
    }
}

/// The plugin's end of the doorbell: an event that resets itself.
#[derive(Debug)]
pub(crate) struct Doorbell {
    event: OwnedHandle,
    name: String,
}

impl Doorbell {
    pub fn new() -> io::Result<Self> {
        let name = unique_name();
        let private = Private::new()?;
        let attributes = private.attributes();
        let wide_name = wide(&name);
        // SAFETY: the name ends with a zero and the attributes outlive the call.
        let event = unsafe {
            own(CreateEventW(
                &raw const attributes,
                0,
                0,
                wide_name.as_ptr(),
            ))?
        };
        Ok(Self { event, name })
    }

    /// Never waits.
    pub fn ring(&self) {
        // SAFETY: an open event.
        unsafe { SetEvent(self.event.as_raw_handle()) };
    }

    pub fn handle(&self) -> (HandleRef, Option<SendHandle<'_>>) {
        (HandleRef::Name(self.name.clone()), None)
    }
}

/// The app's end of the doorbell.
#[derive(Debug)]
pub(crate) struct DoorbellWaiter(OwnedHandle);

impl DoorbellWaiter {
    pub fn open(name: &HandleRef, _handles: &mut Handles) -> io::Result<Self> {
        let name = shared_name(name)?;
        // SAFETY: the name ends with a zero.
        unsafe { own(OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr())).map(Self) }
    }

    /// Whether it rang since the last time.
    pub fn wait(&self, timeout: Duration) -> bool {
        // SAFETY: an open event.
        unsafe {
            WaitForSingleObject(self.0.as_raw_handle(), millis(Some(timeout))) == WAIT_OBJECT_0
        }
    }
}
