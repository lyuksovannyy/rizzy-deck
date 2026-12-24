//! Makes Discord's media engine dump what it decodes, when nobody else has done so.
//!
//! The engine has a debugging feature that writes every received voice and video into files. Its
//! release builds ignore the environment variables that turn it on, so this is what it takes:
//!
//! - `var_os` of `libdiscord_dev`, in the program and in the engine: answers for the three
//!   variables of the dump;
//! - the setter of the dump's configuration, which release builds made always store `None`;
//! - the function that takes the next decoded picture of a dumped video. Before each call its
//!   video is told whether to write pictures, which makes video cost next to nothing until
//!   rizzy-deck wants it, and a video that changed its size continues in a new file;
//! - the constructor of a received video, to have it decode into memory. The dump cannot read
//!   what Vulkan and NVDEC leave in video memory;
//! - the timer that stops all video some time after Discord's window was hidden, put off while
//!   rizzy-deck wants video.
//!
//! The analysis behind it is that of the Discord Call Recorder. Sunbird allows one hook per
//! function, which is why this is only used without that plugin; see the module above.

use std::{
    ffi::{CStr, CString, OsStr, c_void},
    fs::{self, File},
    mem::transmute,
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    ptr,
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use super::{
    files::{MediaName, RETIRED},
    scan::{self, Image, find, find_once, relative},
};
use crate::abi::Api;

pub const DUMP_DIR: &str = "LIBDISCORD_MEDIA_DUMP_DIR";
pub const DUMP_VIDEO: &str = "LIBDISCORD_MEDIA_DUMP_VIDEO";
pub const DUMP_SECONDS: &str = "LIBDISCORD_MEDIA_DUMP_MAX_SECONDS";

/// A function of Discord that goes through one of ours.
struct Hook {
    /// Continues the original. Written by Sunbird before the first call can arrive.
    original: AtomicPtr<c_void>,
    installed: AtomicBool,
}

impl Hook {
    const fn new() -> Self {
        Self {
            original: AtomicPtr::new(ptr::null_mut()),
            installed: AtomicBool::new(false),
        }
    }

    fn original(&self) -> *mut c_void {
        self.original.load(Ordering::Acquire)
    }

    /// # Safety
    /// `target` must be the start of a function with the signature of `detour`.
    unsafe fn install(
        &self,
        api: &Api,
        target: *mut c_void,
        detour: *mut c_void,
    ) -> Result<(), String> {
        if self.installed.load(Ordering::Acquire) {
            return Ok(());
        }
        // SAFETY: as the caller promises; `original` is a static.
        let status = unsafe { api.hook(target, detour, self.original.as_ptr()) };
        if status != 0 || self.original().is_null() {
            return Err(format!("Sunbird did not allow a hook (status {status})"));
        }
        self.installed.store(true, Ordering::Release);
        Ok(())
    }
}

static VAR_OS: [Hook; 2] = [Hook::new(), Hook::new()];
static SETTER: Hook = Hook::new();
static NEXT_PICTURE: Hook = Hook::new();
static NEW_VIDEO: Hook = Hook::new();
static HIDDEN: Hook = Hook::new();

/// Sunbird is about to remove the hooks. Later ones have to be installed again.
pub fn released() {
    for hook in VAR_OS
        .iter()
        .chain([&SETTER, &NEXT_PICTURE, &NEW_VIDEO, &HIDDEN])
    {
        hook.installed.store(false, Ordering::Release);
    }
}

/// What could be hooked. The setter and the variables are a must.
#[derive(Debug, Default)]
pub struct Armed {
    /// Why there will be no video.
    pub no_video: Option<String>,
}

/// Before Discord starts: turns the dump on.
pub fn arm(api: &Api, video: bool) -> Result<Armed, String> {
    load_media_core();
    let core = scan::media_core().ok_or("Discord's media engine was not found")?;
    let main = scan::main_image().ok_or("Discord's code was not found")?;
    let results = [hook_var_os(api, 0, &main), hook_var_os(api, 1, &core)];
    if let [Err(main), Err(core)] = &results {
        return Err(format!("{main}; {core}"));
    }
    for problem in results.iter().filter_map(|r| r.as_ref().err()) {
        log::info!("{problem}");
    }
    hook_setter(api, &core)?;
    let no_video = match video {
        true => hook_video(api, &core).err(),
        false => Some("video was off when Discord started".to_owned()),
    };
    WRITE_VIDEO.store(no_video.is_none(), Ordering::Release);
    if no_video.is_none()
        && let Err(e) = hook_hidden_timer(api, &main)
    {
        log::warn!("video stops a while after Discord's window is hidden: {e}");
    }
    Ok(Armed { no_video })
}

/// After this library was loaded again into a Discord that dumps already. Not during a call,
/// which runs the code that gets changed.
pub fn rearm_video(api: &Api) -> Result<(), String> {
    let core = scan::media_core().ok_or("Discord's media engine was not found")?;
    hook_video(api, &core)?;
    let main = scan::main_image().ok_or("Discord's code was not found")?;
    if let Err(e) = hook_hidden_timer(api, &main) {
        log::warn!("video stops a while after Discord's window is hidden: {e}");
    }
    Ok(())
}

/// Whether [`rearm_video`] is not needed.
pub fn video_armed() -> bool {
    NEXT_PICTURE.installed.load(Ordering::Acquire) && NEW_VIDEO.installed.load(Ordering::Acquire)
}

/// Functions the Call Recorder has to hook and has not, as they still begin the way Discord's
/// binary does. One that is not found may be hooked, or be another one in this version of Discord.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Untouched {
    /// Without this hook nothing is dumped.
    pub setter: bool,
    /// Without this one most videos cannot be read.
    pub new_video: bool,
}

/// What the recorder did not hook. It runs first, so by now it has done what it can.
pub fn untouched() -> Untouched {
    scan::media_core().map_or_else(Untouched::default, |core| untouched_in(&core.code))
}

fn untouched_in(code: &[&[u8]]) -> Untouched {
    Untouched {
        setter: code.iter().any(|c| find_setter(c).is_some()),
        new_video: code.iter().any(|c| find_new_video(c).is_some()),
    }
}

