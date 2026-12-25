//! Sunbird's C interface for native plugins, version 1, as in `crates/runtime/src/native.rs` of
//! `sunbird-tools/sunbird`.

use std::ffi::c_void;

pub const VERSION: u32 = 1;

/// Takes the answer of a function. The bytes are only valid during the call.
pub type Reply = unsafe extern "C" fn(slot: *mut c_void, bytes: *const u8, len: usize);

/// What Sunbird passes to the entry points. The real struct is longer; newer fields only follow,
/// and nothing here needs them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    pub version: u32,
    context: usize,
    log: unsafe extern "C" fn(context: usize, level: u32, text: *const u8, len: usize),
    hook: unsafe extern "C" fn(
        context: usize,
        target: *mut c_void,
        detour: *mut c_void,
        original: *mut *mut c_void,
    ) -> i32,
    unhook: unsafe extern "C" fn(context: usize, target: *mut c_void) -> i32,
    query: unsafe extern "C" fn(
        context: usize,
        what: *const u8,
        len: usize,
        reply: Reply,
        slot: *mut c_void,
    ) -> i32,
}

impl Api {
    /// `level`: 0 error, 1 warning, 2 info, 3 debug.
    pub fn log(&self, level: u32, text: &str) {
        // SAFETY: the pointer and the length describe `text`, which Sunbird copies.
        unsafe { (self.log)(self.context, level, text.as_ptr(), text.len()) };
    }

    /// Redirects `target` to `detour` and stores what continues the original in `original`
    /// before the first call can arrive. Undone by Sunbird when the plugin is unloaded.
    ///
    /// # Safety
    /// `target` must be the start of a function with the signature of `detour`, and `original`
    /// must be valid for writes for as long as the hook exists.
    #[cfg_attr(
        not(all(target_os = "linux", target_arch = "x86_64")),
        allow(dead_code)
    )]
    pub unsafe fn hook(
        &self,
        target: *mut c_void,
        detour: *mut c_void,
        original: *mut *mut c_void,
    ) -> i32 {
        // SAFETY: as the caller promises.
        unsafe { (self.hook)(self.context, target, detour, original) }
    }

    pub fn query(&self, what: &str) -> Option<String> {
        unsafe extern "C" fn store(slot: *mut c_void, bytes: *const u8, len: usize) {
            if slot.is_null() || bytes.is_null() {
                return;
            }
            // SAFETY: `slot` is the `result` below, which outlives the query, and the bytes are
            // valid during this call.
            unsafe {
                let bytes = std::slice::from_raw_parts(bytes, len);
                *slot.cast::<Option<String>>() = Some(String::from_utf8_lossy(bytes).into_owned());
            }
        }
        let mut result: Option<String> = None;
        // SAFETY: Sunbird calls `store` with the slot at most during this call.
        let status = unsafe {
            (self.query)(
                self.context,
                what.as_ptr(),
                what.len(),
                store,
                (&raw mut result).cast(),
            )
        };
        if status == 0 { result } else { None }
    }

    /// A table whose functions do nothing, except that `query` answers with `home`.
    #[cfg(test)]
    pub fn fake(home: &'static str) -> Self {
        unsafe extern "C" fn log(_: usize, _: u32, _: *const u8, _: usize) {}
        unsafe extern "C" fn hook(
            _: usize,
            _: *mut c_void,
            _: *mut c_void,
            _: *mut *mut c_void,
        ) -> i32 {
            -1
        }
        unsafe extern "C" fn unhook(_: usize, _: *mut c_void) -> i32 {
            -1
        }
        unsafe extern "C" fn query(
            context: usize,
            _: *const u8,
            _: usize,
            reply: Reply,
            slot: *mut c_void,
        ) -> i32 {
            // SAFETY: the context is the leaked string below.
            unsafe {
                let home = *(context as *const &'static str);
                reply(slot, home.as_ptr(), home.len());
            }
            0
        }
        Self {
            version: VERSION,
            context: std::ptr::from_ref(Box::leak(Box::new(home))) as usize,
            log,
            hook,
            unhook,
            query,
        }
    }
}
