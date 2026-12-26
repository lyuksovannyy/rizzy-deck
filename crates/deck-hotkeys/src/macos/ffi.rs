//! The C functions of macOS that are used here. No crate has the Carbon ones, and the rest is not
//! worth a dependency.

#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::{c_char, c_long, c_void};

pub type CFTypeRef = *const c_void;
pub type CFRunLoopRef = *mut c_void;
pub type CFRunLoopSourceRef = *mut c_void;
pub type CFMachPortRef = *mut c_void;
pub type CGEventRef = *mut c_void;
pub type OSStatus = i32;
pub type EventRef = *mut c_void;
pub type EventTargetRef = *mut c_void;
pub type EventHandlerRef = *mut c_void;
pub type EventHandlerCallRef = *mut c_void;
pub type EventHotKeyRef = *mut c_void;

/// Four letters as Carbon writes them.
pub const fn code(text: [u8; 4]) -> u32 {
    u32::from_be_bytes(text)
}

pub const noErr: OSStatus = 0;
pub const eventNotHandledErr: OSStatus = -9874;
pub const eventHotKeyExistsErr: OSStatus = -9878;
pub const kEventClassKeyboard: u32 = code(*b"keyb");
pub const kEventHotKeyPressed: u32 = 5;
pub const kEventHotKeyReleased: u32 = 6;
pub const kEventParamDirectObject: u32 = code(*b"----");
pub const typeEventHotKeyID: u32 = code(*b"hkid");
pub const cmdKey: u32 = 0x100;
pub const shiftKey: u32 = 0x200;
pub const optionKey: u32 = 0x800;
pub const controlKey: u32 = 0x1000;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EventHotKeyID {
    pub signature: u32,
    pub id: u32,
}

#[repr(C)]
pub struct EventTypeSpec {
    pub event_class: u32,
    pub event_kind: u32,
}

pub type EventHandlerProc =
    unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    pub fn GetApplicationEventTarget() -> EventTargetRef;
    pub fn InstallEventHandler(
        target: EventTargetRef,
        handler: EventHandlerProc,
        type_count: usize,
        types: *const EventTypeSpec,
        context: *mut c_void,
        installed: *mut EventHandlerRef,
    ) -> OSStatus;
    pub fn RemoveEventHandler(handler: EventHandlerRef) -> OSStatus;
    pub fn GetEventKind(event: EventRef) -> u32;
    pub fn GetEventParameter(
        event: EventRef,
        name: u32,
        wanted_type: u32,
        actual_type: *mut u32,
        size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> OSStatus;
    pub fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyID,
        target: EventTargetRef,
        options: u32,
        registered: *mut EventHotKeyRef,
    ) -> OSStatus;
    pub fn UnregisterEventHotKey(hotkey: EventHotKeyRef) -> OSStatus;
}

pub type CGEventTapCallBack =
    unsafe extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef;

pub const kCGSessionEventTap: u32 = 1;
pub const kCGHeadInsertEventTap: u32 = 0;
/// May change and swallow events.
pub const kCGEventTapOptionDefault: u32 = 0;
pub const kCGEventTapOptionListenOnly: u32 = 1;

pub const kCGEventLeftMouseDown: u32 = 1;
pub const kCGEventLeftMouseUp: u32 = 2;
pub const kCGEventRightMouseDown: u32 = 3;
pub const kCGEventRightMouseUp: u32 = 4;
pub const kCGEventKeyDown: u32 = 10;
pub const kCGEventKeyUp: u32 = 11;
pub const kCGEventFlagsChanged: u32 = 12;
/// Media keys, among other things.
pub const NX_SYSDEFINED: u32 = 14;
pub const kCGEventOtherMouseDown: u32 = 25;
pub const kCGEventOtherMouseUp: u32 = 26;
pub const kCGEventTapDisabledByTimeout: u32 = 0xffff_fffe;
pub const kCGEventTapDisabledByUserInput: u32 = 0xffff_ffff;

pub const kCGMouseEventButtonNumber: u32 = 3;
pub const kCGKeyboardEventAutorepeat: u32 = 8;
pub const kCGKeyboardEventKeycode: u32 = 9;
pub const kCGEventSourceUserData: u32 = 42;
pub const kCGEventSourceStateHIDSystemState: i32 = 1;

pub const kCGEventFlagMaskShift: u64 = 0x2_0000;
pub const kCGEventFlagMaskControl: u64 = 0x4_0000;
pub const kCGEventFlagMaskAlternate: u64 = 0x8_0000;
pub const kCGEventFlagMaskCommand: u64 = 0x10_0000;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub fn AXIsProcessTrusted() -> u8;
    pub fn CGPreflightListenEventAccess() -> bool;
    pub fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    pub fn CGRequestListenEventAccess() -> bool;
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events: u64,
        callback: CGEventTapCallBack,
        context: *mut c_void,
    ) -> CFMachPortRef;
    pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    pub fn CGEventGetFlags(event: CGEventRef) -> u64;
    pub fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
}

#[repr(C)]
pub struct CFRunLoopSourceContext {
    pub version: c_long,
    pub info: *mut c_void,
    pub retain: *const c_void,
    pub release: *const c_void,
    pub copy_description: *const c_void,
    pub equal: *const c_void,
    pub hash: *const c_void,
    pub schedule: *const c_void,
    pub cancel: *const c_void,
    pub perform: unsafe extern "C" fn(*mut c_void),
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFRunLoopDefaultMode: CFTypeRef;
    pub static kCFRunLoopCommonModes: CFTypeRef;
    pub fn CFRelease(object: CFTypeRef);
    pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    pub fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, after_one: u8) -> i32;
    pub fn CFRunLoopWakeUp(run_loop: CFRunLoopRef);
    pub fn CFRunLoopAddSource(run_loop: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFTypeRef);
    pub fn CFRunLoopSourceCreate(
        allocator: CFTypeRef,
        order: c_long,
        context: *mut CFRunLoopSourceContext,
    ) -> CFRunLoopSourceRef;
    pub fn CFRunLoopSourceSignal(source: CFRunLoopSourceRef);
    pub fn CFRunLoopSourceInvalidate(source: CFRunLoopSourceRef);
    pub fn CFMachPortCreateRunLoopSource(
        allocator: CFTypeRef,
        port: CFMachPortRef,
        order: c_long,
    ) -> CFRunLoopSourceRef;
    pub fn CFMachPortInvalidate(port: CFMachPortRef);
}

#[repr(C)]
pub struct DispatchQueue {
    _opaque: [u8; 0],
}

// In libSystem, which everything is linked to.
unsafe extern "C" {
    /// The main queue.
    pub static _dispatch_main_q: DispatchQueue;
    pub fn dispatch_async_f(
        queue: *const DispatchQueue,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
    pub fn pthread_main_np() -> i32;
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    pub fn objc_getClass(name: *const c_char) -> *mut c_void;
    pub fn sel_registerName(name: *const c_char) -> *mut c_void;
    /// To be cast to the signature of the method.
    pub fn objc_msgSend();
    pub fn objc_autoreleasePoolPush() -> *mut c_void;
    pub fn objc_autoreleasePoolPop(pool: *mut c_void);
}
