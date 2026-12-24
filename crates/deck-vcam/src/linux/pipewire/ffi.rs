//! `libpipewire-0.3`, loaded when it is needed.
//!
//! Loading it instead of linking lets the program start on systems without PipeWire, and build
//! without its headers. The `pipewire` crate can do neither, and generates its bindings with
//! libclang on every build. What is declared here is the part of the stable 0.3 ABI that a video
//! source uses, checked against the headers of version 1.6.

use crate::VcamError;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::marker::{PhantomData, PhantomPinned};
use std::sync::OnceLock;

/// An object only the library looks into.
macro_rules! opaque {
    ($($name:ident)*) => {$(
        #[repr(C)]
        pub struct $name {
            _data: [u8; 0],
            _marker: PhantomData<(*mut u8, PhantomPinned)>,
        }
    )*};
}
opaque!(ThreadLoop Loop Properties Stream);

pub const DIRECTION_OUTPUT: c_int = 1;
pub const ID_ANY: u32 = u32::MAX;
pub const FLAG_MAP_BUFFERS: c_int = 1 << 2;
pub const FLAG_DRIVER: c_int = 1 << 3;

pub const STATE_ERROR: c_int = -1;
pub const STATE_UNCONNECTED: c_int = 0;
pub const STATE_PAUSED: c_int = 2;
pub const STATE_STREAMING: c_int = 3;

pub const PARAM_ENUM_FORMAT: u32 = 3;
pub const PARAM_FORMAT: u32 = 4;
pub const PARAM_BUFFERS: u32 = 5;
pub const PARAM_META: u32 = 6;

pub const DATA_MEM_PTR: u32 = 1;
pub const DATA_MEM_FD: u32 = 2;
pub const META_HEADER: u32 = 1;

pub const LINK_TYPE: &CStr = c"PipeWire:Interface:Link";

#[repr(C)]
pub struct DictItem {
    pub key: *const c_char,
    pub value: *const c_char,
}

#[repr(C)]
pub struct Dict {
    pub flags: u32,
    pub n_items: u32,
    pub items: *const DictItem,
}

#[repr(C)]
pub struct Chunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

#[repr(C)]
pub struct Data {
    pub kind: u32,
    pub flags: u32,
    pub fd: i64,
    pub mapoffset: u32,
    pub maxsize: u32,
    pub data: *mut c_void,
    pub chunk: *mut Chunk,
}

#[repr(C)]
pub struct Meta {
    pub kind: u32,
    pub size: u32,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MetaHeader {
    pub flags: u32,
    pub offset: u32,
    pub pts: i64,
    pub dts_offset: i64,
    pub seq: u64,
}

#[repr(C)]
pub struct SpaBuffer {
    pub n_metas: u32,
    pub n_datas: u32,
    pub metas: *mut Meta,
    pub datas: *mut Data,
}

/// Later versions added fields at the end; it is only ever used through pointers.
#[repr(C)]
pub struct Buffer {
    pub buffer: *mut SpaBuffer,
}

/// Header of every POD.
#[repr(C)]
pub struct Pod {
    pub size: u32,
    pub kind: u32,
}

/// Version 0 of the structure: the library checks `version` before it reads any later member.
#[repr(C)]
pub struct StreamEvents {
    pub version: u32,
    pub destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    pub state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    pub control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    pub io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    pub param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const Pod)>,
    pub add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut Buffer)>,
    pub remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut Buffer)>,
    pub process: Option<unsafe extern "C" fn(*mut c_void)>,
    pub drained: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// A place in a list of listeners. The library writes to it, so it must not move while in use.
#[repr(C)]
pub struct Hook {
    _link: [*mut c_void; 2],
    _callbacks: [*mut c_void; 2],
    _removed: Option<unsafe extern "C" fn(*mut Hook)>,
    _private: *mut c_void,
}

impl Hook {
    pub const fn new() -> Self {
        Self {
            _link: [std::ptr::null_mut(); 2],
            _callbacks: [std::ptr::null_mut(); 2],
            _removed: None,
            _private: std::ptr::null_mut(),
        }
    }
}

/// How every remote object begins: a table of its methods and what to call them with.
#[repr(C)]
struct Interface<Methods> {
    kind: *const c_char,
    version: u32,
    methods: *const Methods,
    data: *mut c_void,
}

#[repr(C)]
pub struct CoreMethods {
    version: u32,
    /// `add_listener`, `hello`, `sync`, `pong` and `error`.
    _unused: [*const c_void; 5],
    get_registry: Option<unsafe extern "C" fn(*mut c_void, u32, usize) -> *mut Registry>,
}

/// The connection to the server.
#[repr(C)]
pub struct Core(Interface<CoreMethods>);

#[repr(C)]
pub struct RegistryMethods {
    version: u32,
    add_listener: Option<
        unsafe extern "C" fn(*mut c_void, *mut Hook, *const RegistryEvents, *mut c_void) -> c_int,
    >,
}

/// The list of everything on the server.
#[repr(C)]
pub struct Registry(Interface<RegistryMethods>);

type Global = unsafe extern "C" fn(*mut c_void, u32, u32, *const c_char, u32, *const Dict);