fn hook_video(api: &Api, core: &Image) -> Result<(), String> {
    hook_next_picture(api, core)?;
    hook_new_video(api, core)
}

/// Discord loads its engine later than the plugin; hooks need it now.
fn load_media_core() {
    let Ok(exe) = fs::read_link("/proc/self/exe") else {
        return;
    };
    let Some(dir) = exe.parent() else { return };
    let candidates = [
        dir.join("../lib/discord-phoenix").join(scan::MEDIA_CORE),
        dir.join(scan::MEDIA_CORE),
    ];
    let Some(path) = candidates.iter().find_map(|p| p.canonicalize().ok()) else {
        return;
    };
    if let Ok(path) = CString::new(path.as_os_str().as_bytes()) {
        // SAFETY: a valid path of Discord's own library, which Discord is going to load itself.
        // The handle is kept forever.
        unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    }
}

// ---- The variables ----

type VarOs = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> *mut c_void;

static STD_VAR_OS: [AtomicPtr<c_void>; 2] = [const { AtomicPtr::new(ptr::null_mut()) }; 2];

unsafe extern "C" fn var_os<const SLOT: usize>(
    out: *mut c_void,
    name: *const u8,
    len: usize,
) -> *mut c_void {
    // SAFETY: the caller passes a string slice and room for the result; both functions have
    // this signature, and `STD_VAR_OS` is set before the hook is.
    unsafe {
        let ours = !name.is_null() && {
            let name = std::slice::from_raw_parts(name, len);
            [DUMP_DIR, DUMP_VIDEO, DUMP_SECONDS]
                .iter()
                .any(|v| v.as_bytes() == name)
        };
        let next = if ours {
            STD_VAR_OS[SLOT].load(Ordering::Acquire)
        } else {
            VAR_OS[SLOT].original()
        };
        transmute::<*mut c_void, VarOs>(next)(out, name, len)
    }
}

/// The function called through the first `call [rip + x]` within `len` bytes from `code`.
///
/// # Safety
/// The bytes must be code of a loaded image.
unsafe fn first_call(code: *const u8, len: usize) -> Option<*const u8> {
    // SAFETY: as the caller promises. The operand of such a call is an entry of the image's
    // offset table, which the loader has filled in.
    unsafe {
        let bytes = std::slice::from_raw_parts(code, len);
        let at = find(bytes, &[0xFF, 0x15])? + 2;
        let offset = i32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
        let entry = code.add(at + 4).offset(offset as isize);
        let target = entry.cast::<*const u8>().read_unaligned();
        (!target.is_null()).then_some(target)
    }
}

/// Offset of an instruction in `code` that takes the address `target`.
fn find_address_of(code: &[u8], target: usize) -> Option<usize> {
    let base = code.as_ptr() as usize;
    // `lea reg, [rip + x]`
    (0..code.len().saturating_sub(5)).find(|&i| {
        code[i] == 0x8D
            && code[i + 1] & 0xC7 == 0x05
            && relative(code, i + 2).is_some_and(|t| base.wrapping_add(t) == target)
    })
}

fn hook_var_os(api: &Api, slot: usize, image: &Image) -> Result<(), String> {
    let of = ["Discord", "Discord's media engine"][slot];
    let name = image.constants.iter().find_map(|c| {
        let at = find(c, DUMP_DIR.as_bytes())?;
        Some(c[at..].as_ptr() as usize)
    });
    let name = name.ok_or_else(|| format!("{of} does not know {DUMP_DIR}"))?;
    let user = image
        .code
        .iter()
        .find_map(|c| find_address_of(c, name).map(|at| c[at..].as_ptr()));
    let user = user.ok_or_else(|| format!("{of} does not use {DUMP_DIR}"))?;
    // What uses the name calls a helper, which calls `libdiscord_dev::var_os`, which would call
    // the one of the standard library in a debug build.
    // SAFETY: each address is code of a loaded image, with more code behind it.
    let (dev, std) = unsafe {
        let helper = first_call(user, 48);
        let dev = helper.and_then(|f| first_call(f, 64));
        (dev, dev.and_then(|f| first_call(f, 128)))
    };
    let (Some(dev), Some(std)) = (dev, std) else {
        return Err(format!("{of} reads its variables in another way"));
    };
    STD_VAR_OS[slot].store(std.cast_mut().cast(), Ordering::Release);
    let detour = if slot == 0 { var_os::<0> } else { var_os::<1> } as VarOs;
    // SAFETY: `dev` was found by its use, as a function that returns an `Option<OsString>`.
    unsafe {
        VAR_OS[slot].install(api, dev.cast_mut().cast(), detour as *mut c_void)?;
    }
    Ok(())
}

// ---- The configuration ----

/// The engine's `Option<MediaDump>`; a capacity of `u64::MAX` is `None`. The path belongs to the
/// allocator of the engine, so it is moved here and never freed.
#[repr(C)]
#[derive(Clone, Copy)]
struct DumpConfig {
    path_capacity: u64,
    path: *mut u8,
    path_len: u64,
    max_seconds: u32,
    video: u8,
    _pad: [u8; 3],
}

const NONE: u64 = u64::MAX;

type Setter =
    unsafe extern "C" fn(*mut DumpConfig, *mut c_void, *mut DumpConfig) -> *mut DumpConfig;

static WRITE_VIDEO: AtomicBool = AtomicBool::new(false);

/// Lets the original run with `None` and then puts the configuration where it belongs, in the
/// first field of the result.
unsafe extern "C" fn set_dump(
    out: *mut DumpConfig,
    builder: *mut c_void,
    config: *mut DumpConfig,
) -> *mut DumpConfig {
    // SAFETY: the caller's pointers are used as the original does: `config` is moved out of,
    // `out` is written after the original has initialized it.
    unsafe {
        let original = transmute::<*mut c_void, Setter>(SETTER.original());
        if (*config).path_capacity == NONE {
            return original(out, builder, config);
        }
        let mut wanted = *config;
        wanted.video = u8::from(WRITE_VIDEO.load(Ordering::Acquire));
        let mut none = DumpConfig {
            path_capacity: NONE,
            path: ptr::null_mut(),
            path_len: 0,
            max_seconds: 0,
            video: 0,
            _pad: [0; 3],
        };
        let result = original(out, builder, &raw mut none);
        *out = wanted;
        result
    }
}

