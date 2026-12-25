//! One mouse: its files, its grab, and its mirror.

use super::MIRROR_NAME;
use super::desk::Desk;
use super::guard::Guard;
use super::hardware::{Hardware, MirrorDevice, MouseDevice};
use super::router::{
    EV_KEY, EV_REL, EV_SYN, Flow, REL_HWHEEL_HI_RES, REL_WHEEL_HI_RES, Raw, Router, SYN_DROPPED,
    SYN_REPORT,
};
use crate::capture::TimedEvent;
use parking_lot::Mutex;
use std::collections::BTreeSet;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// How long a new virtual mouse gets until the display server reads it. What it sends before is
/// lost.
const WARM_UP: Duration = Duration::from_millis(700);
/// The kernel takes 80 bytes with the final zero.
const LONGEST_NAME: usize = 79;
/// How often to read in a row. Not forever, if the mouse is faster than this.
const READS: usize = 64;

struct Mirror {
    device: Box<dyn MirrorDevice>,
    name: String,
    ready_at: Instant,
}

/// How the mouse is grabbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grab {
    /// Not at all: the desktop reads it.
    No,
    /// For one menu.
    Menu,
    /// For good, with the mirror in its place.
    Mirrored,
}

pub struct Mouse {
    id: u32,
    pub path: PathBuf,
    pub name: String,
    device: Box<dyn MouseDevice>,
    /// The guard has it too, to settle the buttons when this thread cannot.
    desk: Arc<Mutex<Desk>>,
    hardware: Arc<dyn Hardware>,
    guard: Arc<Guard>,
    mirror: Option<Mirror>,
    grab: Grab,
    router: Router,
    /// The events since the last `SYN_REPORT`, and the time of the first.
    frame: Vec<Raw>,
    frame_at: Instant,
    /// The kernel's buffer ran over. Events up to the next `SYN_REPORT` are incomplete.
    has_dropped: bool,
    pass: Vec<Raw>,
}

