//! One mouse: its file, its grab, and its mirror.

use super::MIRROR_NAME;
use super::guard::Guard;
use super::hardware::{Hardware, MirrorDevice, MouseDevice};
use super::router::{
    EV_KEY, EV_SYN, Flow, REL_HWHEEL_HI_RES, REL_WHEEL_HI_RES, Raw, Router, SYN_DROPPED, SYN_REPORT,
};
use crate::capture::PointerEvent;
use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// How long a new virtual mouse gets until the display server reads it. What it sends before is
/// lost.
const WARM_UP: Duration = Duration::from_millis(700);
/// How long an ioctl may take until it has an effect. Events are attributed by their time, and in
/// doubt a button is rather released twice than never.
const IOCTL: Duration = Duration::from_micros(20);
/// The kernel takes 80 bytes with the final zero.
const LONGEST_NAME: usize = 79;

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
    guard: Arc<Guard>,
    mirror: Option<Mirror>,
    grab: Grab,
    router: Router,
    /// The events since the last `SYN_REPORT`, and the time of the first.
    frame: Vec<Raw>,
    frame_at: SystemTime,
    /// The kernel's buffer ran over. Events up to the next `SYN_REPORT` are incomplete.
    has_dropped: bool,
    /// When it was not grabbed, so that the desktop got the events too. The last one may be open.
    free: VecDeque<(SystemTime, Option<SystemTime>)>,
    /// What was written to the mouse, and comes back.
    echo: VecDeque<Raw>,
    pass: Vec<Raw>,
}