/// Start of the setter, up to the move of the 32 bytes.
const SETTER_START: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xF3, 0x49, 0x89, 0xFE, 0x48,
    0x83, 0x3A, 0xFF, 0x74, 0x22, 0x0F, 0x10, 0x02, 0x0F, 0x10, 0x4A, 0x10,
];
/// `mov qword [rbx], -1`: stores `None` whatever it was given.
const SETTER_STORES_NONE: &[u8] = &[0x48, 0xC7, 0x03, 0xFF, 0xFF, 0xFF, 0xFF];
const SETTER_LEN: usize = 0x9F;

fn find_setter(code: &[u8]) -> Option<usize> {
    let mut found = None;
    let mut from = 0;
    while let Some(at) = find(&code[from..], SETTER_START).map(|at| from + at) {
        let body = &code[at..(at + SETTER_LEN).min(code.len())];
        if find(body, SETTER_STORES_NONE).is_some() && found.replace(at).is_some() {
            return None;
        }
        from = at + SETTER_START.len();
    }
    found
}

fn hook_setter(api: &Api, core: &Image) -> Result<(), String> {
    let at = core
        .code
        .iter()
        .find_map(|c| find_setter(c).map(|at| c[at..].as_ptr()));
    let at = at.ok_or("this version of Discord has another media engine")?;
    // SAFETY: the pattern covers how the function uses its three arguments.
    unsafe { SETTER.install(api, at.cast_mut().cast(), set_dump as Setter as *mut c_void) }
}

// ---- Pictures ----

/// A dumped video, as the engine's dump thread keeps it. The offsets are checked by
/// [`find_dump`].
#[repr(C)]
struct DumpedVideo {
    user: [usize; 3],
    sink: [usize; 7],
    path_capacity: usize,
    path: *const u8,
    path_len: usize,
    /// `Option<BufWriter<File>>`; a capacity of `usize::MAX` is `None`.
    writer: [usize; 4],
    written: u64,
    /// Pictures of another size, unreadable ones, and those beyond `max_frames`.
    dropped: u64,
    max_frames: u64,
    size_known: u32,
    width: u32,
    height: u32,
    closed: u8,
    buffer: [usize; 3],
    failed_at: [u32; 3],
    /// Unreadable pictures.
    failures: u64,
}

const SINK: usize = 0x18;
const NO_WRITER: usize = usize::MAX;

type NextPicture = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
type DropWriter = unsafe extern "C" fn(*mut c_void);

static DROP_WRITER: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

/// A video the engine is dumping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dumped {
    pub name: MediaName,
    /// Pictures come, and none of them can be read.
    pub unreadable: bool,
}

struct Seen {
    /// Address of the path, which is the video's alone while it exists.
    key: usize,
    name: Option<MediaName>,
    polled: Instant,
    written: u64,
    dropped: u64,
    failed_at: [u32; 3],
    failures: u64,
    /// Unreadable pictures when the last one was written.
    failures_then: u64,
}

static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());
/// Whose pictures are to be written, as `(stream or camera, user)`.
static WANTED: Mutex<Vec<(bool, String)>> = Mutex::new(Vec::new());

/// Have the pictures of every video written, for the Call Recorder, which could not install its
/// own hooks. It gives their memory back.
static WRITE_ALL: AtomicBool = AtomicBool::new(false);

/// The dump thread looks at each open video many times a second.
const GONE: Duration = Duration::from_secs(3);
/// Unreadable pictures in a row that are more than a hiccup.
const HOPELESS: u64 = 30;

/// The videos the engine receives right now.
pub fn dumped() -> Vec<Dumped> {
    let seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let open = seen.iter().filter(|v| v.polled.elapsed() < GONE);
    open.filter_map(|v| {
        Some(Dumped {
            name: v.name.clone()?,
            unreadable: v.failures - v.failures_then > HOPELESS,
        })
    })
    .collect()
}

/// Has the pictures of every video written, whatever [`want_video`] says.
pub fn write_all(on: bool) {
    WRITE_ALL.store(on, Ordering::Release);
}

/// Has pictures of these written and no others: `(whether a stream, user)`.
pub fn want_video(wanted: Vec<(bool, String)>) {
    KEEP_VISIBLE.store(!wanted.is_empty(), Ordering::Release);
    *WANTED.lock().unwrap_or_else(PoisonError::into_inner) = wanted;
}

unsafe extern "C" fn next_picture(out: *mut c_void, sink: *mut c_void) -> *mut c_void {
    // SAFETY: the dump thread passes the `sink` field of a video it has exclusively, which is
    // what `find_dump` checked.
    unsafe {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            look_at(&mut *sink.byte_sub(SINK).cast::<DumpedVideo>());
        }));
        transmute::<*mut c_void, NextPicture>(NEXT_PICTURE.original())(out, sink)
    }
}

/// Runs in the dump thread, before it takes the next picture of `video`.
///
/// # Safety
/// `video` must be one of the engine's.
unsafe fn look_at(video: &mut DumpedVideo) {
    if video.closed != 0 || video.path.is_null() {
        return;
    }
    let now = Instant::now();
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let key = video.path as usize;
    // A new video may get the address of a closed one; its counters start over.
    let known = seen.iter().position(|v| {
        v.key == key
            && v.written <= video.written
            && v.failures <= video.failures
            && now.duration_since(v.polled) < GONE
    });
    let i = known.unwrap_or_else(|| {
        seen.retain(|v| v.key != key && now.duration_since(v.polled) < GONE);
        // SAFETY: the engine's `PathBuf`.
        let path = unsafe { path_of(video) };
        let name = path.file_name().and_then(OsStr::to_str);
        seen.push(Seen {
            key,
            name: name.and_then(MediaName::parse),
            polled: now,
            written: video.written,
            dropped: video.dropped,
            failed_at: video.failed_at,
            failures: video.failures,
            failures_then: video.failures,
        });
        seen.len() - 1
    });
    let v = &mut seen[i];
    let resized = video.dropped > v.dropped
        && (video.failed_at, video.failures) == (v.failed_at, v.failures)
        && video.written < video.max_frames;
    if video.written > v.written {
        v.failures_then = video.failures;
    }
    (v.polled, v.written, v.dropped) = (now, video.written, video.dropped);
    (v.failed_at, v.failures) = (video.failed_at, video.failures);
    let wanted = v.name.as_ref().is_some_and(|name| {
        let wanted = WANTED.lock().unwrap_or_else(PoisonError::into_inner);
        wanted
            .iter()
            .any(|(stream, user)| (*stream, &**user) == (name.stream, &*name.user))
    });
    drop(seen);
    if resized && video.size_known & 1 != 0 && video.writer[0] != NO_WRITER {
        // SAFETY: as the caller promises.
        unsafe { start_new_file(video) };
    }
    // At its limit the engine takes pictures and throws them away without reading them.
    let write = wanted || WRITE_ALL.load(Ordering::Acquire);
    video.max_frames = if write { u64::MAX } else { 0 };
}

