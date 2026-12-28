//! Linux: grabs the mice with `EVIOCGRAB`.
//!
//! A grab works below the display server, so it is the same on X11, on every Wayland desktop, and
//! for a game that has locked the pointer: the desktop and everything on it get nothing from the
//! mouse, and this process gets all of it. It needs read and write access to `/dev/input/event*`,
//! which members of the `input` group have.
//!
//! # Only while a menu is open, or always
//!
//! [`WhileOpen`](CaptureMode::WhileOpen) opens and grabs the mice when a menu opens, and lets go of
//! them when it closes. The rest of the time this process is not involved at all: no latency, and
//! a bug, a hang or a debugger cannot touch the mouse. The price is a gap of a few milliseconds
//! between the shortcut and the grab, in which the application underneath still gets motion. A
//! virtual mouse is not needed, as nothing has to pass through: what the menu does not get, the
//! desktop gets from the mouse itself.
//!
//! [`Passthrough`](CaptureMode::Passthrough) grabs the mice for good and mirrors each to a uinput
//! device named "Rizzy Deck Pointer (...)" with the same buttons, axes and ids. A menu then opens
//! without a gap, as the events only have to stop being passed on. But every motion takes a detour
//! through this process, all day, desktops keep settings such as the pointer speed by device name
//! and so forget them, and if this process hangs, the mouse stops until the guard notices.
//!
//! The default is `WhileOpen`: a few pixels of camera motion are a smaller fault than a frozen
//! mouse. In `Passthrough`, a mouse whose mirror cannot be made or is not ready is grabbed as in
//! `WhileOpen`.
//!
//! # Buttons
//!
//! A button that is down when the menu opens belongs to the application underneath, which must
//! learn that it goes up, or it would be stuck. With a mirror that is one event. Without one, the
//! mouse is let go for a moment, and a press and a release are written to it. Whoever thinks that
//! the button is down ignores the press. In that moment, some milliseconds, motion gets through.
//!
//! Whoever thinks that it is *up* would see a click that nobody made. So the pair is only written
//! for a button that the desktop has surely seen going down and not up. To know that, every mouse is
//! opened twice: once to grab it, and once as a witness that never does and so gets exactly what the
//! desktop gets. See [`desk`].
//!
//! A button that went down in the menu is the menu's: the application may see a lone release of
//! it, which display servers ignore, and on a mirror not even that. If it is still down when the menu
//! closes, the thread stays until it is up, without a grab, so that the next menu does not take it
//! for a button of the desktop. If that thread is gone, the button counts as doubtful: nothing is
//! written for it, and the mouse is not taken as long as it is down.
//!
//! # Giving them back
//!
//! The end of a grab, and the closing of a file, wait in the kernel until every processor has passed a
//! quiet moment (`synchronize_rcu`): 10 to 30 ms, and more on a busy computer. Ending a grab does so twice.
//! Many keyboards and receivers have a mouse of their own, so all of them are let go of at the same time,
//! and nothing that the user waits for is behind it.
//!
//! # What is grabbed
//!
//! Devices with a left button and relative motion. The others stay with the desktop, so the
//! overlay window sees them like any window ([`CaptureReport::skipped`]):
//!
//! - Keyboards, and devices that are a keyboard and a mouse in one: a menu must never lock out the
//!   keyboard, and the shortcut's release has to be seen by the hotkeys.
//! - Touchpads: a grab in the middle of a touch would leave the desktop with a finger that never
//!   lifts, and all that makes a touchpad usable is in the display server.
//! - Tablets, touchscreens and other absolute devices: they point at the window itself.
//!
//! Mice made by remappers (keyd, input-remapper) are grabbed like any other. The physical mouse
//! behind them belongs to the remapper and is skipped. The devices of deck-input are left alone,
//! so that macros go on.
//!
//! What a file turns out to be is checked again after it was opened, as a number in `/dev/input` can
//! go to another device in between. Any key that is not a button makes a keyboard, but for a few
//! that mice are known to have.
//!
//! # Mirrors
//!
//! A mirror has the buttons, the axes (relative and absolute), the switches and the ids of its mouse,
//! and passes events on in the same order and the same groups. Their times are new: the kernel stamps
//! them when they are written, some microseconds later.
//!
//! # Safety net
//!
//! The kernel ends a grab when the process ends. After a crash that takes until the core dump is
//! written, so the signals of a crash end the grabs first; see [`crash`]. `SIGKILL` needs nothing.
//!
//! Besides, a second thread, the guard, holds copies of the grabbed files. If the thread that reads
//! the mice panics or has not come around for a second, or a capture is half a second over its time,
//! the guard ends the grabs, removes the mirrors, which makes the kernel release their buttons, and
//! releases what the desktop still believes to be down. The reading thread throws away what it reads
//! after that. Nothing helps against the whole process being stopped, by a debugger or `SIGSTOP`,
//! while a grab is on; that is one more reason for the default.

