//! Linux and macOS: Unix domain sockets that pass file descriptors.
//!
//! Shared memory is a sealed `memfd` on Linux and an unlinked POSIX shared memory object on
//! macOS. Not run on macOS yet.

use std::{
    collections::VecDeque,
    fs::{self, DirBuilder, File},
    io,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    ptr,
    sync::Arc,
    time::{Duration, Instant},
};

use super::Received;
use crate::{endpoint::Endpoint, protocol::HandleRef};

/// Descriptors that arrived and were not claimed by a message yet.
pub(crate) type Handles = VecDeque<OwnedFd>;
/// A descriptor to send.
pub(crate) type SendHandle<'a> = BorrowedFd<'a>;

/// The other side has to read its messages within this time.
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
/// Descriptors read at once. Messages carry one each.
const MAX_FDS: usize = 16;

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

pub(crate) fn monotonic_ns(clock: libc::clockid_t) -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid timespec to write to. The call cannot fail for these clocks.
    unsafe { libc::clock_gettime(clock, &raw mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

fn uid() -> u32 {
    // SAFETY: has no preconditions.
    unsafe { libc::geteuid() }
}

pub(crate) fn default_endpoint() -> io::Result<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        // `$TMPDIR` is a private folder of the user there.
        std::env::temp_dir()
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(format!("/run/user/{}", uid()))).filter(|d| d.is_dir()))
            .unwrap_or_else(|| PathBuf::from(format!("/tmp/rizzy-deck-{}", uid())))
    };
    Ok(base.join("rizzy-deck").join("sunbird.sock"))
}

/// Makes `dir` a folder only this user can enter, or fails.
fn private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != uid() {
        let why = format!("{} is not a folder of this user", dir.display());
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    if meta.mode() & 0o022 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Waits until one of `fds` is ready for its events. Returns what happened to each.
fn poll<const N: usize>(
    fds: [(RawFd, libc::c_short); N],
    timeout: Option<Duration>,
) -> io::Result<[libc::c_short; N]> {
    let mut list = fds.map(|(fd, events)| libc::pollfd {
        fd,
        events,
        revents: 0,
    });
    let until = timeout.map(|t| Instant::now() + t);
    loop {
        let left = until.map_or(-1, |until| {
            // Rounded up: a wait that ends too early would only be started again.
            let left = until.saturating_duration_since(Instant::now());
            left.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32
        });
        // SAFETY: `list` is an array of N initialized pollfds.
        let n = unsafe { libc::poll(list.as_mut_ptr(), N as libc::nfds_t, left) };
        match check(n) {
            Ok(_) => return Ok(list.map(|p| p.revents)),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Sends without SIGPIPE, which would end the process.
fn send_raw(fd: RawFd, bytes: &[u8]) -> io::Result<usize> {
    #[cfg(target_os = "macos")]
    let flags = libc::MSG_DONTWAIT; // SO_NOSIGPIPE is set instead.
    #[cfg(not(target_os = "macos"))]
    let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
    // SAFETY: the pointer and length describe `bytes`.
    let n = unsafe { libc::send(fd, bytes.as_ptr().cast(), bytes.len(), flags) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn no_sigpipe(stream: &UnixStream) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let on: libc::c_int = 1;
        // SAFETY: the option takes an int, which `on` is.
        check(unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&raw const on).cast(),
                size_of_val(&on) as libc::socklen_t,
            )
        })?;
    }
    stream.set_nonblocking(true)
}

fn drain(stream: &UnixStream) -> bool {
    let mut any = false;
    let mut buffer = [0u8; 256];
    while let Ok(n) = io::Read::read(&mut &*stream, &mut buffer) {
        if n == 0 {
            break;
        }
        any = true;
        if n < buffer.len() {
            break;
        }
    }
    any
}

fn bell() -> io::Result<(UnixStream, UnixStream)> {
    let (a, b) = UnixStream::pair()?;
    no_sigpipe(&a)?;
    no_sigpipe(&b)?;
    Ok((a, b))
}

/// Ends a wait of another thread. Waking before the wait starts counts, too.
#[derive(Debug, Clone)]
pub struct Waker(Arc<(UnixStream, UnixStream)>);

impl Waker {
    /// A waker nobody waits on yet.
    pub fn new() -> io::Result<Self> {
        Ok(Self(Arc::new(bell()?)))
    }

    /// Ends the current wait, or the next one.
    pub fn wake(&self) {
        // Full means that it is awake already.
        let _ = send_raw(self.0.0.as_raw_fd(), &[1]);
    }

    /// Readable once woken. For waits this crate has no function for.
    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.1.as_fd()
    }

    /// Forgets that it was woken.
    pub fn clear(&self) {
        drain(&self.0.1);
    }

    /// Waits until woken; `false` if the time is up.
    pub fn wait(&self, timeout: Option<Duration>) -> bool {
        let ready = poll([(self.0.1.as_raw_fd(), libc::POLLIN)], timeout);
        let woken = ready.is_ok_and(|[events]| events != 0);
        if woken {
            self.clear();
        }
        woken
    }
}