/// # Safety
/// `video` must be one of the engine's.
unsafe fn path_of(video: &DumpedVideo) -> &Path {
    // SAFETY: the engine's `PathBuf` lives as long as the video.
    Path::new(OsStr::from_bytes(unsafe {
        std::slice::from_raw_parts(video.path, video.path_len)
    }))
}

/// The engine keeps the size of the first picture and drops those of another one. Closes the
/// file and forgets the size, so that the next picture begins a new file.
///
/// # Safety
/// `video` must be one of the engine's, with an open writer.
unsafe fn start_new_file(video: &mut DumpedVideo) {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let drop_writer = DROP_WRITER.load(Ordering::Acquire);
    if drop_writer.is_null() {
        return;
    }
    // SAFETY: this is what the engine itself does with a writer it no longer needs; `None` says
    // that it is gone.
    unsafe {
        transmute::<*mut c_void, DropWriter>(drop_writer)((&raw mut video.writer).cast());
        video.writer[0] = NO_WRITER;
        video.size_known = 0;
        // The engine opens the same path again.
        let path = path_of(video);
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let _ = fs::rename(path, path.with_file_name(format!("{stem}{RETIRED}{n}.y4m")));
    }
}

/// `if size_known && (w != width || h != height)` in the dump thread. `None` is any byte.
const SIZE_CHECK: &[Option<u8>] = &[
    Some(0xF6),
    Some(0x83),
    Some(0xA0),
    Some(0),
    Some(0),
    Some(0),
    Some(1),
    Some(0x74),
    None,
    Some(0x3B),
    Some(0x8B),
    Some(0xA4),
    Some(0),
    Some(0),
    Some(0),
    Some(0x0F),
    Some(0x85),
    None,
    None,
    None,
    None,
    Some(0x3B),
    Some(0x83),
    Some(0xA8),
    Some(0),
    Some(0),
    Some(0),
    Some(0x0F),
    Some(0x85),
];

/// Offsets of the table entry of the function that takes the next picture, and of the one that
/// drops a writer.
fn find_dump(code: &[u8]) -> Option<(usize, usize)> {
    let fixed: Vec<u8> = SIZE_CHECK.iter().map_while(|b| *b).collect();
    let mut found = None;
    let mut from = 0;
    while let Some(at) = find(&code[from..], &fixed).map(|at| from + at) {
        from = at + 1;
        let here = code.get(at..at + SIZE_CHECK.len())?;
        let same = |(pattern, byte): (&Option<u8>, &u8)| pattern.is_none_or(|p| p == *byte);
        if SIZE_CHECK.iter().zip(here).all(same) && found.replace(at).is_some() {
            return None;
        }
    }
    let at = found?;
    let near = |before: usize, after: usize, needle: &[u8]| {
        let start = at.saturating_sub(before);
        let area = &code[start..(at + after).min(code.len())];
        find(area, needle).map(|i| start + i + needle.len())
    };
    // The other fields, each used the way it is expected here.
    near(0x100, 0, &[0x80, 0xBB, 0xAC, 0, 0, 0, 0])?; // cmp byte [rbx+0xAC], 0: closed
    near(0x100, 0, &[0x48, 0x3B, 0x93, 0x98, 0, 0, 0])?; // cmp rdx, [rbx+0x98]: max_frames
    near(0, 0x100, &[0x48, 0xFF, 0x83, 0x90, 0, 0, 0])?; // inc qword [rbx+0x90]: dropped
    near(0, 0x100, &[0x48, 0xFF, 0x83, 0x88, 0, 0, 0])?; // inc qword [rbx+0x88]: written
    near(0x1000, 0, &[0x48, 0xFF, 0x83, 0xD8, 0, 0, 0])?; // inc qword [rbx+0xD8]: failures
    near(0x1000, 0, &[0x89, 0xAB, 0xD0, 0, 0, 0])?; // mov [rbx+0xD0], ebp: failed_at
    near(0, 0x400, &[0x48, 0x8D, 0x73, 0x50, 0xFF, 0x15])?; // File::create(rbx+0x50): path
    // cmp qword [r15], -1; je; mov rdi, r15; call drop_in_place::<BufWriter<File>>
    let drop_writer = near(
        0,
        0x800,
        &[0x49, 0x83, 0x3F, 0xFF, 0x74, 0x08, 0x4C, 0x89, 0xFF, 0xE8],
    )?;
    // lea rsi, [rbx+0x18]; call [rip+x]
    let next = near(0, 0x400, &[0x48, 0x8D, 0x73, 0x18, 0xFF, 0x15])?;
    Some((relative(code, next)?, relative(code, drop_writer)?))
}

fn hook_next_picture(api: &Api, core: &Image) -> Result<(), String> {
    let found = core.code.iter().find_map(|c| {
        let (next, drop_writer) = find_dump(c)?;
        let base = c.as_ptr();
        // Both are in the image, but the table entry is not in its code.
        Some((base.wrapping_add(next), base.wrapping_add(drop_writer)))
    });
    let (next, drop_writer) = found.ok_or("this version of Discord dumps video differently")?;
    DROP_WRITER.store(drop_writer.cast_mut().cast(), Ordering::Release);
    // SAFETY: the operand of a call in the engine's code is an entry of its offset table, which
    // holds the function that is called with a place for a picture and the sink.
    unsafe {
        let target = next.cast::<*mut c_void>().read_unaligned();
        NEXT_PICTURE.install(api, target, next_picture as NextPicture as *mut c_void)
    }
}

