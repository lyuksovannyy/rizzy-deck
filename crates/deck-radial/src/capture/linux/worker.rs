//! The thread that reads the mice.

use super::device::Kind;
use super::guard::{Guard, watch_signals};
use super::hardware::Hardware;
use super::lost;
use super::mouse::Mouse;
use super::together::together;
use crate::capture::{
    CaptureError, CaptureLevel, CaptureReport, LostReason, SkippedDevice, TimedEvent, releases,
};
use crate::settings::CaptureMode;
use deck_core::flume::{Receiver, Sender};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::collections::BTreeMap;
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The thread comes around at least this often, for the guard and for `release_all`.
const AT_LEAST_EVERY: Duration = Duration::from_millis(200);
/// How long after a change in `/dev/input` to look again, for udev to set the permissions.
const LOOK_AGAIN: Duration = Duration::from_millis(150);

pub enum Order {
    /// A menu opens.
    Hold {
        until: Instant,
        reply: Sender<Result<CaptureReport, CaptureError>>,
    },
    /// The menu is over.
    Release(Sender<()>),
    /// Asks for the names of the mirrors that have taken over.
    Mirrors(Sender<Vec<String>>),
    Stop,
}

pub struct Worker {
    mode: CaptureMode,
    hardware: Arc<dyn Hardware>,
    orders: Receiver<Order>,
    wake: Arc<OwnedFd>,
    guard: Arc<Guard>,
    events: Sender<TimedEvent>,
    /// Tells of new devices.
    watch: Option<OwnedFd>,
    mice: Vec<Mouse>,
    /// Pointing devices that are not captured, with the reason.
    skipped: BTreeMap<PathBuf, SkippedDevice>,
    /// Whether one of those could not be opened for lack of access.
    is_denied: bool,
    /// Why there are no mirrors.
    note: Option<String>,
    /// While a menu is open.
    held_until: Option<Instant>,
    /// Whether there was a menu.
    has_held: bool,
    look_at: Option<Instant>,
    releases: u64,
    /// Events for the menu that are not sent yet.
    unsent: Vec<TimedEvent>,
}

impl Worker {
    pub fn new(
        mode: CaptureMode,
        hardware: Arc<dyn Hardware>,
        orders: Receiver<Order>,
        wake: Arc<OwnedFd>,
        guard: Arc<Guard>,
        events: Sender<TimedEvent>,
    ) -> Self {
        Self {
            mode,
            watch: (hardware.watch())
                .inspect_err(|error| log::warn!("cannot watch for new mice: {error}"))
                .ok(),
            hardware,
            orders,
            wake,
            guard,
            events,
            mice: Vec::new(),
            skipped: BTreeMap::new(),
            is_denied: false,
            note: None,
            held_until: None,
            has_held: false,
            look_at: None,
            releases: releases(),
            unsent: Vec::new(),
        }
    }

    fn is_mirroring(&self) -> bool {
        self.mode == CaptureMode::Passthrough
    }

    pub fn run(mut self) {
        watch_signals();
        self.look();
        loop {
            self.guard.beat();
            if self.guard.is_tripped() {
                return self.give_up(LostReason::Watchdog);
            }
            if releases() != self.releases {
                return self.give_up(LostReason::Released);
            }
            let now = Instant::now();
            if self.held_until.is_some_and(|until| until <= now) {
                log::warn!("a radial menu had the mouse for too long");
                self.release();
                lost(&self.events, LostReason::Watchdog);
            }
            if self.look_at.is_some_and(|at| at <= now) {
                self.look_at = None;
                self.look();
            }
            if self.is_mirroring() && self.held_until.is_none() {
                self.settle();
            }
            if self.is_done() {
                return;
            }
            if let Err(error) = self.wait() {
                log::error!("waiting for the mice failed: {error}");
                return self.give_up(LostReason::System);
            }
            // Orders last: the events are older.
            while let Ok(order) = self.orders.try_recv() {
                match order {
                    Order::Hold { until, reply } => {
                        let report = self.hold(until);
                        let is_over = report.is_err() && !self.is_mirroring();
                        // Taking several mice can take a while. What the first did in it goes out
                        // before the answer, so that whoever waits for that has it all.
                        for mouse in &mut self.mice {
                            // If it is gone, the next read says so again.
                            let _ = mouse.read(Some(&mut self.unsent));
                        }
                        self.send();
                        let _ = reply.send(report);
                        if is_over {
                            return;
                        }
                    }
                    Order::Release(reply) => {
                        self.release();
                        let _ = reply.send(());
                    }
                    Order::Mirrors(reply) => {
                        let mirrors = self.mice.iter().filter(|mouse| !mouse.is_waiting());
                        let names = mirrors.filter_map(|mouse| mouse.mirror_name());
                        let _ = reply.send(names.map(str::to_owned).collect());
                    }
                    Order::Stop => return,
                }
            }
            if self.orders.is_disconnected() {
                return;
            }
        }
    }