use super::{
    CaptureError, CaptureOptions, CaptureReport, LostReason, PointerCapture, PointerEvent,
    TimedEvent,
};
use crate::settings::CaptureMode;
use deck_core::flume::{self, Receiver, Sender};
use guard::Guard;
use hardware::{Evdev, Hardware};
use rustix::event::{EventfdFlags, eventfd};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use worker::{Order, Worker};

mod crash;
mod desk;
mod device;
mod guard;
mod hardware;
mod mouse;
mod router;
#[cfg(test)]
mod tests;
mod together;
mod worker;

/// How the names of the virtual mice of [`CaptureMode::Passthrough`] start.
pub const MIRROR_NAME: &str = "Rizzy Deck Pointer";

/// How long the thread may take to grab the mice, before it counts as stuck.
const BEGIN_WITHIN: Duration = Duration::from_secs(2);
/// How long it may take to let go of them, before the guard does it.
const END_WITHIN: Duration = Duration::from_secs(1);
/// How often to look whether the thread that should answer is still there.
const LOOK_EVERY: Duration = Duration::from_millis(10);

/// Grabs the mice of the system.
///
/// With [`NO_INPUT_DEVICES_ENV`](deck_core::platform::NO_INPUT_DEVICES_ENV) set it refuses, and
/// opens, grabs and creates nothing.
pub struct LinuxCapture {
    options: CaptureOptions,
    hardware: Arc<dyn Hardware>,
    sender: Sender<TimedEvent>,
    events: Receiver<TimedEvent>,
    running: Option<Running>,
}

struct Running {
    orders: Sender<Order>,
    wake: Arc<OwnedFd>,
    guard: Arc<Guard>,
    thread: JoinHandle<()>,
}

impl Running {
    fn order(&self, order: Order) -> bool {
        let is_sent = self.orders.send(order).is_ok();
        // A full counter wakes the thread as well.
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
        is_sent
    }

