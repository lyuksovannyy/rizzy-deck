//! A camera node in the PipeWire graph.
//!
//! The node is the driver of its graph: every written frame starts a cycle, so consumers get frames
//! at the pace of the camera. All callbacks run on the library's loop thread with the loop locked,
//! and everything here that touches shared state locks the loop too, so that lock is the only one.

mod ffi;
mod pod;

use crate::backend::{Negotiated, Output};
use crate::{BackendKind, CameraDevice, OutputFormat, Setup, VcamConfig, VcamError};
use ffi::{Library, library};
use pod::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::ptr;
use std::time::{Duration, Instant};

/// How long the server may take to accept the node.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether a node could be made: the library is there, and so is the server's socket.
pub(super) fn check() -> Result<(), VcamError> {
    library()?;
    let remote = std::env::var("PIPEWIRE_REMOTE").unwrap_or_else(|_| "pipewire-0".to_owned());
    // Without any of these the library still knows system-wide places, so let it try.
    let directory = ["PIPEWIRE_RUNTIME_DIR", "XDG_RUNTIME_DIR"]
        .iter()
        .find_map(std::env::var_os);
    if let Some(directory) = directory
        && !PathBuf::from(directory).join(&remote).exists()
    {
        return Err(unavailable("the PipeWire server is not running"));
    }
    Ok(())
}

fn unavailable(reason: impl Into<String>) -> VcamError {
    VcamError::Unavailable {
        backend: BackendKind::PipeWire,
        reason: reason.into(),
        setup: Some(Box::new(Setup {
            summary: "Install PipeWire and WirePlumber and start them:".to_owned(),
            commands: vec!["systemctl --user enable --now pipewire wireplumber".to_owned()],
            files: Vec::new(),
        })),
    }
}

/// What the callbacks and the camera thread share. Only used with the loop locked. Interior
/// mutability instead of `&mut`, because the library may call back from within any call.
struct Shared {
    library: &'static Library,
    main_loop: *mut ffi::ThreadLoop,
    stream: Cell<*mut ffi::Stream>,
    state: Cell<c_int>,
    error: RefCell<Option<String>>,
    config: Negotiated,
    /// What the consumers chose. All of them get the same.
    format: Cell<OutputFormat>,
    frame: RefCell<Newest>,
    sequence: Cell<u64>,
    /// All links on the server, with the node each one starts from.
    links: RefCell<HashMap<u32, u32>>,
    hook: Cell<ffi::Hook>,
}

/// The newest frame.
struct Newest {
    /// What it was made for, which need not be what the consumers have chosen since then.
    format: OutputFormat,
    data: Vec<u8>,
}

impl Newest {
    /// Takes a frame, unless the consumers want another format than it has. That cannot be told from
    /// its length: NV12 and I420 have the same.
    fn replace(&mut self, data: &[u8], made_for: OutputFormat, chosen: OutputFormat) -> bool {
        if made_for != chosen {
            return false;
        }
        self.format = made_for;
        self.data.clear();
        self.data.extend_from_slice(data);
        true
    }
}

static STREAM_EVENTS: ffi::StreamEvents = ffi::StreamEvents {
    version: 0,
    destroy: None,
    state_changed: Some(on_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_param_changed),
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_process),
    drained: None,
};

static REGISTRY_EVENTS: ffi::RegistryEvents = ffi::RegistryEvents {
    version: 0,
    global: Some(on_global),
    global_remove: Some(on_global_remove),
};

/// The node, from connecting to destroying it.
pub(super) struct Node {
    /// Made by `Box::into_raw`; the library holds copies of the pointer until `drop`.
    shared: *mut Shared,
    registry: *mut ffi::Registry,
    device: CameraDevice,
}

/// Holds the lock of a loop.
struct Locked<'a>(&'a Shared);

impl<'a> Locked<'a> {
    fn new(shared: &'a Shared) -> Self {
        // SAFETY: the loop lives as long as `shared`. The lock is recursive.
        unsafe { (shared.library.pw_thread_loop_lock)(shared.main_loop) };
        Self(shared)
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: locked by this thread in `new`.
        unsafe { (self.0.library.pw_thread_loop_unlock)(self.0.main_loop) };
    }
}