impl Mouse {
    /// Opens a mouse without grabbing it.
    pub fn open(
        hardware: &Arc<dyn Hardware>,
        path: &Path,
        name: &str,
        guard: &Arc<Guard>,
    ) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let witness = hardware.open(path)?;
        let device = hardware.open(path)?;
        let desk = Desk::new(witness, path, &mut hardware.hidden().lock())?;
        let mut router = Router::default();
        router.fine_wheel = device.has_axis(REL_WHEEL_HI_RES);
        router.fine_tilt = device.has_axis(REL_HWHEEL_HI_RES);
        router.assume(device.buttons()?);
        Ok(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            path: path.to_owned(),
            name: name.to_owned(),
            desk: Arc::new(Mutex::new(desk)),
            hardware: Arc::clone(hardware),
            guard: Arc::clone(guard),
            mirror: None,
            grab: Grab::No,
            router,
            frame: Vec::new(),
            frame_at: Instant::now(),
            has_dropped: false,
            pass: Vec::new(),
            device,
        })
    }

    /// Makes the virtual mouse. It takes over with [`settle`](Self::settle).
    pub fn add_mirror(&mut self) -> io::Result<()> {
        let mut name = format!("{MIRROR_NAME} ({})", self.name);
        while name.len() > LONGEST_NAME {
            name.pop();
        }
        let device = self.device.mirror(&name)?;
        self.guard.add_mirror(self.id, device.removal()?);
        self.mirror = Some(Mirror {
            device,
            name,
            ready_at: Instant::now() + WARM_UP,
        });
        Ok(())
    }

    pub fn mirror_name(&self) -> Option<&str> {
        self.mirror.as_ref().map(|mirror| mirror.name.as_str())
    }

    /// Whether the mirror still has to take over.
    pub fn is_waiting(&self) -> bool {
        self.mirror.is_some() && self.grab == Grab::No
    }

    /// Whether a button is down that the desktop did not see going down. Until it goes up, somebody
    /// has to remember that.
    pub fn has_hidden(&self) -> bool {
        !self.desk.lock().hidden(self.router.down()).is_empty()
    }

    fn grab(&mut self) -> io::Result<()> {
        let handle = self.device.grab_handle()?;
        self.desk.lock().take();
        self.guard.grab(self.id, handle, Arc::clone(&self.desk))
    }

    /// Lets the mirror take over from the mouse, once it is ready and no button is down: one that
    /// went down on the mouse could not go up on the mirror.
    pub fn settle(&mut self) -> io::Result<()> {
        let is_ready = (self.mirror.as_ref()).is_some_and(|it| it.ready_at <= Instant::now());
        if !is_ready || self.grab != Grab::No || !self.router.down().is_empty() {
            return Ok(());
        }
        self.grab()?;
        // Up to here the desktop read the mouse itself.
        self.skip(&mut None)?;
        let is_clean = self.router.down().is_empty() && {
            let mut desk = self.desk.lock();
            desk.follow()?;
            !desk.is_waiting_for(&BTreeSet::new())
        };
        if !is_clean {
            // Pressed or let go in this very moment.
            self.guard.ungrab(self.id);
            self.tell_desktop();
            return self.skip(&mut None);
        }
        self.grab = Grab::Mirrored;
        self.router.assume(BTreeSet::new());
        log::debug!("{:?} now goes through its mirror", self.name);
        Ok(())
    }

    /// Takes the mouse for a menu.
    pub fn hold(&mut self) -> io::Result<()> {
        // What happened before the menu is not for it.
        self.read(None)?;
        if self.grab == Grab::No {
            self.desk.lock().check()?;
            self.grab()?;
            self.grab = Grab::Menu;
        }
        Ok(())
    }

    /// Gives the mouse back after a menu. A mirror just goes on.
    pub fn let_go(&mut self, menu: &mut Vec<TimedEvent>) {
        // What is still to be read was meant for the menu, and may say that a button went up.
        let _ = self.read(Some(menu));
        if self.grab != Grab::Menu {
            return;
        }
        self.guard.ungrab(self.id);
        self.grab = Grab::No;
        self.tell_desktop();
        let _ = self.skip(&mut None);
    }

    /// Reads what there is, for a menu if there is one. An error means that the mouse is gone.
    pub fn read(&mut self, mut menu: Option<&mut Vec<TimedEvent>>) -> io::Result<()> {
        let mut has_buttons = false;
        for _ in 0..READS {
            let events = match self.device.read() {
                Ok(events) => events,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if self.guard.is_tripped() {
                // The desktop has the mouse again, and got some of these. The rest is too old.
                self.frame.clear();
                return Ok(());
            }
            if events.is_empty() {
                break;
            }
            for (raw, at) in events {
                has_buttons |= raw.kind == EV_KEY || raw.code == SYN_DROPPED;
                self.take(raw, at, &mut menu)?;
            }
        }
        if has_buttons {
            self.desk.lock().follow()?;
            if self.grab == Grab::Menu {
                self.release_for_desktop(&mut menu)?;
            }
        }
        Ok(())
    }

    fn take(
        &mut self,
        raw: Raw,
        at: Instant,
        menu: &mut Option<&mut Vec<TimedEvent>>,
    ) -> io::Result<()> {
        if self.frame.is_empty() {
            self.frame_at = at;
        }
        if raw.kind != EV_SYN {
            self.frame.push(raw);
            return Ok(());
        }
        if raw.code == SYN_DROPPED {
            self.has_dropped = true;
        }
        if raw.code != SYN_REPORT {
            return Ok(());
        }
        let flow = match (&menu, self.grab) {
            (Some(_), _) => Flow::Menu,
            (None, Grab::Mirrored) => Flow::Pass,
            (None, _) => Flow::Desktop,
        };
        let mut nobody = Vec::new();
        let menu = menu.as_deref_mut().unwrap_or(&mut nobody);
        let at = self.frame_at;
        if std::mem::take(&mut self.has_dropped) {
            let down = self.device.buttons()?;
            (self.router).catch_up(&down, at, flow, menu, &mut self.pass);
        } else {
            (self.router).route(&self.frame, at, flow, menu, &mut self.pass);
        }
        self.frame.clear();
        let events = std::mem::take(&mut self.pass);
        if !events.is_empty()
            && let Some(mirror) = &mut self.mirror
        {
            mirror.device.write(&events)?;
        }
        Ok(())
    }

    /// A button from before the menu went up, which the desktop has to learn. The mouse is let go
    /// for that.
    fn release_for_desktop(&mut self, menu: &mut Option<&mut Vec<TimedEvent>>) -> io::Result<()> {
        if !self.desk.lock().is_waiting_for(self.router.down()) {
            return Ok(());
        }
        self.guard.ungrab(self.id);
        // Not grabbed, should anything fail.
        self.grab = Grab::No;
        self.tell_desktop();
        // What was written came back to our file as well. It must not look like a click.
        self.skip(menu)?;
        self.grab()?;
        self.grab = Grab::Menu;
        Ok(())
    }

    /// Corrects what the desktop believes to be down. Only while the mouse is not grabbed.
    fn tell_desktop(&self) {
        if let Err(error) = self.desk.lock().settle(|| self.device.buttons())
            // An unplugged mouse has no buttons.
            && error.raw_os_error() != Some(libc::ENODEV)
        {
            log::warn!("cannot release a button of {:?}: {error}", self.name);
        }
    }

    /// Passes over what the desktop got as well, and starts anew from what is down now. A menu gets
    /// the motion, and learns of buttons that went up, but not of clicks.
    fn skip(&mut self, menu: &mut Option<&mut Vec<TimedEvent>>) -> io::Result<()> {
        let mut nobody = Vec::new();
        let menu = menu.as_deref_mut().unwrap_or(&mut nobody);
        self.frame.clear();
        self.has_dropped = false;
        for _ in 0..READS {
            let events = match self.device.read() {
                Ok(events) => events,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if self.guard.is_tripped() {
                return Ok(());
            }
            for (raw, at) in events {
                if raw.kind == EV_REL {
                    (self.router).route(&[raw], at, Flow::Menu, menu, &mut self.pass);
                }
            }
        }
        let down = self.device.buttons()?;
        let still_down = &down & self.router.down();
        let now = Instant::now();
        (self.router).catch_up(&still_down, now, Flow::Menu, menu, &mut self.pass);
        self.pass.clear();
        self.router.assume(down);
        Ok(())
    }

    /// Buttons that the menu has to see going up because the mouse is gone.
    pub fn unplug(&mut self, menu: &mut Vec<TimedEvent>) {
        let (none, now) = (BTreeSet::new(), Instant::now());
        (self.router).catch_up(&none, now, Flow::Menu, menu, &mut Vec::new());
    }
}

impl AsFd for Mouse {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.device.file()
    }
}

impl Drop for Mouse {
    fn drop(&mut self) {
        // The kernel lets go of the buttons of a virtual mouse that is removed.
        self.guard.remove_mirror(self.id);
        self.guard.ungrab(self.id);
        self.tell_desktop();
        let mut hidden = self.hardware.hidden().lock();
        (self.desk.lock()).leave(|| self.device.buttons(), &self.path, &mut hidden);
    }
}