// ---- Decoding ----

/// `VideoReceiveStream::new(out, config, ..)`. The other arguments are passed on as they are.
type NewVideo = unsafe extern "C" fn(
    *mut c_void,
    *mut u8,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
) -> *mut c_void;

/// `bool`: pictures may be in video memory. Vulkan steps back without it.
const CONFIG_NATIVE: usize = 0x140;
/// Tag of `Option<GpuId>`, the GPU that draws the window. NVDEC leaves pictures in video memory
/// only if it is the same.
const CONFIG_GPU: usize = 0x142;
const CONFIG_CODEC: usize = 0x163;
const H265: u8 = 1;
const H264: u8 = 2;

/// Start of the function, up to the read of the codec.
const NEW_VIDEO_START: &[u8] = &[
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x53, 0x48, 0x81, 0xEC, 0xA8, 0x0C, 0x00,
    0x00, 0x49, 0x89, 0xF6, 0x48, 0x8B, 0xB4, 0x24, 0xF0, 0x0C, 0x00, 0x00, 0x48, 0x8B, 0x84, 0x24,
    0xE8, 0x0C, 0x00, 0x00, 0x48, 0x89, 0x54, 0x24, 0x30, 0x48, 0x89, 0x4C, 0x24, 0x38, 0x4C, 0x89,
    0x44, 0x24, 0x40, 0x4C, 0x89, 0x4C, 0x24, 0x48, 0x48, 0x89, 0x84, 0x24, 0x40, 0x01, 0x00, 0x00,
    0x48, 0x89, 0xB4, 0x24, 0x48, 0x01, 0x00, 0x00, 0x41, 0x0F, 0xB6, 0x86, 0x63, 0x01, 0x00, 0x00,
];
/// Soon after: `movzx ecx, byte [config+0x140]` and the copy of the 33 bytes from `config+0x142`.
const READS_NATIVE: &[u8] = &[0x41, 0x0F, 0xB6, 0x8E, 0x40, 0x01, 0x00, 0x00];
const READS_GPU: &[u8] = &[
    0x41, 0x0F, 0xB6, 0x8E, 0x62, 0x01, 0x00, 0x00, 0x88, 0x48, 0x20, 0x41, 0x0F, 0x10, 0x86, 0x42,
    0x01, 0x00, 0x00, 0x41, 0x0F, 0x10, 0x8E, 0x52, 0x01, 0x00, 0x00,
];

static INTO_MEMORY: AtomicBool = AtomicBool::new(false);

/// Whether videos that open from now on decode into memory.
pub fn decode_into_memory(on: bool) {
    INTO_MEMORY.store(on, Ordering::Release);
}

unsafe extern "C" fn new_video(
    out: *mut c_void,
    config: *mut u8,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
    g: usize,
) -> *mut c_void {
    // SAFETY: the caller owns `config` during the call, whose fields the pattern covers.
    // They are put back, as the caller may use it again.
    unsafe {
        let original = transmute::<*mut c_void, NewVideo>(NEW_VIDEO.original());
        let (native, gpu) = (config.add(CONFIG_NATIVE), config.add(CONFIG_GPU));
        let before = (*native, *gpu);
        let codec = *config.add(CONFIG_CODEC);
        let change = INTO_MEMORY.load(Ordering::Acquire)
            && before.0 <= 1
            && before.1 <= 1
            // Better not passed through than not shown.
            && catch_unwind(|| decodes_without_vulkan(codec)).unwrap_or(false);
        if !change {
            return original(out, config, a, b, c, d, e, f, g);
        }
        (*native, *gpu) = (0, 0);
        let result = original(out, config, a, b, c, d, e, f, g);
        (*native, *gpu) = before;
        result
    }
}

fn find_new_video(code: &[u8]) -> Option<usize> {
    let at = find_once(code, NEW_VIDEO_START)?;
    let body = &code[at + NEW_VIDEO_START.len()..(at + 0x180).min(code.len())];
    (find(body, READS_NATIVE).is_some() && find(body, READS_GPU).is_some()).then_some(at)
}

fn hook_new_video(api: &Api, core: &Image) -> Result<(), String> {
    let at = core
        .code
        .iter()
        .find_map(|c| find_new_video(c).map(|at| c[at..].as_ptr()));
    let at = at.ok_or("this version of Discord decodes video differently")?;
    // SAFETY: the pattern covers the stack arguments and the configuration.
    unsafe {
        NEW_VIDEO.install(
            api,
            at.cast_mut().cast(),
            new_video as NewVideo as *mut c_void,
        )
    }
}

/// Whether something other than Vulkan decodes this codec. All but these two have software
/// decoders.
fn decodes_without_vulkan(codec: u8) -> bool {
    static NVDEC: OnceLock<bool> = OnceLock::new();
    static VAAPI: OnceLock<[bool; 2]> = OnceLock::new();
    match codec {
        H264 | H265 => {
            *NVDEC.get_or_init(has_nvdec)
                || VAAPI.get_or_init(|| vaapi_decoders().unwrap_or_default())
                    [usize::from(codec == H265)]
        }
        _ => true,
    }
}

fn open_library(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: a system library that Discord's decoders use as well. Never closed.
    let library = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    (!library.is_null()).then_some(library)
}

fn has_nvdec() -> bool {
    Path::new("/proc/driver/nvidia/version").exists() && open_library(c"libnvcuvid.so.1").is_some()
}