impl Node {
    pub fn open(config: &VcamConfig) -> Result<Self, VcamError> {
        check()?;
        let library = library()?;
        let failed = |action: &str| VcamError::backend(action, std::io::Error::last_os_error());
        // SAFETY: the name is a C string; no properties.
        let main_loop =
            unsafe { (library.pw_thread_loop_new)(c"deck-vcam-pw".as_ptr(), ptr::null()) };
        if main_loop.is_null() {
            return Err(failed("cannot make a PipeWire loop"));
        }
        let shared = Box::into_raw(Box::new(Shared {
            library,
            main_loop,
            stream: Cell::new(ptr::null_mut()),
            state: Cell::new(ffi::STATE_UNCONNECTED),
            error: RefCell::new(None),
            config: Negotiated {
                format: config.format,
                width: config.width,
                height: config.height,
                fps: config.fps,
            },
            format: Cell::new(config.format),
            frame: RefCell::new(Newest {
                format: config.format,
                data: Vec::new(),
            }),
            sequence: Cell::new(0),
            links: RefCell::default(),
            hook: Cell::new(ffi::Hook::new()),
        }));
        // From here on `drop` cleans up, also after an error.
        let mut node = Self {
            shared,
            registry: ptr::null_mut(),
            device: CameraDevice {
                name: config.name.clone(),
                path: PathBuf::new(),
                free: None,
                exclusive_caps: None,
            },
        };
        node.connect(config)?;
        Ok(node)
    }

    fn shared(&self) -> &Shared {
        // SAFETY: made in `open`, freed in `drop`, and never borrowed mutably.
        unsafe { &*self.shared }
    }

    fn connect(&mut self, config: &VcamConfig) -> Result<(), VcamError> {
        let shared_pointer = self.shared;
        // SAFETY: as in `shared`; a separate borrow so that `self.registry` can be set.
        let shared = unsafe { &*shared_pointer };
        let library = shared.library;
        // SAFETY: the loop was just made and is not running.
        if unsafe { (library.pw_thread_loop_start)(shared.main_loop) } < 0 {
            return Err(VcamError::backend(
                "cannot start the PipeWire loop",
                std::io::Error::last_os_error(),
            ));
        }
        let _locked = Locked::new(shared);

        // The names of a node may contain anything but zeros, which `VcamConfig` has none of.
        let name = CString::new(config.name.as_str()).unwrap_or_default();
        let items = [
            (c"media.type", c"Video"),
            (c"media.category", c"Capture"),
            (c"media.role", c"Camera"),
            (c"media.class", c"Video/Source"),
            (c"media.name", &name),
            (c"node.name", c"rizzy-deck-camera"),
            (c"node.description", &name),
            (c"node.nick", &name),
            (c"node.virtual", c"true"),
        ]
        .map(|(key, value): (&CStr, &CStr)| ffi::DictItem {
            key: key.as_ptr(),
            value: value.as_ptr(),
        });
        let dict = ffi::Dict {
            flags: 0,
            n_items: items.len() as u32,
            items: items.as_ptr(),
        };
        // SAFETY: the library copies the dictionary, takes ownership of the properties, and keeps
        // the pointers to the events and to `shared` until the stream is destroyed in `drop`.
        let stream = unsafe {
            (library.pw_stream_new_simple)(
                (library.pw_thread_loop_get_loop)(shared.main_loop),
                name.as_ptr(),
                (library.pw_properties_new_dict)(&dict),
                &STREAM_EVENTS,
                shared_pointer.cast(),
            )
        };
        if stream.is_null() {
            return Err(VcamError::backend(
                "cannot make a PipeWire stream",
                std::io::Error::last_os_error(),
            ));
        }
        shared.stream.set(stream);

        // The preferred format first.
        let mut formats = [OutputFormat::Yuyv, OutputFormat::Nv12, OutputFormat::I420];
        formats.sort_by_key(|format| *format != config.format);
        let pods = formats.map(|format| format_pod(format, &shared.config));
        let mut params = pods.each_ref().map(|pod| pod.as_ptr().cast::<ffi::Pod>());
        // SAFETY: the stream is live and the params are valid PODs, which the library copies.
        let result = unsafe {
            (library.pw_stream_connect)(
                stream,
                ffi::DIRECTION_OUTPUT,
                ffi::ID_ANY,
                ffi::FLAG_DRIVER | ffi::FLAG_MAP_BUFFERS,
                params.as_mut_ptr(),
                params.len() as u32,
            )
        };
        if result < 0 {
            let error = std::io::Error::from_raw_os_error(-result);
            return Err(unavailable(format!(
                "PipeWire refused the camera ({error})"
            )));
        }

        let start = Instant::now();
        while shared.state.get() < ffi::STATE_PAUSED {
            if let Some(error) = shared.error.borrow().as_ref() {
                return Err(unavailable(format!(
                    "PipeWire refused the camera ({error})"
                )));
            }
            if start.elapsed() > CONNECT_TIMEOUT {
                return Err(unavailable("the PipeWire server does not answer"));
            }
            // SAFETY: the loop is running, locked, and this is not its thread. `on_state_changed`
            // signals it.
            unsafe { (library.pw_thread_loop_timed_wait)(shared.main_loop, 1) };
        }

        // SAFETY: the stream is connected, so it has a core. The hook and `shared` stay in place
        // until the registry is destroyed in `drop`.
        unsafe {
            let core = (library.pw_stream_get_core)(stream);
            if !core.is_null() {
                self.registry = ffi::Core::registry(core);
            }
            if !self.registry.is_null() {
                ffi::Registry::listen(
                    self.registry,
                    shared.hook.as_ptr(),
                    &REGISTRY_EVENTS,
                    shared_pointer.cast(),
                );
            }
        }
        Ok(())
    }
}