#[repr(C)]
pub struct RegistryEvents {
    pub version: u32,
    pub global: Option<Global>,
    pub global_remove: Option<unsafe extern "C" fn(*mut c_void, u32)>,
}

impl Core {
    /// Starts to list the server's objects.
    ///
    /// # Safety
    ///
    /// `this` must be a live connection, and its loop must be locked.
    pub unsafe fn registry(this: *mut Self) -> *mut Registry {
        // SAFETY: a `pw_core` begins with a `spa_interface`, whose methods stay valid as long as it.
        unsafe {
            let Interface { methods, data, .. } = &(*this).0;
            match (**methods).get_registry {
                Some(get_registry) => get_registry(*data, 3, 0),
                None => std::ptr::null_mut(),
            }
        }
    }
}

impl Registry {
    /// Reports all objects that exist, then changes.
    ///
    /// # Safety
    ///
    /// `this` must be live, with its loop locked. `hook`, `events` and `data` must stay where they
    /// are until `this` is destroyed.
    pub unsafe fn listen(
        this: *mut Self,
        hook: *mut Hook,
        events: *const RegistryEvents,
        data: *mut c_void,
    ) {
        // SAFETY: as for `Core::registry`.
        unsafe {
            let interface = &(*this).0;
            if let Some(add_listener) = (*interface.methods).add_listener {
                add_listener(interface.data, hook, events, data);
            }
        }
    }
}

macro_rules! library {
    ($($name:ident: fn($($argument:ty),*) $(-> $result:ty)?;)*) => {
        /// The functions of the library, which is never unloaded.
        pub struct Library {
            $(pub $name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)*
        }

        impl Library {
            fn load() -> Result<Self, libloading::Error> {
                // SAFETY: libpipewire has no initializers that depend on when it is loaded, and it
                // stays loaded, so the function pointers stay valid.
                unsafe {
                    let library = std::mem::ManuallyDrop::new(libloading::Library::new(
                        "libpipewire-0.3.so.0",
                    )?);
                    let result = Self {
                        // The types are those of the library's headers.
                        $($name: *library.get(concat!(stringify!($name), "\0").as_bytes())?,)*
                    };
                    (result.pw_init)(std::ptr::null_mut(), std::ptr::null_mut());
                    Ok(result)
                }
            }
        }
    };
}

library! {
    pw_init: fn(*mut c_int, *mut *mut *mut c_char);
    pw_thread_loop_new: fn(*const c_char, *const Dict) -> *mut ThreadLoop;
    pw_thread_loop_destroy: fn(*mut ThreadLoop);
    pw_thread_loop_get_loop: fn(*mut ThreadLoop) -> *mut Loop;
    pw_thread_loop_start: fn(*mut ThreadLoop) -> c_int;
    pw_thread_loop_stop: fn(*mut ThreadLoop);
    pw_thread_loop_lock: fn(*mut ThreadLoop);
    pw_thread_loop_unlock: fn(*mut ThreadLoop);
    pw_thread_loop_timed_wait: fn(*mut ThreadLoop, c_int) -> c_int;
    pw_thread_loop_signal: fn(*mut ThreadLoop, bool);
    pw_properties_new_dict: fn(*const Dict) -> *mut Properties;
    pw_proxy_destroy: fn(*mut Registry);
    pw_stream_new_simple: fn(
        *mut Loop, *const c_char, *mut Properties, *const StreamEvents, *mut c_void
    ) -> *mut Stream;
    pw_stream_destroy: fn(*mut Stream);
    pw_stream_connect: fn(*mut Stream, c_int, u32, c_int, *mut *const Pod, u32) -> c_int;
    pw_stream_get_core: fn(*mut Stream) -> *mut Core;
    pw_stream_get_node_id: fn(*mut Stream) -> u32;
    pw_stream_update_params: fn(*mut Stream, *mut *const Pod, u32) -> c_int;
    pw_stream_dequeue_buffer: fn(*mut Stream) -> *mut Buffer;
    pw_stream_queue_buffer: fn(*mut Stream, *mut Buffer) -> c_int;
    pw_stream_trigger_process: fn(*mut Stream) -> c_int;
}

/// The library, loaded and initialized by the first call.
pub fn library() -> Result<&'static Library, VcamError> {
    static LIBRARY: OnceLock<Result<Library, String>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| Library::load().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| super::unavailable(format!("libpipewire cannot be loaded ({error})")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Sizes and offsets from the C headers, for 64-bit systems.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn layouts_match_the_headers() {
        assert_eq!(size_of::<Data>(), 40);
        assert_eq!(offset_of!(Data, data), 24);
        assert_eq!(size_of::<Meta>(), 16);
        assert_eq!(size_of::<MetaHeader>(), 32);
        assert_eq!(size_of::<SpaBuffer>(), 24);
        assert_eq!(size_of::<Hook>(), 48);
        assert_eq!(offset_of!(StreamEvents, process), 64);
        assert_eq!(offset_of!(CoreMethods, get_registry), 48);
        assert_eq!(offset_of!(Interface<CoreMethods>, methods), 16);
    }
}
