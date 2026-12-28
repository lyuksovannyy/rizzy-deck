//! A capture without devices, for tests and for trying a menu out.

use super::{
    CaptureError, CaptureReport, LostReason, PointerCapture, PointerEvent, SkippedDevice,
    TimedEvent,
};
use crate::capture::CaptureLevel;
use deck_core::flume::{self, Receiver, Sender};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Default)]
struct State {
    is_captured: bool,
    begun: usize,
    ended: usize,
    fail: Option<CaptureError>,
    level: Option<CaptureLevel>,
    delay: Duration,
    end_delay: Duration,
}

/// Pretends to capture. Made together with the [`FakePointer`] that moves it.
#[derive(Debug)]
pub struct FakeCapture {
    state: Arc<Mutex<State>>,
    events: Receiver<TimedEvent>,
}

/// The other end of a [`FakeCapture`]: the user's hand, and what the capture did.
#[derive(Debug, Clone)]
pub struct FakePointer {
    state: Arc<Mutex<State>>,
    events: Sender<TimedEvent>,
}

impl FakeCapture {
    /// A capture and its pointer.
    pub fn new() -> (Self, FakePointer) {
        let (sender, events) = flume::unbounded();
        let state = Arc::default();
        let pointer = FakePointer {
            state: Arc::clone(&state),
            events: sender,
        };
        (Self { state, events }, pointer)
    }
}

impl PointerCapture for FakeCapture {
    fn begin(&mut self) -> Result<CaptureReport, CaptureError> {
        let mut state = self.state.lock();
        if let Some(error) = &state.fail {
            return Err(error.clone());
        }
        state.is_captured = true;
        state.begun += 1;
        self.events.drain();
        // The first mouse is taken and moves, while the others take their time.
        let (delay, level) = (state.delay, state.level);
        drop(state);
        std::thread::sleep(delay);
        Ok(CaptureReport {
            level: level.unwrap_or(CaptureLevel::Exclusive),
            devices: vec!["Fake mouse".to_owned()],
            skipped: Vec::<SkippedDevice>::new(),
            note: None,
        })
    }

    fn events(&self) -> Receiver<TimedEvent> {
        self.events.clone()
    }

    fn end(&mut self) {
        let state = self.state.lock();
        if !state.is_captured {
            return;
        }
        let delay = state.end_delay;
        drop(state);
        // Until then nobody else has the mouse.
        std::thread::sleep(delay);
        let mut state = self.state.lock();
        // It may have been lost meanwhile.
        if std::mem::take(&mut state.is_captured) {
            state.ended += 1;
        }
    }
}

impl Drop for FakeCapture {
    fn drop(&mut self) {
        self.end();
    }
}

impl FakePointer {
    /// Sends an event, if the pointer is captured. Returns whether it is.
    pub fn send(&self, event: PointerEvent) -> bool {
        let is_captured = self.is_captured();
        is_captured && self.events.send(event.now()).is_ok()
    }

    /// Takes the capture away, as a watchdog does.
    pub fn lose(&self, reason: LostReason) {
        self.state.lock().is_captured = false;
        let _ = self.events.send(PointerEvent::Lost(reason).now());
    }

    /// Whether other programs are without the pointer now.
    pub fn is_captured(&self) -> bool {
        self.state.lock().is_captured
    }

    /// How often a capture began and ended.
    pub fn counts(&self) -> (usize, usize) {
        let state = self.state.lock();
        (state.begun, state.ended)
    }

    /// Makes the next captures fail, or work again.
    pub fn fail_with(&self, error: Option<CaptureError>) {
        self.state.lock().fail = error;
    }

    /// Makes the next captures take this long to begin.
    pub fn delay(&self, delay: Duration) {
        self.state.lock().delay = delay;
    }

    /// Makes the captures take this long to end, as the kernel does with several mice.
    pub fn end_delay(&self, delay: Duration) {
        self.state.lock().end_delay = delay;
    }

    /// Makes the next captures report this level.
    pub fn set_level(&self, level: CaptureLevel) {
        self.state.lock().level = Some(level);
    }
}