impl Output for Node {
    fn kind(&self) -> BackendKind {
        BackendKind::PipeWire
    }

    fn device(&self) -> CameraDevice {
        self.device.clone()
    }

    fn negotiated(&self) -> Negotiated {
        let shared = self.shared();
        let _locked = Locked::new(shared);
        Negotiated {
            format: shared.format.get(),
            ..shared.config
        }
    }

    fn consumers(&mut self) -> Result<Option<u32>, VcamError> {
        let shared = self.shared();
        let _locked = Locked::new(shared);
        if self.registry.is_null() {
            return Ok(None);
        }
        // SAFETY: the stream lives until `drop`.
        let node = unsafe { (shared.library.pw_stream_get_node_id)(shared.stream.get()) };
        let links = shared.links.borrow();
        Ok(Some(
            links.values().filter(|from| **from == node).count() as u32
        ))
    }

    fn write(&mut self, data: &[u8], made_for: Negotiated) -> Result<(), VcamError> {
        let shared = self.shared();
        let _locked = Locked::new(shared);
        if let Some(error) = shared.error.borrow().as_ref() {
            return Err(VcamError::backend("lost the PipeWire camera", error));
        }
        let taken = shared
            .frame
            .borrow_mut()
            .replace(data, made_for.format, shared.format.get());
        if !taken {
            return Ok(());
        }
        if shared.state.get() == ffi::STATE_STREAMING {
            // SAFETY: the stream is live. `on_process` follows on the loop thread. When another node
            // drives the graph, this does nothing, and `on_process` runs at that node's pace.
            unsafe { (shared.library.pw_stream_trigger_process)(shared.stream.get()) };
        }
        Ok(())
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let shared = self.shared();
        let library = shared.library;
        // SAFETY: stopping ends the thread that runs the callbacks (it must not be locked by us
        // then, and is not), so nothing uses the objects while they are destroyed in the reverse
        // order of their making. Nothing has a pointer to `shared` afterwards.
        unsafe {
            (library.pw_thread_loop_stop)(shared.main_loop);
            if !self.registry.is_null() {
                (library.pw_proxy_destroy)(self.registry);
            }
            let stream = shared.stream.get();
            if !stream.is_null() {
                (library.pw_stream_destroy)(stream);
            }
            (library.pw_thread_loop_destroy)(shared.main_loop);
            drop(Box::from_raw(self.shared));
        }
    }
}

/// SPA's number for a format.
const fn video_format(format: OutputFormat) -> u32 {
    match format {
        OutputFormat::I420 => 2,
        OutputFormat::Yuyv => 4,
        OutputFormat::Nv12 => 23,
    }
}

const FORMAT_VIDEO_FORMAT: u32 = 0x2_0001;

