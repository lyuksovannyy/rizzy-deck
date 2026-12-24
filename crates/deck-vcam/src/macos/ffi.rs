//! The few functions of Core Media IO, Core Media, Core Video and Core Foundation that are needed,
//! from Apple's headers.

#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::{c_char, c_void};

pub(super) type CFTypeRef = *const c_void;
/// `CMSimpleQueueRef` and `CVPixelBufferRef`, which are not constant in C.
pub(super) type MutRef = *mut c_void;
pub(super) type OSStatus = i32;
pub(super) type ObjectId = u32;

/// `CMIOObjectPropertyAddress`.
#[repr(C)]
pub(super) struct PropertyAddress {
    pub selector: u32,
    pub scope: u32,
    pub element: u32,
}

/// `CMTime`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Time {
    pub value: i64,
    pub timescale: i32,
    pub flags: u32,
    pub epoch: i64,
}

/// `CMSampleTimingInfo`.
#[repr(C)]
pub(super) struct SampleTiming {
    pub duration: Time,
    pub presentation: Time,
    pub decode: Time,
}

/// A structure that only its address matters of.
#[repr(C)]
pub(super) struct Opaque([u8; 0]);

pub(super) const kCMIOObjectSystemObject: ObjectId = 1;
pub(super) const kCMIOHardwarePropertyDevices: u32 = u32::from_be_bytes(*b"dev#");
pub(super) const kCMIODevicePropertyDeviceUID: u32 = u32::from_be_bytes(*b"uid ");
pub(super) const kCMIODevicePropertyStreams: u32 = u32::from_be_bytes(*b"stm#");
pub(super) const kCMIODevicePropertyDeviceIsAlive: u32 = u32::from_be_bytes(*b"livn");
pub(super) const kCMIOObjectPropertyScopeGlobal: u32 = u32::from_be_bytes(*b"glob");
pub(super) const kCMIOObjectPropertyElementMain: u32 = 0;
pub(super) const kCMTimeFlags_Valid: u32 = 1;
pub(super) const kCMSimpleQueueError_QueueIsFull: OSStatus = -12773;
pub(super) const kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange: u32 =
    u32::from_be_bytes(*b"420v");
pub(super) const kCVAttachmentMode_ShouldPropagate: u32 = 1;
pub(super) const kCFStringEncodingUTF8: u32 = 0x0800_0100;
pub(super) const kCFNumberSInt32Type: isize = 3;

#[link(name = "CoreMediaIO", kind = "framework")]
unsafe extern "C" {
    pub fn CMIOObjectGetPropertyDataSize(
        object: ObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> OSStatus;
    pub fn CMIOObjectGetPropertyData(
        object: ObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        used: *mut u32,
        data: *mut c_void,
    ) -> OSStatus;
    pub fn CMIOStreamCopyBufferQueue(
        stream: ObjectId,
        altered: extern "C" fn(ObjectId, *mut c_void, *mut c_void),
        context: *mut c_void,
        queue: *mut MutRef,
    ) -> OSStatus;
    pub fn CMIODeviceStartStream(device: ObjectId, stream: ObjectId) -> OSStatus;
    pub fn CMIODeviceStopStream(device: ObjectId, stream: ObjectId) -> OSStatus;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    pub fn CMClockGetHostTimeClock() -> CFTypeRef;
    pub fn CMClockGetTime(clock: CFTypeRef) -> Time;
    pub fn CMVideoFormatDescriptionCreateForImageBuffer(
        allocator: CFTypeRef,
        image: MutRef,
        description: *mut CFTypeRef,
    ) -> OSStatus;
    pub fn CMSampleBufferCreateForImageBuffer(
        allocator: CFTypeRef,
        image: MutRef,
        ready: u8,
        make_ready: *const c_void,
        context: *mut c_void,
        description: CFTypeRef,
        timing: *const SampleTiming,
        sample: *mut CFTypeRef,
    ) -> OSStatus;
    pub fn CMSimpleQueueEnqueue(queue: MutRef, element: *const c_void) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    pub static kCVPixelBufferPixelFormatTypeKey: CFTypeRef;
    pub static kCVPixelBufferWidthKey: CFTypeRef;
    pub static kCVPixelBufferHeightKey: CFTypeRef;
    pub static kCVPixelBufferIOSurfacePropertiesKey: CFTypeRef;
    pub static kCVImageBufferYCbCrMatrixKey: CFTypeRef;
    pub static kCVImageBufferYCbCrMatrix_ITU_R_709_2: CFTypeRef;
    pub static kCVImageBufferColorPrimariesKey: CFTypeRef;
    pub static kCVImageBufferColorPrimaries_ITU_R_709_2: CFTypeRef;
    pub static kCVImageBufferTransferFunctionKey: CFTypeRef;
    pub static kCVImageBufferTransferFunction_ITU_R_709_2: CFTypeRef;

    pub fn CVPixelBufferPoolCreate(
        allocator: CFTypeRef,
        pool_attributes: CFTypeRef,
        buffer_attributes: CFTypeRef,
        pool: *mut MutRef,
    ) -> i32;
    pub fn CVPixelBufferPoolCreatePixelBuffer(
        allocator: CFTypeRef,
        pool: MutRef,
        buffer: *mut MutRef,
    ) -> i32;
    pub fn CVBufferSetAttachment(buffer: MutRef, key: CFTypeRef, value: CFTypeRef, mode: u32);
    pub fn CVPixelBufferLockBaseAddress(buffer: MutRef, flags: u64) -> i32;
    pub fn CVPixelBufferUnlockBaseAddress(buffer: MutRef, flags: u64) -> i32;
    pub fn CVPixelBufferGetBaseAddressOfPlane(buffer: MutRef, plane: usize) -> *mut c_void;
    pub fn CVPixelBufferGetBytesPerRowOfPlane(buffer: MutRef, plane: usize) -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFTypeDictionaryKeyCallBacks: Opaque;
    pub static kCFTypeDictionaryValueCallBacks: Opaque;

    pub fn CFRelease(object: CFTypeRef);
    pub fn CFStringGetCString(
        string: CFTypeRef,
        buffer: *mut c_char,
        size: isize,
        encoding: u32,
    ) -> u8;
    pub fn CFNumberCreate(allocator: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
    pub fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> CFTypeRef;
}