/// Whether some GPU decodes H.264 and H.265 with VAAPI.
fn vaapi_decoders() -> Option<[bool; 2]> {
    type Display = *mut c_void;
    const PROFILES: [i32; 2] = [7, 17]; // VAProfileH264High, VAProfileHEVCMain
    const DECODE: i32 = 1; // VAEntrypointVLD
    let (drm, va) = (
        open_library(c"libva-drm.so.2")?,
        open_library(c"libva.so.2")?,
    );
    let symbol = |library, name: &CStr| {
        // SAFETY: an open library and a valid name.
        let at = unsafe { libc::dlsym(library, name.as_ptr()) };
        (!at.is_null()).then_some(at)
    };
    let mut found = [false; 2];
    // SAFETY: the signatures are those of libva 2, and the list has the room the library asks
    // for.
    unsafe {
        let display: unsafe extern "C" fn(i32) -> Display =
            transmute(symbol(drm, c"vaGetDisplayDRM")?);
        let initialize: unsafe extern "C" fn(Display, *mut i32, *mut i32) -> i32 =
            transmute(symbol(va, c"vaInitialize")?);
        let max: unsafe extern "C" fn(Display) -> i32 =
            transmute(symbol(va, c"vaMaxNumEntrypoints")?);
        let query: unsafe extern "C" fn(Display, i32, *mut i32, *mut i32) -> i32 =
            transmute(symbol(va, c"vaQueryConfigEntrypoints")?);
        let terminate: unsafe extern "C" fn(Display) -> i32 =
            transmute(symbol(va, c"vaTerminate")?);
        for entry in fs::read_dir("/dev/dri").ok()?.flatten() {
            if !entry.file_name().to_string_lossy().starts_with("renderD") {
                continue;
            }
            let Ok(node) = File::options().read(true).write(true).open(entry.path()) else {
                continue;
            };
            let gpu = display(node.as_raw_fd());
            if gpu.is_null() {
                continue;
            }
            let (mut major, mut minor) = (0, 0);
            if initialize(gpu, &raw mut major, &raw mut minor) == 0 {
                for (found, profile) in found.iter_mut().zip(PROFILES) {
                    let mut list = vec![0i32; max(gpu).clamp(1, 256) as usize];
                    let mut n = 0;
                    *found |= query(gpu, profile, list.as_mut_ptr(), &raw mut n) == 0
                        && list.iter().take(n.max(0) as usize).any(|e| *e == DECODE);
                }
            }
            terminate(gpu);
        }
    }
    Some(found)
}

// ---- The hidden window ----

/// Start of the policy that stops video while the window is hidden.
#[repr(C)]
struct HiddenTimer {
    armed: u64,
    deadline_ms: u64,
}

type Expire = unsafe extern "C" fn(*mut HiddenTimer, u64) -> bool;

/// Start of the function, with the comparison of the deadline.
const EXPIRE_START: &[u8] = &[
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x53, 0x48, 0x81, 0xEC, 0xA8, 0x00, 0x00,
    0x00, 0x4C, 0x8B, 0x7F, 0x08, 0x4C, 0x39, 0xFE, 0x0F, 0x93, 0xC0, 0x22, 0x07, 0x3C, 0x01, 0x0F,
    0x85,
];
/// Its end: disarms the timer and clears "video allowed".
const EXPIRE_CUTS: &[u8] = &[
    0x48, 0xC7, 0x03, 0x00, 0x00, 0x00, 0x00, 0x8A, 0x43, 0x29, 0xC6, 0x43, 0x29, 0x00,
];
const EXPIRE_LEN: usize = 0x2C7;
const PUT_OFF_MS: u64 = 30_000;

static KEEP_VISIBLE: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn expire(timer: *mut HiddenTimer, now_ms: u64) -> bool {
    // SAFETY: the caller has the policy exclusively; it begins with these two fields.
    unsafe {
        let t = &mut *timer;
        if KEEP_VISIBLE.load(Ordering::Acquire) && t.armed & 1 != 0 && now_ms >= t.deadline_ms {
            // Not disarmed: Discord stops the video soon after nobody wants it any more.
            t.deadline_ms = now_ms.saturating_add(PUT_OFF_MS);
            return false;
        }
        transmute::<*mut c_void, Expire>(HIDDEN.original())(timer, now_ms)
    }
}

fn find_expire(code: &[u8]) -> Option<usize> {
    let at = find_once(code, EXPIRE_START)?;
    find(&code[at..(at + EXPIRE_LEN).min(code.len())], EXPIRE_CUTS).map(|_| at)
}

fn hook_hidden_timer(api: &Api, main: &Image) -> Result<(), String> {
    let at = main
        .code
        .iter()
        .find_map(|c| find_expire(c).map(|at| c[at..].as_ptr()));
    let at = at.ok_or("the timer was not found in this version of Discord")?;
    // SAFETY: the pattern covers both arguments.
    unsafe { HIDDEN.install(api, at.cast_mut().cast(), expire as Expire as *mut c_void) }
}