/// Offers one format at the size and rate of the camera.
fn format_pod(format: OutputFormat, config: &Negotiated) -> Vec<u64> {
    const MEDIA_TYPE_VIDEO: u32 = 2;
    const MEDIA_SUBTYPE_RAW: u32 = 1;
    pod::object(
        pod::OBJECT_FORMAT,
        ffi::PARAM_ENUM_FORMAT,
        &[
            (1, Value::Id(MEDIA_TYPE_VIDEO)),
            (2, Value::Id(MEDIA_SUBTYPE_RAW)),
            (FORMAT_VIDEO_FORMAT, Value::Id(video_format(format))),
            (0x2_0003, Value::Rectangle(config.width, config.height)),
            (0x2_0004, Value::Fraction(config.fps, 1)),
            // Limited range, BT.709 matrix, transfer function and primaries.
            (0x2_000c, Value::Id(2)),
            (0x2_000d, Value::Id(3)),
            (0x2_000e, Value::Id(5)),
            (0x2_000f, Value::Id(1)),
        ],
    )
}

/// # Safety
///
/// `data` must be the pointer given to the library, which it passes back to every callback.
unsafe fn shared<'a>(data: *mut c_void) -> &'a Shared {
    // SAFETY: it is `Node::shared`, which outlives the loop that runs the callbacks.
    unsafe { &*data.cast::<Shared>() }
}

unsafe extern "C" fn on_state_changed(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    error: *const c_char,
) {
    // SAFETY: called by the library with our pointer.
    let shared = unsafe { shared(data) };
    let connected = shared.state.replace(state) >= ffi::STATE_PAUSED;
    if state == ffi::STATE_ERROR {
        let text = if error.is_null() {
            "unknown error".to_owned()
        } else {
            // SAFETY: a C string that lives until this returns.
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        };
        *shared.error.borrow_mut() = Some(text);
    } else if state == ffi::STATE_UNCONNECTED && connected {
        *shared.error.borrow_mut() = Some("the server closed the connection".to_owned());
    }
    // SAFETY: the loop is running.
    unsafe { (shared.library.pw_thread_loop_signal)(shared.main_loop, false) };
}

unsafe extern "C" fn on_param_changed(data: *mut c_void, id: u32, param: *const ffi::Pod) {
    if id != ffi::PARAM_FORMAT || param.is_null() {
        return;
    }
    // SAFETY: called by the library with our pointer and a valid POD, whose size does not count its
    // header.
    let (shared, param) = unsafe {
        let len = (*param).size as usize + size_of::<ffi::Pod>();
        (
            shared(data),
            std::slice::from_raw_parts(param.cast::<u8>(), len),
        )
    };
    let chosen = pod::id_property(param, FORMAT_VIDEO_FORMAT);
    let Some(format) = [OutputFormat::Yuyv, OutputFormat::Nv12, OutputFormat::I420]
        .into_iter()
        .find(|format| Some(video_format(*format)) == chosen)
    else {
        log::error!("PipeWire chose video format {chosen:?}, which was not offered");
        return;
    };
    shared.format.set(format);

    let config = &shared.config;
    let len = format.frame_len(config.width, config.height) as i32;
    let buffers = pod::object(
        pod::OBJECT_PARAM_BUFFERS,
        ffi::PARAM_BUFFERS,
        &[
            (1, Value::IntRange(4, 2, 16)),
            // All planes in one block, one after the other: what every consumer understands.
            (2, Value::Int(1)),
            (3, Value::Int(len)),
            (4, Value::Int(format.stride(config.width) as i32)),
            (
                6,
                Value::IntFlags(1 << ffi::DATA_MEM_PTR | 1 << ffi::DATA_MEM_FD),
            ),
        ],
    );
    let header = pod::object(
        pod::OBJECT_PARAM_META,
        ffi::PARAM_META,
        &[
            (1, Value::Id(ffi::META_HEADER)),
            (2, Value::Int(size_of::<ffi::MetaHeader>() as i32)),
        ],
    );
    let mut params = [&buffers, &header].map(|pod| pod.as_ptr().cast::<ffi::Pod>());
    // SAFETY: the stream is live, and the library copies the PODs.
    let result = unsafe {
        (shared.library.pw_stream_update_params)(
            shared.stream.get(),
            params.as_mut_ptr(),
            params.len() as u32,
        )
    };
    if result < 0 {
        log::error!("PipeWire refused the buffers of the camera: {result}");
    }
}