    /// Gives an order and waits for the answer.
    fn ask<T>(&self, within: Duration, order: impl FnOnce(Sender<T>) -> Order) -> Answer<T> {
        let (reply, answer) = flume::bounded(1);
        if !self.order(order(reply)) {
            return Answer::Ended;
        }
        let deadline = Instant::now() + within;
        loop {
            // Seen before the look at the channel: an answer that was sent is there then.
            let has_ended = self.thread.is_finished();
            let next = (Instant::now() + LOOK_EVERY).min(deadline);
            match answer.recv_deadline(next) {
                Ok(answer) => return Answer::Is(answer),
                Err(flume::RecvTimeoutError::Disconnected) => return Answer::Ended,
                // An order that nobody took any more keeps its way to answer.
                Err(flume::RecvTimeoutError::Timeout) if has_ended => return Answer::Ended,
                Err(flume::RecvTimeoutError::Timeout) if next == deadline => return Answer::Late,
                Err(flume::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

enum Answer<T> {
    Is(T),
    /// The thread is over, or about to be.
    Ended,
    Late,
}

impl LinuxCapture {
    /// With [`CaptureMode::Passthrough`], the mirrors are made now.
    pub fn new(options: CaptureOptions) -> Self {
        Self::on(options, Arc::new(Evdev))
    }

    fn on(options: CaptureOptions, hardware: Arc<dyn Hardware>) -> Self {
        // Not bounded: a lost button would be worse than some memory, motion is merged, and no
        // capture lasts longer than a minute.
        let (sender, events) = flume::unbounded();
        let mut capture = Self {
            options,
            hardware,
            sender,
            events,
            running: None,
        };
        if options.mode == CaptureMode::Passthrough
            && let Err(error) = capture.start()
        {
            log::warn!("cannot mirror the mice: {error}");
        }
        capture
    }

    fn start(&mut self) -> Result<&Running, CaptureError> {
        self.hardware.check()?;
        let is_running = (self.running.as_ref()).is_some_and(|it| !it.thread.is_finished());
        if !is_running {
            self.running = None;
            let failed = |error: std::io::Error| CaptureError::System(error.to_string());
            let (orders, inbox) = flume::unbounded();
            let flags = EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK;
            let wake = Arc::new(eventfd(0, flags).map_err(|error| failed(error.into()))?);
            let guard = Guard::start().map_err(failed)?;
            let worker = Worker::new(
                self.options.mode,
                Arc::clone(&self.hardware),
                inbox,
                Arc::clone(&wake),
                Arc::clone(&guard),
                self.sender.clone(),
            );
            let thread = std::thread::Builder::new()
                .name("radial-pointer".to_owned())
                .spawn(move || worker.run())
                .map_err(failed)?;
            self.running = Some(Running {
                orders,
                wake,
                guard,
                thread,
            });
        }
        (self.running.as_ref()).ok_or_else(|| CaptureError::System("no thread".to_owned()))
    }

    /// The names of the virtual mice, for a settings page and for tests.
    pub fn mirrors(&self) -> Vec<String> {
        let Some(running) = &self.running else {
            return Vec::new();
        };
        match running.ask(END_WITHIN, Order::Mirrors) {
            Answer::Is(names) => names,
            Answer::Ended | Answer::Late => Vec::new(),
        }
    }
}

impl PointerCapture for LinuxCapture {
    fn begin(&mut self) -> Result<CaptureReport, CaptureError> {
        self.events.drain();
        let until = Instant::now() + self.options.hold();
        // A thread that is just ending takes no order any more; then a new one does.
        for _ in 0..2 {
            let running = self.start()?;
            match running.ask(BEGIN_WITHIN, |reply| Order::Hold { until, reply }) {
                Answer::Is(result) => {
                    if result.is_err() && self.options.mode != CaptureMode::Passthrough {
                        self.wait_for_end();
                    }
                    return result;
                }
                Answer::Ended => self.wait_for_end(),
                Answer::Late => {
                    running.guard.trip("grabbing took too long");
                    self.running = None;
                    return Err(CaptureError::System(
                        "the input devices do not answer".to_owned(),
                    ));
                }
            }
        }
        Err(CaptureError::System("its thread ended".to_owned()))
    }

    fn events(&self) -> Receiver<TimedEvent> {
        self.events.clone()
    }

    fn end(&mut self) {
        let Some(running) = &self.running else {
            return;
        };
        if matches!(running.ask(END_WITHIN, Order::Release), Answer::Late) {
            running.guard.trip("letting go took too long");
        }
        // Without mirrors the thread ends by itself, and nobody has to wait for that.
    }
}

impl LinuxCapture {
    /// Forgets a thread that is ending.
    fn wait_for_end(&mut self) {
        if let Some(running) = self.running.take() {
            drop(running.orders);
            let _ = running.thread.join();
        }
    }
}

impl Drop for LinuxCapture {
    fn drop(&mut self) {
        self.end();
        if let Some(running) = self.running.take() {
            running.order(Order::Stop);
            let (over, is_over) = flume::bounded::<()>(0);
            let guard = Arc::clone(&running.guard);
            let thread = running.thread;
            // A stuck thread must not stop the app from quitting with the mouse grabbed.
            let waiter = std::thread::Builder::new().spawn(move || {
                let _ = thread.join();
                drop(over);
            });
            if waiter.is_err()
                || is_over.recv_timeout(END_WITHIN) == Err(flume::RecvTimeoutError::Timeout)
            {
                guard.trip("ending took too long");
            }
        }
    }
}

/// Tells the menu that its capture is over.
fn lost(events: &Sender<TimedEvent>, reason: LostReason) {
    let _ = events.send(PointerEvent::Lost(reason).now());
}
