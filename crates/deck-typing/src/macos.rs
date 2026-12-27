//! The C functions of macOS that are used here, and a thread with a run loop. Not run on this OS yet.
//!
//! No crate has all of them, and the rest is not worth a dependency.

#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::{CStr, c_char, c_long, c_void};
use std::ptr::{null, null_mut};

pub(crate) type CFTypeRef = *const c_void;
pub(crate) type CFRunLoopRef = *mut c_void;
pub(crate) type CFRunLoopSourceRef = *mut c_void;
pub(crate) type CFMachPortRef = *mut c_void;
pub(crate) type CGEventRef = *mut c_void;

pub(crate) type CGEventTapCallBack =
    unsafe extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef;

pub(crate) const kCGSessionEventTap: u32 = 1;
pub(crate) const kCGTailAppendEventTap: u32 = 1;
/// Such a tap cannot change, delay or keep an event.
pub(crate) const kCGEventTapOptionListenOnly: u32 = 1;
pub(crate) const kCGEventTapDisabledByTimeout: u32 = 0xffff_fffe;
pub(crate) const kCGEventTapDisabledByUserInput: u32 = 0xffff_ffff;

pub(crate) const kCGMouseEventButtonNumber: u32 = 3;
pub(crate) const kCGKeyboardEventAutorepeat: u32 = 8;
pub(crate) const kCGKeyboardEventKeycode: u32 = 9;
pub(crate) const kCGEventSourceUnixProcessID: u32 = 41;
pub(crate) const kCGEventSourceUserData: u32 = 42;
pub(crate) const kCGEventSourceStateHIDSystemState: i32 = 1;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub(crate) fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events: u64,
        callback: CGEventTapCallBack,
        context: *mut c_void,
    ) -> CFMachPortRef;
    pub(crate) fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    pub(crate) fn CGEventGetFlags(event: CGEventRef) -> u64;
    pub(crate) fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    pub(crate) fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    pub(crate) fn CGEventSourceFlagsState(state: i32) -> u64;
    pub(crate) fn CGSessionCopyCurrentDictionary() -> CFTypeRef;
    pub(crate) fn AXUIElementCreateSystemWide() -> CFTypeRef;
    pub(crate) fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    pub(crate) fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    pub(crate) fn IsSecureEventInputEnabled() -> u8;
}

pub(crate) type IOServiceInterestCallback =
    unsafe extern "C" fn(*mut c_void, u32, u32, *mut c_void);

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    pub(crate) fn IORegisterForSystemPower(
        context: *mut c_void,
        port: *mut *mut c_void,
        callback: IOServiceInterestCallback,
        notifier: *mut u32,
    ) -> u32;
    pub(crate) fn IODeregisterForSystemPower(notifier: *mut u32) -> i32;
    pub(crate) fn IOAllowPowerChange(root: u32, notification: isize) -> i32;
    pub(crate) fn IOServiceClose(connection: u32) -> i32;
    pub(crate) fn IONotificationPortGetRunLoopSource(port: *mut c_void) -> CFRunLoopSourceRef;
    pub(crate) fn IONotificationPortDestroy(port: *mut c_void);
}

#[repr(C)]
struct CFRunLoopSourceContext {
    version: c_long,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
    hash: *const c_void,
    schedule: *const c_void,
    cancel: *const c_void,
    perform: unsafe extern "C" fn(*mut c_void),
}

const kCFStringEncodingUTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: CFTypeRef;
    static kCFRunLoopCommonModes: CFTypeRef;
    pub(crate) fn CFRelease(object: CFTypeRef);
    fn CFEqual(one: CFTypeRef, other: CFTypeRef) -> u8;
    fn CFStringCreateWithCString(
        allocator: CFTypeRef,
        text: *const c_char,
        encoding: u32,
    ) -> CFTypeRef;
    fn CFDictionaryGetValue(dictionary: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(object: CFTypeRef) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(value: CFTypeRef) -> u8;
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, after_one: u8) -> i32;
    fn CFRunLoopWakeUp(run_loop: CFRunLoopRef);
    fn CFRunLoopAddSource(run_loop: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFTypeRef);
    fn CFRunLoopSourceCreate(
        allocator: CFTypeRef,
        order: c_long,
        context: *mut CFRunLoopSourceContext,
    ) -> CFRunLoopSourceRef;
    fn CFRunLoopSourceSignal(source: CFRunLoopSourceRef);
    pub(crate) fn CFRunLoopSourceInvalidate(source: CFRunLoopSourceRef);
    pub(crate) fn CFMachPortCreateRunLoopSource(
        allocator: CFTypeRef,
        port: CFMachPortRef,
        order: c_long,
    ) -> CFRunLoopSourceRef;
    pub(crate) fn CFMachPortInvalidate(port: CFMachPortRef);
}