unsafe extern "C" fn on_process(data: *mut c_void) {
    // SAFETY: called by the library with our pointer.
    let shared = unsafe { shared(data) };
    let stream = shared.stream.get();
    // SAFETY: the stream is live. A dequeued buffer belongs to us until it is queued; its first data
    // block is mapped (`FLAG_MAP_BUFFERS`) and has `maxsize` bytes and a chunk.
    unsafe {
        let buffer = (shared.library.pw_stream_dequeue_buffer)(stream);
        if buffer.is_null() {
            // The consumers still hold all of them, so they miss this frame.
            return;
        }
        let spa = &*(*buffer).buffer;
        if spa.n_datas > 0 {
            let block = &*spa.datas;
            let Newest {
                format,
                data: frame,
            } = &*shared.frame.borrow();
            let fits = !block.data.is_null()
                && *format == shared.format.get()
                && frame.len() <= block.maxsize as usize;
            // An empty chunk tells consumers to skip the buffer.
            let len = if fits { frame.len() } else { 0 };
            if fits {
                ptr::copy_nonoverlapping(frame.as_ptr(), block.data.cast(), len);
            }
            *block.chunk = ffi::Chunk {
                offset: 0,
                size: len as u32,
                stride: format.stride(shared.config.width) as i32,
                flags: 0,
            };
        }
        write_header(shared, spa);
        (shared.library.pw_stream_queue_buffer)(stream, buffer);
    }
}

/// Stamps a buffer with the current time.
///
/// # Safety
///
/// `buffer` must be a dequeued buffer.
unsafe fn write_header(shared: &Shared, buffer: &ffi::SpaBuffer) {
    if buffer.n_metas == 0 {
        return;
    }
    // SAFETY: a buffer has `n_metas` descriptions of metadata, each with `size` bytes at `data`.
    unsafe {
        let metas = std::slice::from_raw_parts(buffer.metas, buffer.n_metas as usize);
        for meta in metas {
            if meta.kind == ffi::META_HEADER
                && meta.size as usize >= size_of::<ffi::MetaHeader>()
                && !meta.data.is_null()
            {
                let sequence = shared.sequence.get();
                shared.sequence.set(sequence + 1);
                meta.data.cast::<ffi::MetaHeader>().write(ffi::MetaHeader {
                    flags: 0,
                    offset: 0,
                    pts: monotonic_nanos(),
                    dts_offset: 0,
                    seq: sequence,
                });
            }
        }
    }
}

/// The clock of PipeWire's timestamps.
fn monotonic_nanos() -> i64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is valid for writing. The clock always exists.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    // `into`, because the fields are narrower on some 32-bit systems.
    #[allow(clippy::useless_conversion)]
    let (seconds, nanos): (i64, i64) = (time.tv_sec.into(), time.tv_nsec.into());
    seconds * 1_000_000_000 + nanos
}

unsafe extern "C" fn on_global(
    data: *mut c_void,
    id: u32,
    _permissions: u32,
    kind: *const c_char,
    _version: u32,
    properties: *const ffi::Dict,
) {
    // SAFETY: called by the library with our pointer, a C string, and a dictionary or null.
    unsafe {
        if kind.is_null() || CStr::from_ptr(kind) != ffi::LINK_TYPE || properties.is_null() {
            return;
        }
        let dict = &*properties;
        if dict.n_items == 0 {
            return;
        }
        let items = std::slice::from_raw_parts(dict.items, dict.n_items as usize);
        let from = items.iter().find_map(|item| {
            (CStr::from_ptr(item.key) == c"link.output.node" && !item.value.is_null())
                .then(|| CStr::from_ptr(item.value).to_str().ok()?.parse().ok())?
        });
        if let Some(from) = from {
            shared(data).links.borrow_mut().insert(id, from);
        }
    }
}

unsafe extern "C" fn on_global_remove(data: *mut c_void, id: u32) {
    // SAFETY: called by the library with our pointer.
    unsafe { shared(data) }.links.borrow_mut().remove(&id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_for_a_former_format_is_dropped() {
        let mut newest = Newest {
            format: OutputFormat::Nv12,
            data: Vec::new(),
        };
        let nv12 = vec![1; OutputFormat::Nv12.frame_len(16, 16)];
        assert!(newest.replace(&nv12, OutputFormat::Nv12, OutputFormat::Nv12));
        // The consumers changed to I420 while a frame was converted to NV12. Its length would fit.
        let late = vec![2; OutputFormat::I420.frame_len(16, 16)];
        assert!(!newest.replace(&late, OutputFormat::Nv12, OutputFormat::I420));
        assert_eq!((newest.format, &newest.data), (OutputFormat::Nv12, &nv12));
        assert!(newest.replace(&late, OutputFormat::I420, OutputFormat::I420));
        assert_eq!((newest.format, &newest.data), (OutputFormat::I420, &late));
    }
}