/// Listens on a socket file. Holds a lock next to it, which tells a running plugin from the
/// socket a crashed one left behind.
#[derive(Debug)]
pub(crate) struct Listener {
    socket: UnixListener,
    path: PathBuf,
    _lock: File,
}

impl Listener {
    /// Fails with `AddrInUse` while another one listens there.
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        let path = endpoint.address().to_owned();
        if let Some(dir) = path.parent() {
            private_dir(dir)?;
        }
        let lock = File::options()
            .create(true)
            .append(true)
            .open(path.with_extension("lock"))?;
        // SAFETY: the descriptor is open.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let socket = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            path,
            _lock: lock,
        })
    }

    /// Waits for a connection of this user; `None` when woken or late.
    pub fn accept(&self, waker: &Waker, timeout: Option<Duration>) -> io::Result<Option<Stream>> {
        let until = timeout.map(|t| Instant::now() + t);
        loop {
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            let fds = [
                (self.socket.as_raw_fd(), libc::POLLIN),
                (waker.as_fd().as_raw_fd(), libc::POLLIN),
            ];
            let [socket, woken] = poll(fds, left)?;
            if woken != 0 {
                waker.clear();
                return Ok(None);
            }
            if socket == 0 {
                return Ok(None);
            }
            match self.socket.accept() {
                Ok((stream, _)) if is_same_user(&stream) => return Stream::new(stream).map(Some),
                Ok(_) => log::warn!("turned down a connection of another user"),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionAborted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Still locked, so this is our own socket.
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn is_same_user(stream: &UnixStream) -> bool {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of_val(&peer) as libc::socklen_t;
    // SAFETY: the option writes a ucred, for which there is room.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &raw mut len,
        )
    };
    result == 0 && peer.uid == uid()
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn is_same_user(stream: &UnixStream) -> bool {
    let (mut peer, mut group) = (0, 0);
    // SAFETY: both point to ids that can be written to.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut peer, &raw mut group) };
    result == 0 && peer == uid()
}

/// Like `UnixStream::connect`, which waits without end while the listener's queue is full.
fn connect_now(path: &Path) -> io::Result<UnixStream> {
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: all zeros is a valid address.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    // One byte is left for the zero at the end.
    if bytes.is_empty() || bytes.contains(&0) || bytes.len() >= address.sun_path.len() {
        let why = format!("{} cannot be the path of a socket", path.display());
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (to, from) in address.sun_path.iter_mut().zip(bytes) {
        *to = *from as libc::c_char;
    }
    let len = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
    #[cfg(target_os = "macos")]
    {
        address.sun_len = len as u8;
    }
    // SAFETY: the result of `socket` is checked before it is owned, and `address` is `len` bytes
    // of a valid address.
    unsafe {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let kind = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let kind = libc::SOCK_STREAM;
        let socket = OwnedFd::from_raw_fd(check(libc::socket(libc::AF_UNIX, kind, 0))?);
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        check(libc::fcntl(
            socket.as_raw_fd(),
            libc::F_SETFD,
            libc::FD_CLOEXEC,
        ))?;
        let stream = UnixStream::from(socket);
        stream.set_nonblocking(true)?;
        check(libc::connect(
            stream.as_raw_fd(),
            (&raw const address).cast(),
            len as libc::socklen_t,
        ))?;
        Ok(stream)
    }
}

/// A connected control channel.
#[derive(Debug)]
pub(crate) struct Stream(UnixStream);

impl Stream {
    fn new(stream: UnixStream) -> io::Result<Self> {
        no_sigpipe(&stream)?;
        Ok(Self(stream))
    }

    /// Never waits: `WouldBlock` if too many others are waiting to be let in.
    pub fn connect(endpoint: &Endpoint) -> io::Result<Self> {
        let stream = connect_now(endpoint.address())?;
        if !is_same_user(&stream) {
            let why = "the socket belongs to another user";
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
        }
        Self::new(stream)
    }

    /// Appends what arrives to `buffer` and `handles`.
    pub fn receive(
        &mut self,
        buffer: &mut Vec<u8>,
        handles: &mut Handles,
        waker: &Waker,
        timeout: Option<Duration>,
    ) -> io::Result<Received> {
        let fds = [
            (self.0.as_raw_fd(), libc::POLLIN),
            (waker.as_fd().as_raw_fd(), libc::POLLIN),
        ];
        let [socket, woken] = poll(fds, timeout)?;
        if woken != 0 {
            waker.clear();
        }
        if socket == 0 {
            return Ok(Received::Nothing);
        }
        self.receive_now(buffer, handles)
    }

    fn receive_now(&mut self, buffer: &mut Vec<u8>, handles: &mut Handles) -> io::Result<Received> {
        const ROOM: usize = 64 << 10;
        let start = buffer.len();
        buffer.resize(start + ROOM, 0);
        // u64 for the alignment of a cmsghdr.
        let mut control = [0u64; 32];
        let mut part = libc::iovec {
            iov_base: buffer[start..].as_mut_ptr().cast(),
            iov_len: ROOM,
        };
        // SAFETY: all zeros is a valid msghdr.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &raw mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        // SAFETY: only computes a size.
        let space = unsafe { libc::CMSG_SPACE((MAX_FDS * size_of::<RawFd>()) as u32) } as usize;
        message.msg_controllen = space.min(size_of_val(&control)) as _;
        #[cfg(target_os = "macos")]
        let flags = libc::MSG_DONTWAIT;
        #[cfg(not(target_os = "macos"))]
        let flags = libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC;
        // SAFETY: `message` points to buffers that outlive the call, with their lengths.
        let n = unsafe { libc::recvmsg(self.0.as_raw_fd(), &raw mut message, flags) };
        if n < 0 {
            buffer.truncate(start);
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(Received::Nothing),
                io::ErrorKind::ConnectionReset => Ok(Received::Closed),
                _ => Err(error),
            };
        }
        buffer.truncate(start + n as usize);
        // SAFETY: the kernel filled in `message`; the macros walk the headers it wrote.
        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&raw const message);
            while !header.is_null() {
                if (*header).cmsg_level == libc::SOL_SOCKET
                    && (*header).cmsg_type == libc::SCM_RIGHTS
                {
                    let data = libc::CMSG_DATA(header).cast::<RawFd>();
                    let len = (*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                    for i in 0..len / size_of::<RawFd>() {
                        let fd = OwnedFd::from_raw_fd(ptr::read_unaligned(data.add(i)));
                        #[cfg(target_os = "macos")]
                        libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
                        handles.push_back(fd);
                    }
                }
                header = libc::CMSG_NXTHDR(&raw const message, header);
            }
        }
        Ok(if n == 0 {
            Received::Closed
        } else {
            Received::Data
        })
    }

    /// Sends everything, or fails if the other side stops reading.
    pub fn send(&mut self, mut bytes: &[u8], handles: &[SendHandle<'_>]) -> io::Result<()> {
        let until = Instant::now() + SEND_TIMEOUT;
        let mut handles = handles;
        while !bytes.is_empty() {
            let sent = if handles.is_empty() {
                send_raw(self.0.as_raw_fd(), bytes)
            } else {
                self.send_with(bytes, handles)
            };
            match sent {
                Ok(n) => {
                    bytes = &bytes[n..];
                    // They go with the first byte.
                    handles = &[];
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    poll([(self.0.as_raw_fd(), libc::POLLOUT)], Some(left))?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn send_with(&self, bytes: &[u8], handles: &[SendHandle<'_>]) -> io::Result<usize> {
        assert!(handles.len() <= MAX_FDS);
        let fds: Vec<RawFd> = handles.iter().map(AsRawFd::as_raw_fd).collect();
        let size = size_of_val(fds.as_slice()) as u32;
        let mut control = [0u64; 32];
        let mut part = libc::iovec {
            iov_base: bytes.as_ptr().cast_mut().cast(),
            iov_len: bytes.len(),
        };
        // SAFETY: all zeros is a valid msghdr.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &raw mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        #[cfg(target_os = "macos")]
        let flags = libc::MSG_DONTWAIT;
        #[cfg(not(target_os = "macos"))]
        let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
        // SAFETY: `control` has room for MAX_FDS descriptors, so the first header and its data
        // lie inside it, and all pointers in `message` outlive the call.
        let n = unsafe {
            message.msg_controllen = libc::CMSG_SPACE(size) as _;
            let header = libc::CMSG_FIRSTHDR(&raw const message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(size) as _;
            ptr::copy_nonoverlapping(
                fds.as_ptr().cast::<u8>(),
                libc::CMSG_DATA(header),
                size as usize,
            );
            libc::sendmsg(self.0.as_raw_fd(), &raw const message, flags)
        };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
}

fn claim(name: &HandleRef, handles: &mut Handles) -> io::Result<OwnedFd> {
    match name {
        HandleRef::Fd => handles.pop_front().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "a file descriptor did not arrive",
            )
        }),
        HandleRef::Name(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "named objects are not used on this system",
        )),
    }
}

/// Memory shared with the other process, which gets it as a descriptor.
#[derive(Debug)]
pub(crate) struct SharedMemory {
    start: *mut u8,
    len: usize,
    fd: OwnedFd,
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
        let fd = Self::anonymous(len)?;
        Self::map(fd, len)
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn anonymous(len: usize) -> io::Result<OwnedFd> {
        let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
        // SAFETY: the name is a valid C string; the result is checked before it is owned.
        let fd = unsafe {
            let fd = check(libc::memfd_create(c"rizzy-deck-ring".as_ptr(), flags))?;
            OwnedFd::from_raw_fd(fd)
        };
        let size =
            libc::off_t::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: the descriptor is open. Allocating now means that a machine without memory
        // gives an error here and not a SIGBUS at the first write.
        unsafe {
            check(libc::ftruncate(fd.as_raw_fd(), size))?;
            check(libc::fallocate(fd.as_raw_fd(), 0, 0, size))?;
            // Neither side can pull the memory away under the other.
            let seals = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
            check(libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, seals))?;
        }
        Ok(fd)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn anonymous(len: usize) -> io::Result<OwnedFd> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let size =
            libc::off_t::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        loop {
            // At most 31 characters on macOS.
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!(
                "/rzdk-{:x}-{n:x}-{:x}\0",
                std::process::id(),
                crate::clock::now_ns() as u16
            );
            let flags = libc::O_CREAT | libc::O_EXCL | libc::O_RDWR;
            // SAFETY: `name` ends with a zero; the result is checked before it is owned. The
            // name is removed at once, so only descriptors lead to the memory. macOS allows
            // setting the size of such an object once, so nobody can shrink it later.
            unsafe {
                let fd = libc::shm_open(name.as_ptr().cast(), flags, 0o600 as libc::c_uint);
                if fd < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::AlreadyExists {
                        continue;
                    }
                    return Err(error);
                }
                let fd = OwnedFd::from_raw_fd(fd);
                libc::shm_unlink(name.as_ptr().cast());
                check(libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC))?;
                check(libc::ftruncate(fd.as_raw_fd(), size))?;
                return Ok(fd);
            }
        }
    }

    /// Memory the other side created, which must have at least `len` bytes.
    pub fn open(name: &HandleRef, handles: &mut Handles, len: usize) -> io::Result<Self> {
        let fd = claim(name, handles)?;
        // SAFETY: all zeros is a valid stat, which the call fills in.
        let size = unsafe {
            let mut stat: libc::stat = std::mem::zeroed();
            check(libc::fstat(fd.as_raw_fd(), &raw mut stat))?;
            stat.st_size
        };
        if len == 0 || size < 0 || (size as u64) < len as u64 {
            let why = "shared memory is smaller than announced";
            return Err(io::Error::new(io::ErrorKind::InvalidData, why));
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            // SAFETY: the descriptor is open.
            let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
            if seals < 0 || seals & libc::F_SEAL_SHRINK == 0 {
                let why = "shared memory could be taken away";
                return Err(io::Error::new(io::ErrorKind::InvalidData, why));
            }
        }
        Self::map(fd, len)
    }

    fn map(fd: OwnedFd, len: usize) -> io::Result<Self> {
        // SAFETY: a new mapping at an address of the kernel's choice, of memory that is at least
        // `len` bytes long.
        let start = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if start == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            start: start.cast(),
            len,
            fd,
        })
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.start
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// How to tell the other side about it.
    pub fn handle(&self) -> (HandleRef, Option<SendHandle<'_>>) {
        (HandleRef::Fd, Some(self.fd.as_fd()))
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        // SAFETY: this is the mapping made in `map`, and nobody uses it any more.
        unsafe { libc::munmap(self.start.cast(), self.len) };
    }
}

/// The plugin's end of the doorbell.
#[derive(Debug)]
pub(crate) struct Doorbell {
    ours: UnixStream,
    theirs: UnixStream,
}

impl Doorbell {
    pub fn new() -> io::Result<Self> {
        let (ours, theirs) = bell()?;
        Ok(Self { ours, theirs })
    }

    /// Never waits. If the app has not even heard the last hundreds of rings, one more would not
    /// tell it anything.
    pub fn ring(&self) {
        let _ = send_raw(self.ours.as_raw_fd(), &[1]);
    }

    pub fn handle(&self) -> (HandleRef, Option<SendHandle<'_>>) {
        (HandleRef::Fd, Some(self.theirs.as_fd()))
    }
}

/// The app's end of the doorbell.
#[derive(Debug)]
pub(crate) struct DoorbellWaiter(UnixStream);

impl DoorbellWaiter {
    pub fn open(name: &HandleRef, handles: &mut Handles) -> io::Result<Self> {
        let stream = UnixStream::from(claim(name, handles)?);
        stream.set_nonblocking(true)?;
        Ok(Self(stream))
    }

    /// Whether it rang since the last time.
    pub fn wait(&self, timeout: Duration) -> bool {
        poll([(self.0.as_raw_fd(), libc::POLLIN)], Some(timeout)).is_ok_and(|[events]| {
            if events == 0 {
                return false;
            }
            if !drain(&self.0) {
                // The plugin is gone, which the control channel reports. Do not spin until then.
                std::thread::sleep(timeout.min(Duration::from_millis(20)));
                return false;
            }
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connecting_never_waits() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(dir.path().join("sock"));
        let listener = Listener::bind(&endpoint).unwrap();
        // Zero is the shortest queue on Linux, and the longest one on macOS.
        let shortest = i32::from(cfg!(target_os = "macos"));
        // SAFETY: an open socket; makes the queue as short as it can be.
        check(unsafe { libc::listen(listener.socket.as_raw_fd(), shortest) }).unwrap();
        let start = Instant::now();
        let mut waiting = Vec::new();
        let error = loop {
            match Stream::connect(&endpoint) {
                Ok(stream) => waiting.push(stream),
                Err(e) => break e,
            }
            assert!(waiting.len() < 100, "the queue never fills");
        };
        assert!(start.elapsed() < Duration::from_secs(2));
        if cfg!(target_os = "linux") {
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        }
        let long = Endpoint::new(dir.path().join("x".repeat(200)));
        let error = Stream::connect(&long).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