/// An object that is released when this is dropped.
pub(crate) struct Owned(CFTypeRef);

impl Owned {
    /// # Safety
    ///
    /// `object` is null, or an object that the caller owns and gives up here.
    pub(crate) unsafe fn new(object: CFTypeRef) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }

    pub(crate) fn text(text: &CStr) -> Option<Self> {
        // SAFETY: the text ends with a zero, and the result is ours.
        unsafe {
            let text = CFStringCreateWithCString(null(), text.as_ptr(), kCFStringEncodingUTF8);
            Self::new(text)
        }
    }

    pub(crate) fn get(&self) -> CFTypeRef {
        self.0
    }

    pub(crate) fn is(&self, other: &Self) -> bool {
        // SAFETY: both are valid objects.
        unsafe { CFEqual(self.0, other.0) != 0 }
    }

    /// The truth value that a dictionary has under this name.
    ///
    /// # Safety
    ///
    /// `self` has to be a dictionary with text as keys.
    pub(crate) unsafe fn flag(&self, name: &CStr) -> Option<bool> {
        let name = Self::text(name)?;
        // SAFETY: up to the caller. The value belongs to the dictionary, and its type is checked.
        unsafe {
            let value = CFDictionaryGetValue(self.0, name.0);
            let is_flag = !value.is_null() && CFGetTypeID(value) == CFBooleanGetTypeID();
            is_flag.then(|| CFBooleanGetValue(value) != 0)
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: ours, and released once.
        unsafe { CFRelease(self.0) };
    }
}

/// Wakes the run loop of a thread. It has to be gone, or not used any more, when the thread ends.
#[derive(Clone, Copy)]
pub(crate) struct Alarm {
    run_loop: CFRunLoopRef,
    source: CFRunLoopSourceRef,
}

// SAFETY: the two functions used on them from other threads are documented as safe for that.
unsafe impl Send for Alarm {}

impl Alarm {
    /// Ends the wait in [`RunLoop::wait`].
    ///
    /// # Safety
    ///
    /// The [`RunLoop`] it came from must still exist.
    pub(crate) unsafe fn ring(self) {
        // SAFETY: up to the caller.
        unsafe {
            CFRunLoopSourceSignal(self.source);
            CFRunLoopWakeUp(self.run_loop);
        }
    }
}

/// The run loop of this thread, with a source that others can signal.
pub(crate) struct RunLoop(Alarm);

impl RunLoop {
    pub(crate) fn new() -> Option<Self> {
        /// The source only has to end the wait.
        unsafe extern "C" fn nothing(_: *mut c_void) {}
        let mut context = CFRunLoopSourceContext {
            version: 0,
            info: null_mut(),
            retain: null(),
            release: null(),
            copy_description: null(),
            equal: null(),
            hash: null(),
            schedule: null(),
            cancel: null(),
            perform: nothing,
        };
        // SAFETY: the context is copied, and the source belongs to the result.
        unsafe {
            let source = CFRunLoopSourceCreate(null(), 0, &raw mut context);
            if source.is_null() {
                return None;
            }
            let run_loop = CFRunLoopGetCurrent();
            CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
            Some(Self(Alarm { run_loop, source }))
        }
    }

    pub(crate) fn alarm(&self) -> Alarm {
        self.0
    }

    /// # Safety
    ///
    /// The source has to be valid, and invalidated before it is released.
    pub(crate) unsafe fn add(&self, source: CFRunLoopSourceRef) {
        // SAFETY: up to the caller.
        unsafe { CFRunLoopAddSource(self.0.run_loop, source, kCFRunLoopCommonModes) };
    }

    /// Lets the sources do their work, until one did or for so many seconds. Has to be called on the
    /// thread that made it.
    pub(crate) fn wait(&self, seconds: f64) {
        // SAFETY: runs the run loop of this thread and the callbacks in it.
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 1) };
    }
}

impl Drop for RunLoop {
    fn drop(&mut self) {
        // SAFETY: created in `new` and released once.
        unsafe {
            CFRunLoopSourceInvalidate(self.0.source);
            CFRelease(self.0.source);
        }
    }
}