/// Tells the engine where to dump to.
///
/// # Safety
/// Nothing else may use the environment, as before Discord starts.
pub unsafe fn set_variables(dir: Option<&PathBuf>, video: bool) {
    // SAFETY: as the caller promises.
    unsafe {
        for name in [DUMP_DIR, DUMP_VIDEO, DUMP_SECONDS] {
            std::env::remove_var(name);
        }
        if let Some(dir) = dir {
            std::env::set_var(DUMP_DIR, dir);
            std::env::set_var(DUMP_SECONDS, "86400");
            if video {
                std::env::set_var(DUMP_VIDEO, "1");
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::mem::offset_of;

    use super::*;

    /// The statics are shared by all tests.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    pub fn alone() -> std::sync::MutexGuard<'static, ()> {
        ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// As if the hooks for video were there, or not.
    pub fn pretend_armed(on: bool) {
        NEXT_PICTURE.installed.store(on, Ordering::Release);
        NEW_VIDEO.installed.store(on, Ordering::Release);
    }

    #[test]
    fn layouts_are_the_engines() {
        assert_eq!(size_of::<DumpConfig>(), 0x20);
        assert_eq!(offset_of!(DumpConfig, max_seconds), 0x18);
        assert_eq!(offset_of!(DumpConfig, video), 0x1C);
        assert_eq!(size_of::<DumpedVideo>(), 0xE0);
        assert_eq!(offset_of!(DumpedVideo, sink), SINK);
        assert_eq!(offset_of!(DumpedVideo, path_capacity), 0x50);
        assert_eq!(offset_of!(DumpedVideo, writer), 0x68);
        assert_eq!(offset_of!(DumpedVideo, written), 0x88);
        assert_eq!(offset_of!(DumpedVideo, dropped), 0x90);
        assert_eq!(offset_of!(DumpedVideo, max_frames), 0x98);
        assert_eq!(offset_of!(DumpedVideo, size_known), 0xA0);
        assert_eq!(offset_of!(DumpedVideo, closed), 0xAC);
        assert_eq!(offset_of!(DumpedVideo, failed_at), 0xC8);
        assert_eq!(offset_of!(DumpedVideo, failures), 0xD8);
    }

    #[test]
    fn functions_must_match_exactly_once() {
        let mut setter = SETTER_START.to_vec();
        setter.extend([0x90; 20]);
        setter.extend(SETTER_STORES_NONE);
        setter.resize(0x100, 0x90);
        let mut code = vec![0xCC; 64];
        code.extend(&setter);
        assert_eq!(find_setter(&code), Some(64));
        code.extend(&setter);
        assert_eq!(find_setter(&code), None);

        let mut code = vec![0xCC; 64];
        code.extend(NEW_VIDEO_START);
        code.extend(READS_NATIVE);
        assert_eq!(find_new_video(&code), None, "the GPU is somewhere else");
        code.extend(READS_GPU);
        assert_eq!(find_new_video(&code), Some(64));
        let mut all = [setter.as_slice(), &code].concat();
        let mut check = |at: usize| {
            all[at] = 0xE9; // a jump, as a hook puts it there
            let found = untouched_in(&[&[0x90; 9], &all]);
            (found.setter, found.new_video)
        };
        let new_video = setter.len() + 64;
        assert_eq!(check(setter.len()), (true, true));
        assert_eq!(check(0), (false, true));
        assert_eq!(check(new_video), (false, false));

        let mut code = vec![0xCC; 8];
        code.extend(EXPIRE_START);
        assert_eq!(find_expire(&code), None);
        code.extend(EXPIRE_CUTS);
        assert_eq!(find_expire(&code), Some(8));
        assert_eq!(find_dump(&code), None);
    }

    #[test]
    fn address_uses_are_found() {
        // nop; lea rdi, [rip + 3]; three bytes; the target
        let code = [0x90, 0x48, 0x8D, 0x3D, 3, 0, 0, 0, 1, 2, 3, 0xAA];
        let target = &raw const code[11] as usize;
        assert_eq!(find_address_of(&code, target), Some(2));
        assert_eq!(find_address_of(&code, target + 1), None);
    }

    #[test]
    fn the_setter_keeps_the_configuration() {
        unsafe extern "C" fn original(
            out: *mut DumpConfig,
            _: *mut c_void,
            config: *mut DumpConfig,
        ) -> *mut DumpConfig {
            // SAFETY: called with valid pointers below.
            unsafe {
                assert_eq!((*config).path_capacity, NONE);
                *out = *config;
            }
            out
        }
        let _alone = alone();
        SETTER
            .original
            .store(original as Setter as *mut c_void, Ordering::Release);
        for (allowed, path_capacity) in [(true, 6), (false, 6), (true, NONE)] {
            WRITE_VIDEO.store(allowed, Ordering::Release);
            let mut config = DumpConfig {
                path_capacity,
                path: 8 as *mut u8,
                path_len: 6,
                max_seconds: 9,
                video: 1,
                _pad: [0; 3],
            };
            let mut out = config;
            out.path_capacity = 0;
            // SAFETY: both are valid, and the fake ignores the builder.
            let result = unsafe { set_dump(&raw mut out, ptr::null_mut(), &raw mut config) };
            assert_eq!(result, &raw mut out);
            assert_eq!(out.path_capacity, path_capacity);
            if path_capacity != NONE {
                assert_eq!((out.max_seconds, out.video), (9, u8::from(allowed)));
            }
        }
    }

    #[test]
    fn video_is_written_only_while_wanted() {
        unsafe extern "C" fn original(out: *mut c_void, _: *mut c_void) -> *mut c_void {
            out
        }
        unsafe extern "C" fn close(_: *mut c_void) {}
        let _alone = alone();
        NEXT_PICTURE
            .original
            .store(original as NextPicture as *mut c_void, Ordering::Release);
        DROP_WRITER.store(close as DropWriter as *mut c_void, Ordering::Release);
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("stream-1-user-200000000000000001-video-3.y4m");
        fs::write(&path, "x").unwrap();
        let text = path.to_str().unwrap();
        // SAFETY: all zeros is valid for numbers and pointers.
        let mut video: DumpedVideo = unsafe { std::mem::zeroed() };
        (video.path, video.path_len) = (text.as_ptr(), text.len());
        (video.max_frames, video.written, video.size_known) = (1_000, 5, 1);
        let poll = |video: &mut DumpedVideo| {
            // SAFETY: the sink of a video, as the engine passes it.
            unsafe {
                let sink = (&raw mut *video).byte_add(SINK).cast();
                next_picture(ptr::null_mut(), sink);
            }
        };
        want_video(Vec::new());
        poll(&mut video);
        assert_eq!(video.max_frames, 0);
        // Thrown away while paused, which is no change of size.
        video.dropped = 50;
        poll(&mut video);
        want_video(vec![(false, "200000000000000001".into())]);
        poll(&mut video);
        assert_eq!(video.max_frames, 0, "their camera, not their stream");
        want_video(vec![(true, "200000000000000001".into())]);
        poll(&mut video);
        assert_eq!((video.max_frames, video.size_known), (u64::MAX, 1));

        want_video(Vec::new());
        poll(&mut video);
        assert_eq!(video.max_frames, 0);
        write_all(true);
        poll(&mut video);
        assert_eq!(video.max_frames, u64::MAX, "for the recorder");
        write_all(false);
        want_video(vec![(true, "200000000000000001".into())]);
        poll(&mut video);

        let mine = || {
            let all = dumped();
            let mut mine = all.iter().filter(|d| d.name.user == "200000000000000001");
            mine.next().unwrap().unreadable
        };
        (video.dropped, video.failures, video.failed_at) = (100, 50, [1, 2, 3]);
        poll(&mut video);
        assert!(path.exists(), "unreadable, not resized");
        assert!(mine());
        video.written += 1;
        poll(&mut video);
        assert!(!mine());

        video.dropped += 1;
        poll(&mut video);
        assert_eq!((video.writer[0], video.size_known), (NO_WRITER, 0));
        assert!(!path.exists(), "continues in a new file");
        video.closed = 1;
        video.max_frames = 7;
        poll(&mut video);
        assert_eq!(video.max_frames, 7);
        want_video(Vec::new());
    }

    #[test]
    fn new_videos_decode_into_memory_only_when_asked() {
        unsafe extern "C" fn original(
            out: *mut c_void,
            config: *mut u8,
            a: usize,
            b: usize,
            c: usize,
            d: usize,
            e: usize,
            f: usize,
            g: usize,
        ) -> *mut c_void {
            assert_eq!([a, b, c, d, e, f, g], [1, 2, 3, 4, 5, 6, 7]);
            // SAFETY: called with valid pointers below.
            unsafe {
                *out.cast::<[u8; 2]>() = [*config.add(CONFIG_NATIVE), *config.add(CONFIG_GPU)]
            };
            out
        }
        let _alone = alone();
        NEW_VIDEO
            .original
            .store(original as NewVideo as *mut c_void, Ordering::Release);
        let mut config = [7u8; 0x170];
        (config[CONFIG_NATIVE], config[CONFIG_GPU]) = (1, 1);
        let before = config;
        for (on, seen) in [(false, [1, 1]), (true, [0, 0])] {
            decode_into_memory(on);
            let mut out = [9u8; 2];
            let to = (&raw mut out).cast();
            // SAFETY: both have the size the fake uses.
            unsafe { new_video(to, config.as_mut_ptr(), 1, 2, 3, 4, 5, 6, 7) };
            assert_eq!(out, seen);
            assert_eq!(config, before, "the caller's configuration stays");
        }
        decode_into_memory(false);
    }

    #[test]
    fn the_hidden_window_keeps_video_while_wanted() {
        unsafe extern "C" fn original(timer: *mut HiddenTimer, now: u64) -> bool {
            // SAFETY: called with a valid timer below.
            let t = unsafe { &mut *timer };
            let due = t.armed & 1 != 0 && now >= t.deadline_ms;
            t.armed &= u64::from(!due);
            due
        }
        let _alone = alone();
        HIDDEN
            .original
            .store(original as Expire as *mut c_void, Ordering::Release);
        let mut t = HiddenTimer {
            armed: 1,
            deadline_ms: 30_000,
        };
        // SAFETY: a valid timer.
        let mut at = |now| unsafe { expire(&raw mut t, now) };
        KEEP_VISIBLE.store(true, Ordering::Release);
        assert!(!at(29_999));
        assert!(!at(31_000), "put off to 61 s");
        KEEP_VISIBLE.store(false, Ordering::Release);
        assert!(!at(60_000));
        assert!(at(61_000));
    }

    fn installed(name: &str) -> Vec<u8> {
        fs::read(std::env::var(name).unwrap()).unwrap()
    }

    /// `MEDIA_CORE=/path/to/libdiscord_media_core.so DISCORD=/path/to/discord-phoenix`
    #[test]
    #[ignore = "needs an installed Discord Phoenix"]
    fn patterns_match_the_installed_discord() {
        let core = installed("MEDIA_CORE");
        assert!(find_setter(&core).is_some(), "setter");
        assert!(find_dump(&core).is_some(), "video dump");
        assert!(find_new_video(&core).is_some(), "video receiver");
        assert!(find_expire(&installed("DISCORD")).is_some(), "hidden timer");
    }

    /// Loads the installed engine, without starting it, and runs its own functions on a video
    /// that is made up. `MEDIA_CORE` as above.
    #[test]
    #[ignore = "needs an installed Discord Phoenix"]
    fn a_resized_video_continues_with_the_installed_engine() {
        use std::os::fd::IntoRawFd;
        let _alone = alone();
        let path = CString::new(std::env::var("MEDIA_CORE").unwrap()).unwrap();
        // SAFETY: loads a library.
        let library = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        assert!(!library.is_null());
        let core = scan::media_core().unwrap();
        let (code, (next, close)) = core
            .code
            .iter()
            .find_map(|c| Some((c.as_ptr(), find_dump(c)?)))
            .unwrap();
        // SAFETY: as in `hook_next_picture`.
        let target = unsafe {
            code.wrapping_add(next)
                .cast::<*mut c_void>()
                .read_unaligned()
        };
        NEXT_PICTURE.original.store(target, Ordering::Release);
        let close = code.wrapping_add(close).cast_mut().cast();
        DROP_WRITER.store(close, Ordering::Release);

        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("stream-1-user-200000000000000002-video-3.y4m");
        let fd = File::create(&path).unwrap().into_raw_fd();
        let text = path.to_str().unwrap();
        // An empty queue of pictures: head and tail are equal.
        let queue = [0u64; 0x30];
        // SAFETY: all zeros is valid for numbers and pointers.
        let mut video: DumpedVideo = unsafe { std::mem::zeroed() };
        video.sink[3] = queue.as_ptr() as usize;
        (video.path, video.path_len) = (text.as_ptr(), text.len());
        // An empty buffer, and the descriptor in the upper half of the last word.
        video.writer = [0, 1, 0, (fd as usize) << 32];
        (video.written, video.max_frames, video.size_known) = (10, 1_000, 1);
        let mut out = [0u64; 0x40];
        let mut poll = |video: &mut DumpedVideo| {
            // SAFETY: the sink of a video, as the engine passes it, and room for a picture.
            unsafe {
                let sink = (&raw mut *video).byte_add(SINK).cast();
                next_picture(out.as_mut_ptr().cast(), sink);
            }
            assert_eq!(out[0] as i32, -1, "there is no picture");
        };
        want_video(vec![(true, "200000000000000002".into())]);
        poll(&mut video);
        video.dropped = 1;
        poll(&mut video);
        assert_eq!((video.writer[0], video.size_known), (NO_WRITER, 0));
        // SAFETY: asks about a number.
        let closed = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert_eq!(closed, -1, "the engine's function closed the file");
        assert!(!path.exists());
        want_video(Vec::new());
    }

    #[test]
    #[ignore = "depends on this machine's GPU"]
    fn prints_decoders() {
        println!("NVDEC {}, VAAPI {:?}", has_nvdec(), vaapi_decoders());
    }
}