impl Mouse {
    /// Opens a mouse without grabbing it.
    pub fn open(
        hardware: &dyn Hardware,
        path: &Path,
        name: &str,
        guard: &Arc<Guard>,
    ) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let device = hardware.open(path)?;
        let mut router = Router::default();
        router.fine_wheel = device.has_axis(REL_WHEEL_HI_RES);
        router.fine_tilt = device.has_axis(REL_HWHEEL_HI_RES);
        router.assume(device.buttons()?);
        Ok(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            path: path.to_owned(),
            name: name.to_owned(),
            guard: Arc::clone(guard),
            mirror: None,
            grab: Grab::No,
            router,
            frame: Vec::new(),
            frame_at: SystemTime::UNIX_EPOCH,
            has_dropped: false,
            free: VecDeque::from([(SystemTime::UNIX_EPOCH, None)]),
            echo: VecDeque::new(),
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

    /// Lets the mirror take over from the mouse, once it is ready and no button is down: one that
    /// went down on the mouse could not go up on the mirror.
    pub fn settle(&mut self) -> io::Result<()> {
        let is_ready = (self.mirror.as_ref()).is_some_and(|it| it.ready_at <= Instant::now());
        if !is_ready || self.grab != Grab::No || !self.device.buttons()?.is_empty() {
            return Ok(());
        }
        self.guard.grab(self.id, self.device.grab_handle()?)?;
        if !self.device.buttons()?.is_empty() {
            // Pressed in this very moment.
            self.guard.ungrab(self.id);
            return Ok(());
        }
        self.grab = Grab::Mirrored;
        self.is_free(false);
        self.router.assume([]);
        log::debug!("{:?} now goes through its mirror", self.name);
        Ok(())
    }

    /// Takes the mouse for a menu.
    pub fn hold(&mut self) -> io::Result<()> {
        if self.grab == Grab::Mirrored {
            // What happened before the menu is not for it.
            self.read(false, &mut Vec::new())?;
        } else if self.grab == Grab::No {
            if !self.device.is_writable() && !self.device.buttons()?.is_empty() {
                // The desktop could not be told when they go up.
                return Err(io::Error::other(
                    "a button is down and it cannot be written to",
                ));
            }
            self.guard.grab(self.id, self.device.grab_handle()?)?;
            self.grab = Grab::Menu;
            self.is_free(false);
        }
        Ok(())
    }

    /// Gives the mouse back after a menu. A mirror just goes on.
    pub fn let_go(&mut self, menu: &mut Vec<PointerEvent>) {
        // What is still to be read was meant for the menu, and may say that a button went up.
        let _ = self.read(true, menu);
        if self.grab != Grab::Menu {
            return;
        }
        // Noted first: ending a grab takes the kernel some milliseconds, but others get the events
        // from the start of them.
        self.is_free(true);
        self.guard.ungrab(self.id);
        self.grab = Grab::No;
        let _ = self.read(true, menu);
    }

    /// Notes that the desktop gets the events from now on, or no more.
    fn is_free(&mut self, free: bool) {
        let now = SystemTime::now();
        if free {
            self.free.push_back((now + IOCTL, None));
        } else if let Some((_, end)) = self.free.back_mut() {
            *end = Some(now);
        }
        // Nothing older than that is still unread.
        while self.free.len() > 8 {
            self.free.pop_front();
        }
    }

    fn was_free(&self, at: SystemTime) -> bool {
        (self.free.iter()).any(|(from, to)| *from <= at && to.is_none_or(|to| at <= to))
    }

    /// Reads what there is. `is_menu` says whether it is for a menu. An error means that the mouse
    /// is gone.
    pub fn read(&mut self, is_menu: bool, menu: &mut Vec<PointerEvent>) -> io::Result<()> {
        // Not forever, if the mouse is faster than this.
        for _ in 0..64 {
            let events = match self.device.read() {
                Ok(events) => events,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if events.is_empty() {
                break;
            }
            for (raw, at) in events {
                self.take(raw, at, is_menu, menu)?;
            }
        }
        Ok(())
    }

    fn take(
        &mut self,
        raw: Raw,
        at: SystemTime,
        is_menu: bool,
        menu: &mut Vec<PointerEvent>,
    ) -> io::Result<()> {
        if raw.kind != EV_SYN {
            if raw.kind == EV_KEY && self.echo.front() == Some(&raw) {
                self.echo.pop_front();
            } else {
                if self.frame.is_empty() {
                    self.frame_at = at;
                }
                self.frame.push(raw);
            }
            return Ok(());
        }
        if raw.code == SYN_DROPPED {
            self.has_dropped = true;
            self.frame_at = at;
        }
        if raw.code != SYN_REPORT {
            return Ok(());
        }
        let is_shared = self.was_free(self.frame_at);
        let flow = match (self.grab, is_menu) {
            _ if is_menu && is_shared => Flow::Shared,
            (_, true) => Flow::Menu,
            (Grab::Mirrored, false) if !is_shared => Flow::Pass,
            // The desktop reads the mouse itself.
            _ => {
                self.frame.clear();
                if std::mem::take(&mut self.has_dropped) || self.grab == Grab::No {
                    self.router.assume(self.device.buttons()?);
                }
                return Ok(());
            }
        };
        if std::mem::take(&mut self.has_dropped) {
            self.echo.clear();
            let down = self.device.buttons()?;
            (self.router).catch_up(&down, flow, menu, &mut self.pass);
        } else {
            (self.router).route(&self.frame, flow, menu, &mut self.pass);
        }
        self.frame.clear();
        self.pass_on()
    }

    /// Gives the desktop what it has to have.
    fn pass_on(&mut self) -> io::Result<()> {
        if self.pass.is_empty() {
            return Ok(());
        }
        let events = std::mem::take(&mut self.pass);
        if self.grab == Grab::Mirrored {
            if let Some(mirror) = &mut self.mirror {
                mirror.device.write(&events)?;
            }
            return Ok(());
        }
        // Without a mirror these can only be releases of buttons the desktop believes to be down.
        // The kernel drops a release of what is up already, so a press goes first, which those who
        // think that it is down ignore.
        let was_grabbed = self.grab == Grab::Menu;
        if was_grabbed {
            self.is_free(true);
            self.guard.ungrab(self.id);
        }
        let mut written = Ok(());
        for event in &events {
            for value in [1, 0] {
                let raw = Raw::new(EV_KEY, event.code, value);
                written = written
                    .and_then(|()| (self.device).write(&[raw, Raw::new(EV_SYN, SYN_REPORT, 0)]));
                self.echo.push_back(raw);
            }
        }
        if let Err(error) = &written {
            log::warn!("cannot release a button of {:?}: {error}", self.name);
            self.echo.clear();
        }
        if was_grabbed {
            // Not grabbed, should that fail.
            self.grab = Grab::No;
            self.guard.grab(self.id, self.device.grab_handle()?)?;
            self.grab = Grab::Menu;
            self.is_free(false);
        }
        Ok(())
    }

    /// Buttons that the menu has to see going up because the mouse is gone.
    pub fn unplug(&mut self, menu: &mut Vec<PointerEvent>) {
        let mut pass = Vec::new();
        (self.router).catch_up(&BTreeSet::new(), Flow::Menu, menu, &mut pass);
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
    }
}