    /// Without mirrors, there is nothing to do after a menu, except to wait for buttons that went down
    /// in it: the next menu has to know that the desktop did not see them. That needs no grab.
    fn is_done(&mut self) -> bool {
        if self.is_mirroring() || !self.has_held || self.held_until.is_some() {
            return false;
        }
        !self.mice.iter().any(Mouse::has_hidden)
    }

    /// Lets go of everything and says why. The thread ends after it.
    fn give_up(&mut self, reason: LostReason) {
        if self.held_until.is_some() {
            self.release();
            lost(&self.events, reason);
        }
    }

    /// Waits for events, orders and devices, and reads them.
    fn wait(&mut self) -> io::Result<()> {
        let now = Instant::now();
        let until = [self.held_until, self.look_at].into_iter().flatten().min();
        let wait = until.map_or(AT_LEAST_EVERY, |until| {
            until.saturating_duration_since(now).min(AT_LEAST_EVERY)
        });
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: i64::from(wait.subsec_nanos()),
        };
        let ready: Vec<bool> = {
            let mut files = vec![PollFd::new(&*self.wake, PollFlags::IN)];
            files.extend(self.mice.iter().map(|it| PollFd::new(it, PollFlags::IN)));
            files.extend((self.watch.iter()).map(|it| PollFd::new(it, PollFlags::IN)));
            match poll(&mut files, Some(&timeout)) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => return Ok(()),
                Err(error) => return Err(error.into()),
            }
            files.iter().map(|it| !it.revents().is_empty()).collect()
        };
        if ready[0] {
            let _ = rustix::io::read(&*self.wake, &mut [0u8; 8]);
        }
        let is_menu = self.held_until.is_some();
        let mut gone = Vec::new();
        for (index, mouse) in self.mice.iter_mut().enumerate() {
            if ready[index + 1]
                && let Err(error) = mouse.read(is_menu.then_some(&mut self.unsent))
            {
                log::debug!("{:?} is gone: {error}", mouse.name);
                if is_menu {
                    mouse.unplug(&mut self.unsent);
                }
                gone.push(index);
            }
        }
        for index in gone.into_iter().rev() {
            self.mice.remove(index);
            // It may only have failed.
            self.look_at = Some(now + LOOK_AGAIN);
        }
        self.send();
        if ready.len() > self.mice.len() + 1
            && ready.last() == Some(&true)
            && let Some(watch) = &self.watch
        {
            // What it says does not matter.
            let mut news = [0u8; 4096];
            while rustix::io::read(watch, &mut news).is_ok_and(|read| read > 0) {}
            // Not at once: udev sets the permissions a little later, which is news again.
            self.look_at.get_or_insert(now + LOOK_AGAIN);
        }
        Ok(())
    }

    fn send(&mut self) {
        for event in self.unsent.drain(..) {
            let _ = self.events.send(event);
        }
    }

    /// Opens the mice that are new, and forgets the ones that are gone.
    fn look(&mut self) {
        let found = self.hardware.find();
        self.skipped.clear();
        self.is_denied = false;
        for device in found {
            let mut skip = |reason: String| {
                let skipped = SkippedDevice {
                    name: device.name.clone(),
                    reason,
                    is_touch: matches!(device.kind, Kind::Touch(_)),
                };
                self.skipped.insert(device.path.clone(), skipped);
            };
            match device.kind {
                Kind::Mouse => {}
                Kind::Other(reason) | Kind::Touch(reason) => {
                    skip(reason.to_owned());
                    continue;
                }
                Kind::Unrelated => continue,
            }
            if self.mice.iter().any(|mouse| mouse.path == device.path) {
                continue;
            }
            let mut mouse =
                match Mouse::open(&self.hardware, &device.path, &device.name, &self.guard) {
                    Ok(mouse) => mouse,
                    Err(error) => {
                        self.is_denied |= error.kind() == io::ErrorKind::PermissionDenied;
                        skip(format!("it cannot be opened: {error}"));
                        continue;
                    }
                };
            if self.held_until.is_some()
                && let Err(error) = mouse.hold()
            {
                skip(refused(&error));
                continue;
            }
            if self.mode == CaptureMode::Passthrough
                && let Err(error) = mouse.add_mirror()
            {
                log::warn!("cannot make a virtual mouse: {error}");
                let mut note = format!(
                    "The mouse only stays with the menu while one is open, as no virtual mouse \
                     can be made: {error}."
                );
                if error.kind() == io::ErrorKind::PermissionDenied
                    || error.kind() == io::ErrorKind::NotFound
                {
                    note += " It needs access to /dev/uinput.";
                }
                self.note = Some(note);
            }
            self.mice.push(mouse);
        }
    }

    fn settle(&mut self) {
        let mut failed = Vec::new();
        for (index, mouse) in self.mice.iter_mut().enumerate() {
            if let Err(error) = mouse.settle() {
                log::debug!("{:?} stays with the desktop: {error}", mouse.name);
                failed.push(index);
            }
        }
        for index in failed.into_iter().rev() {
            let mouse = self.mice.remove(index);
            let reason = "another program has it, or it is gone".to_owned();
            self.skip_mouse(&mouse, reason);
        }
    }

    fn skip_mouse(&mut self, mouse: &Mouse, reason: String) {
        let skipped = SkippedDevice {
            name: mouse.name.clone(),
            reason,
            is_touch: false,
        };
        self.skipped.insert(mouse.path.clone(), skipped);
    }

    fn hold(&mut self, until: Instant) -> Result<CaptureReport, CaptureError> {
        let is_open = self.held_until.is_some();
        if std::mem::replace(&mut self.has_held, true) && !is_open {
            // Mice that refused the last menu may do now.
            self.look();
        }
        let mut kept = Vec::new();
        for mut mouse in std::mem::take(&mut self.mice) {
            // One that is held already just goes on.
            match if is_open { Ok(()) } else { mouse.hold() } {
                Ok(()) => kept.push(mouse),
                Err(error) if error.raw_os_error() == Some(libc::ENODEV) => {
                    log::debug!("{:?} is gone", mouse.name);
                }
                Err(error) => {
                    self.skip_mouse(&mouse, refused(&error));
                }
            }
        }
        self.mice = kept;
        if self.mice.is_empty() {
            return Err(if self.is_denied {
                CaptureError::Permission {
                    problem: "The mouse cannot be kept from other applications, as reading it \
                              needs the \"input\" group"
                        .to_owned(),
                    fix: "Run \"sudo usermod -aG input $USER\", then log out and in again. Every \
                          program you run can then read your keyboard."
                        .to_owned(),
                }
            } else {
                CaptureError::NoMouse(self.skipped.values().cloned().collect())
            });
        }
        self.held_until = Some(until);
        self.guard.set_deadline(Some(until));
        Ok(CaptureReport {
            level: CaptureLevel::Exclusive,
            devices: self.mice.iter().map(|mouse| mouse.name.clone()).collect(),
            skipped: self.skipped.values().cloned().collect(),
            note: self.note.clone(),
        })
    }

    fn release(&mut self) {
        if self.held_until.take().is_none() {
            return;
        }
        // One after the other would add up: the kernel waits for every processor twice for each, which
        // is most of a second for the seven that a mouse, a keyboard and a controller can come as.
        let left = together(&mut self.mice, |mouse| {
            let mut left = Vec::new();
            mouse.let_go(&mut left);
            left
        });
        self.unsent.extend(left.into_iter().flatten());
        self.guard.set_deadline(None);
        self.send();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Also in a panic, where nobody has told the menu yet.
        if self.held_until.is_some() {
            if std::thread::panicking() {
                // Reading once more could panic again, which would end the whole process.
                self.guard.trip("the thread that reads the mice panicked");
            } else {
                self.release();
            }
            lost(&self.events, LostReason::System);
        }
        if !std::thread::panicking() {
            // Closing a file waits as well, and the next menu for that.
            let mut mice: Vec<_> = self.mice.drain(..).map(Some).collect();
            together(&mut mice, |mouse| drop(mouse.take()));
        }
        self.mice.clear();
        self.guard.finish();
        // The answers to these would be waited for: the channel lives as long as its other end.
        while self.orders.try_recv().is_ok() {}
    }
}

fn refused(error: &io::Error) -> String {
    if error.raw_os_error() == Some(libc::EBUSY) {
        "another program has grabbed it".to_owned()
    } else {
        format!("it cannot be grabbed: {error}")
    }
}
