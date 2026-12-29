//! The lock screen of macOS: a notification that goes to every program. It is not documented, but many programs rely
//! on it. It arrives on the main thread, whose loop is the one of the application. Not run on this OS yet.

use super::{LockWatch, OnLock};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSDistributedNotificationCenter, NSNotification, ns_string};
use std::ptr::NonNull;

struct Watch(Retained<ProtocolObject<dyn NSObjectProtocol>>);

// SAFETY: it is only kept, to be handed back to the center, which any thread may use.
unsafe impl Send for Watch {}

impl LockWatch for Watch {
    fn source(&self) -> &str {
        "the notification of macOS"
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let center = NSDistributedNotificationCenter::defaultCenter();
        // SAFETY: it is what the center gave for this observer.
        unsafe { center.removeObserver(self.0.as_ref()) };
    }
}

pub(super) fn open(on_lock: OnLock) -> Box<dyn LockWatch> {
    let block = RcBlock::new(move |_: NonNull<NSNotification>| on_lock());
    let name = ns_string!("com.apple.screenIsLocked");
    let center = NSDistributedNotificationCenter::defaultCenter();
    // SAFETY: the block may be called on any thread, as what it owns is Send and Sync.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
    };
    Box::new(Watch(observer))
}
