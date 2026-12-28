//! Tests of the whole capture, with its threads, its guard and its bookkeeping, on mice that exist
//! in memory. No input device of the system is opened, grabbed or created, and nothing is sent to
//! the desktop.
//!
//! The one test at the end that grabs the real mice never runs by itself.

use super::desk::Hidden;
use super::hardware::{GrabHandle, MirrorDevice, MouseDevice, Removal};
use super::router::{EV_KEY, EV_REL, EV_SYN, Raw, SYN_DROPPED, SYN_REPORT};
use super::*;
use crate::capture::linux::device::{Found, Kind};
use crate::capture::{CaptureLevel, release_all};
use crate::geometry::Point;
use deck_core::prelude::{MouseButton, PlatformError};
use parking_lot::{Mutex, RwLock, RwLockReadGuard};
use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const LEFT: u16 = 0x110;
const RIGHT: u16 = 0x111;

const fn key(code: u16, value: i32) -> Raw {
    Raw::new(EV_KEY, code, value)
}

const fn rel(code: u16, value: i32) -> Raw {
    Raw::new(EV_REL, code, value)
}

/// `release_all` and signals reach every capture of the process, so their tests run alone.
static ALONE: RwLock<()> = RwLock::new(());

/// What goes wrong when the capture reads a mouse.
#[derive(Clone, Copy, PartialEq)]
enum Trouble {
    None,
    /// The read does not return.
    Stall,
    Panic,
}

struct Reader {
    id: u32,
    queue: VecDeque<(Raw, Instant)>,
    only_buttons: bool,
    /// An eventfd in place of the device file.
    file: Arc<OwnedFd>,
}

struct MouseState {
    name: String,
    path: PathBuf,
    kind: Kind,
    is_plugged: bool,
    is_denied: bool,
    is_writable: bool,
    down: BTreeSet<u16>,
    readers: Vec<Reader>,
    grabbed_by: Option<u32>,
    /// What the desktop got from the mouse itself, without the presses that it ignores, as the
    /// button is down for it.
    desktop: Vec<Raw>,
    /// What is down for the desktop.
    held: BTreeSet<u16>,
    /// What the hand does while the kernel is busy with starting a grab, or with ending one.
    during_grab: Vec<Vec<Raw>>,
    during_ungrab: Vec<Vec<Raw>>,
    trouble: Trouble,
}

#[derive(Default)]
struct MirrorState {
    name: String,
    down: BTreeSet<u16>,
    /// What the desktop got from it.
    desktop: Vec<Raw>,
    is_removed: bool,
}

struct State {
    mice: Vec<MouseState>,
    mirrors: Vec<MirrorState>,
    opened: usize,
    is_forbidden: bool,
    has_uinput: bool,
    /// How long the kernel takes to end a grab, and to close a file. It waits for every processor then.
    waits: Duration,
}

/// Events that a file can have waiting. More are thrown away, as the kernel does for a mouse.
const BUFFER: usize = 64;

/// Behaves like the kernel: a grab hides a mouse from everybody else, a button that does not change
/// is not reported, what is written to a mouse comes back, a buffer that is full loses everything,
/// and asking for the buttons drops the events of buttons that wait.
///
/// It fails the test when something is written that the desktop takes for a click.
#[derive(Clone)]
pub(super) struct Kernel {
    state: Arc<Mutex<State>>,
    hidden: Arc<Mutex<Hidden>>,
    news: Arc<OwnedFd>,
}

fn eventfd_file() -> OwnedFd {
    eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).unwrap()
}

fn wake(file: &OwnedFd) {
    rustix::io::write(file, &1u64.to_ne_bytes()).unwrap();
}

fn unplugged() -> io::Error {
    io::Error::from_raw_os_error(libc::ENODEV)
}

impl MouseState {
    /// What the mouse reports, with a `SYN_REPORT` at the end.
    fn report(&mut self, frame: &[Raw]) {
        let down = &mut self.down;
        let mut frame: Vec<Raw> = (frame.iter().copied())
            .filter(|event| match (event.kind, event.value) {
                (EV_KEY, 0) => down.remove(&event.code),
                (EV_KEY, 1) => down.insert(event.code),
                (EV_SYN, _) => event.code != SYN_REPORT,
                _ => true,
            })
            .collect();
        if frame.is_empty() {
            return;
        }
        if self.grabbed_by.is_none() {
            for event in &frame {
                let is_news = match (event.kind, event.value) {
                    (EV_KEY, 1) => self.held.insert(event.code),
                    (EV_KEY, _) => {
                        self.held.remove(&event.code);
                        true
                    }
                    _ => true,
                };
                if is_news {
                    self.desktop.push(*event);
                }
            }
        }
        frame.push(Raw::new(EV_SYN, SYN_REPORT, 0));
        let now = Instant::now();
        for reader in &mut self.readers {
            if self.grabbed_by.is_none_or(|by| by == reader.id) {
                let is_wanted =
                    |event: &&Raw| !reader.only_buttons || matches!(event.kind, EV_KEY | EV_SYN);
                let news: Vec<_> = (frame.iter().filter(is_wanted))
                    .map(|event| (*event, now))
                    .collect();
                if news.len() == 1 {
                    continue;
                }
                reader.queue.extend(news);
                if reader.queue.len() > BUFFER {
                    let last = reader.queue.pop_back();
                    reader.queue.clear();
                    let dropped = Raw::new(EV_SYN, SYN_DROPPED, 0);
                    reader.queue.push_back((dropped, now));
                    reader.queue.extend(last);
                }
                wake(&reader.file);
            }
        }
    }
}

impl Kernel {
    pub fn new() -> Self {
        Self {
            hidden: Arc::default(),
            state: Arc::new(Mutex::new(State {
                mice: Vec::new(),
                mirrors: Vec::new(),
                opened: 0,
                is_forbidden: false,
                has_uinput: true,
                waits: Duration::ZERO,
            })),
            news: Arc::new(eventfd_file()),
        }
    }

    pub fn plug(&self, name: &str) -> usize {
        self.plug_kind(name, Kind::Mouse)
    }

    fn plug_kind(&self, name: &str, kind: Kind) -> usize {
        let mut state = self.state.lock();
        let index = state.mice.len();
        state.mice.push(MouseState {
            name: name.to_owned(),
            path: format!("/fake/event{index}").into(),
            kind,
            is_plugged: true,
            is_denied: false,
            is_writable: true,
            down: BTreeSet::new(),
            readers: Vec::new(),
            grabbed_by: None,
            desktop: Vec::new(),
            held: BTreeSet::new(),
            during_grab: Vec::new(),
            during_ungrab: Vec::new(),
            trouble: Trouble::None,
        });
        wake(&self.news);
        index
    }

    fn unplug(&self, mouse: usize) {
        self.with(mouse, |mouse| {
            mouse.is_plugged = false;
            for reader in &mouse.readers {
                wake(&reader.file);
            }
        });
    }

    fn with<R>(&self, mouse: usize, run: impl FnOnce(&mut MouseState) -> R) -> R {
        run(&mut self.state.lock().mice[mouse])
    }

    fn wait(&self) {
        let waits = self.state.lock().waits;
        std::thread::sleep(waits);
    }

    /// The user's hand.
    pub fn send(&self, mouse: usize, frame: &[Raw]) {
        self.with(mouse, |mouse| mouse.report(frame));
    }

    fn is_grabbed(&self, mouse: usize) -> bool {
        self.with(mouse, |mouse| mouse.grabbed_by.is_some())
    }

    /// What the desktop got from a mouse since the last question.
    fn desktop(&self, mouse: usize) -> Vec<Raw> {
        self.with(mouse, |mouse| std::mem::take(&mut mouse.desktop))
    }

    /// What the desktop got from the first mirror since the last question.
    fn mirrored(&self) -> Vec<Raw> {
        std::thread::sleep(Duration::from_millis(50));
        std::mem::take(&mut self.state.lock().mirrors[0].desktop)
    }

    fn capture(&self, mode: CaptureMode, hold: Duration) -> LinuxCapture {
        let max_hold = hold;
        LinuxCapture::on(CaptureOptions { mode, max_hold }, Arc::new(self.clone()))
    }
}

impl Hardware for Kernel {
    fn check(&self) -> Result<(), CaptureError> {
        if self.state.lock().is_forbidden {
            return Err(PlatformError::unsupported("Capturing", "it is forbidden").into());
        }
        Ok(())
    }

    fn find(&self) -> Vec<Found> {
        let state = self.state.lock();
        let mice = state.mice.iter().filter(|mouse| mouse.is_plugged);
        mice.map(|mouse| Found {
            path: mouse.path.clone(),
            name: mouse.name.clone(),
            kind: mouse.kind,
        })
        .collect()
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn MouseDevice>> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let mut state = self.state.lock();
        state.opened += 1;
        let index = (state.mice.iter())
            .position(|mouse| mouse.path == path && mouse.is_plugged)
            .ok_or_else(unplugged)?;
        let mouse = &mut state.mice[index];
        if mouse.is_denied {
            return Err(io::Error::from_raw_os_error(libc::EACCES));
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let file = Arc::new(eventfd_file());
        mouse.readers.push(Reader {
            id,
            queue: VecDeque::new(),
            only_buttons: false,
            file: Arc::clone(&file),
        });
        let kernel = self.clone();
        Ok(Box::new(FakeMouse {
            opened: Arc::new(Opened { kernel, index, id }),
            file,
        }))
    }

    fn hidden(&self) -> &Mutex<Hidden> {
        &self.hidden
    }

    fn watch(&self) -> io::Result<OwnedFd> {
        self.news.try_clone()
    }
}

/// An open file. The grab ends with its last handle.
struct Opened {
    kernel: Kernel,
    index: usize,
    id: u32,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.kernel.wait();
        self.kernel.with(self.index, |mouse| {
            mouse.readers.retain(|reader| reader.id != self.id);
            mouse.grabbed_by.take_if(|by| *by == self.id);
        });
    }
}

struct FakeMouse {
    opened: Arc<Opened>,
    file: Arc<OwnedFd>,
}

impl Opened {
    fn buttons(&self) -> io::Result<BTreeSet<u16>> {
        self.kernel.with(self.index, |mouse| {
            if !mouse.is_plugged {
                return Err(unplugged());
            }
            let reader = (mouse.readers.iter_mut()).find(|reader| reader.id == self.id);
            (reader.unwrap().queue).retain(|(event, _)| event.kind != EV_KEY);
            Ok(mouse.down.clone())
        })
    }
}

impl FakeMouse {
    fn with<R>(&self, run: impl FnOnce(&mut MouseState) -> R) -> R {
        self.opened.kernel.with(self.opened.index, run)
    }
}

impl MouseDevice for FakeMouse {
    fn file(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }

    fn has_axis(&self, _code: u16) -> bool {
        true
    }

    fn is_writable(&self) -> bool {
        self.with(|mouse| mouse.is_writable)
    }

    fn buttons(&self) -> io::Result<BTreeSet<u16>> {
        self.opened.buttons()
    }

    fn only_buttons(&mut self) -> io::Result<()> {
        let id = self.opened.id;
        self.with(|mouse| {
            let reader = mouse.readers.iter_mut().find(|reader| reader.id == id);
            reader.unwrap().only_buttons = true;
        });
        Ok(())
    }

    fn read(&mut self) -> io::Result<Vec<(Raw, Instant)>> {
        // The trouble is with the file that is grabbed.
        let id = self.opened.id;
        let is_grabbing = |mouse: &mut MouseState| {
            let is_witness = mouse
                .readers
                .iter()
                .any(|it| it.id == id && it.only_buttons);
            !is_witness
        };
        let is_stalled =
            || self.with(|mouse| is_grabbing(mouse) && mouse.trouble == Trouble::Stall);
        while is_stalled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let trouble = self.with(|mouse| {
            if is_grabbing(mouse) {
                std::mem::replace(&mut mouse.trouble, Trouble::None)
            } else {
                Trouble::None
            }
        });
        if trouble == Trouble::Panic {
            // Without the message of `panic!`, which would look like a failure.
            std::panic::resume_unwind(Box::new("the reader breaks"));
        }
        self.with(|mouse| {
            if !mouse.is_plugged {
                return Err(unplugged());
            }
            let _ = rustix::io::read(&*self.file, &mut [0u8; 8]);
            let id = self.opened.id;
            let reader = mouse.readers.iter_mut().find(|reader| reader.id == id);
            let events: Vec<_> = reader.unwrap().queue.drain(..).collect();
            if events.is_empty() {
                Err(io::ErrorKind::WouldBlock.into())
            } else {
                Ok(events)
            }
        })
    }

    fn write(&mut self, events: &[Raw]) -> io::Result<()> {
        self.with(|mouse| {
            assert!(mouse.is_writable && mouse.grabbed_by.is_none());
            for event in events
                .iter()
                .filter(|it| it.kind == EV_KEY && it.value == 1)
            {
                assert!(mouse.held.contains(&event.code), "a click nobody made");
            }
            mouse.report(events);
        });
        Ok(())
    }

    fn grab_handle(&self) -> io::Result<Box<dyn GrabHandle>> {
        Ok(Box::new(FakeGrab(Arc::clone(&self.opened))))
    }

    fn mirror(&self, name: &str) -> io::Result<Box<dyn MirrorDevice>> {
        let kernel = self.opened.kernel.clone();
        let mut state = kernel.state.lock();
        if !state.has_uinput {
            return Err(io::Error::from_raw_os_error(libc::EACCES));
        }
        let index = state.mirrors.len();
        state.mirrors.push(MirrorState {
            name: name.to_owned(),
            ..MirrorState::default()
        });
        drop(state);
        Ok(Box::new(FakeMirror { kernel, index }))
    }
}

struct FakeGrab(Arc<Opened>);

impl GrabHandle for FakeGrab {
    fn grab(&self, on: bool) -> io::Result<()> {
        if !on {
            self.0.kernel.wait();
        }
        self.0.kernel.with(self.0.index, |mouse| {
            let is_ours = mouse.grabbed_by == Some(self.0.id);
            match (mouse.is_plugged, on) {
                (false, _) => Err(unplugged()),
                (true, true) if mouse.grabbed_by.is_some() => {
                    Err(io::Error::from_raw_os_error(libc::EBUSY))
                }
                (true, false) if !is_ours => Err(io::Error::from_raw_os_error(libc::EINVAL)),
                (true, _) => {
                    mouse.grabbed_by = on.then_some(self.0.id);
                    let frames = if on {
                        &mut mouse.during_grab
                    } else {
                        &mut mouse.during_ungrab
                    };
                    for frame in std::mem::take(frames) {
                        mouse.report(&frame);
                    }
                    Ok(())
                }
            }
        })
    }

    fn buttons(&self) -> io::Result<BTreeSet<u16>> {
        self.0.buttons()
    }
}

#[derive(Clone)]
struct FakeMirror {
    kernel: Kernel,
    index: usize,
}

impl MirrorDevice for FakeMirror {
    fn write(&mut self, events: &[Raw]) -> io::Result<()> {
        let mirror = &mut self.kernel.state.lock().mirrors[self.index];
        if mirror.is_removed {
            return Err(unplugged());
        }
        for event in events {
            let is_news = match (event.kind, event.value) {
                (EV_KEY, 0) => mirror.down.remove(&event.code),
                (EV_KEY, 1) => mirror.down.insert(event.code),
                _ => true,
            };
            assert!(is_news, "the mirror was told {event:?} twice");
            mirror.desktop.push(*event);
        }
        Ok(())
    }

    fn removal(&self) -> io::Result<Box<dyn Removal>> {
        Ok(Box::new(self.clone()))
    }
}

impl Removal for FakeMirror {
    fn remove(&self) {
        let mirror = &mut self.kernel.state.lock().mirrors[self.index];
        mirror.is_removed = true;
        while let Some(code) = mirror.down.pop_first() {
            mirror.desktop.push(key(code, 0));
        }
    }
}

const LONG: Duration = Duration::from_secs(20);

/// A system with one mouse and a capture for it.
struct Bench {
    kernel: Kernel,
    mouse: usize,
    capture: LinuxCapture,
    events: Receiver<TimedEvent>,
    _shared: RwLockReadGuard<'static, ()>,
}

impl Bench {
    fn new(mode: CaptureMode) -> Self {
        Self::with(mode, |_, _| {})
    }

    /// `prepare` runs before the capture exists.
    fn with(mode: CaptureMode, prepare: impl FnOnce(&Kernel, usize)) -> Self {
        let shared = ALONE.read();
        let kernel = Kernel::new();
        let mouse = kernel.plug("Mouse");
        prepare(&kernel, mouse);
        let capture = kernel.capture(mode, LONG);
        Self {
            events: capture.events(),
            kernel,
            mouse,
            capture,
            _shared: shared,
        }
    }

    pub fn send(&self, frame: &[Raw]) {
        self.kernel.send(self.mouse, frame);
    }

    fn next(&self) -> Option<PointerEvent> {
        next(&self.events)
    }

    fn desktop(&self) -> Vec<Raw> {
        self.kernel.desktop(self.mouse)
    }

    fn is_grabbed(&self) -> bool {
        self.kernel.is_grabbed(self.mouse)
    }

    /// Waits for the mirror to take over.
    fn mirrored(mode: impl FnOnce(&Kernel, usize)) -> Self {
        let bench = Self::with(CaptureMode::Passthrough, mode);
        wait_until(|| !bench.capture.mirrors().is_empty());
        bench
    }
}

fn next(events: &Receiver<TimedEvent>) -> Option<PointerEvent> {
    let event = events.recv_timeout(Duration::from_millis(400)).ok()?;
    assert!(event.at <= Instant::now());
    Some(event.event)
}

/// Fails if it takes longer than a watchdog may.
fn wait_until(mut is_so: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_so() {
        assert!(start.elapsed() < Duration::from_secs(4), "took too long");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn button(button: MouseButton, pressed: bool) -> Option<PointerEvent> {
    Some(PointerEvent::Button { button, pressed })
}

fn left(pressed: bool) -> Option<PointerEvent> {
    button(MouseButton::Left, pressed)
}

fn moved(x: f64, y: f64) -> Option<PointerEvent> {
    Some(PointerEvent::Moved(Point::new(x, y)))
}

#[test]
fn a_menu_has_the_mouse_alone() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    // Nothing is opened as long as there is no menu.
    assert_eq!(bench.kernel.state.lock().opened, 0);
    bench.send(&[rel(0, 5)]);
    assert_eq!(bench.desktop(), [rel(0, 5)]);

    let report = bench.capture.begin().unwrap();
    assert_eq!(report.level, CaptureLevel::Exclusive);
    assert_eq!(report.devices, ["Mouse"]);
    assert!(bench.is_grabbed());
    bench.send(&[rel(0, 1), rel(1, -2)]);
    assert_eq!(bench.next(), moved(1.0, -2.0));
    bench.send(&[rel(8, -1), rel(11, -120)]);
    let turned = PointerEvent::Scrolled { dx: 0.0, dy: 1.0 };
    assert_eq!(bench.next(), Some(turned));
    bench.send(&[key(LEFT, 1)]);
    bench.send(&[key(LEFT, 0)]);
    assert_eq!((bench.next(), bench.next()), (left(true), left(false)));
    assert_eq!(bench.desktop(), []);

    bench.capture.end();
    assert!(!bench.is_grabbed());
    bench.send(&[key(LEFT, 1)]);
    bench.send(&[key(LEFT, 0)]);
    assert_eq!(bench.desktop(), [key(LEFT, 1), key(LEFT, 0)]);
    assert_eq!(bench.next(), None);
    // And once more.
    bench.capture.begin().unwrap();
    assert!(bench.is_grabbed());
    drop(bench.capture);
    assert!(!bench.kernel.is_grabbed(bench.mouse));
    wait_until(|| (bench.kernel).with(bench.mouse, |mouse| mouse.readers.is_empty()));
}

#[test]
fn a_button_from_before_the_menu_is_not_stuck() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.desktop(), [key(LEFT, 1)]);
    bench.capture.begin().unwrap();
    bench.send(&[key(LEFT, 0)]);
    // Once, although it is written to the mouse and comes back.
    assert_eq!((bench.next(), bench.next()), (left(false), None));
    // The release it waits for.
    assert_eq!(bench.desktop(), [key(LEFT, 0)]);
    // It is grabbed again, and a click in the menu stays there.
    assert!(bench.is_grabbed());
    bench.send(&[key(LEFT, 1)]);
    bench.send(&[key(LEFT, 0)]);
    assert_eq!((bench.next(), bench.next()), (left(true), left(false)));
    assert_eq!(bench.desktop(), []);
    bench.capture.end();

    // Held past the menu: the desktop sees the release itself.
    bench.send(&[key(LEFT, 1)]);
    bench.capture.begin().unwrap();
    bench.capture.end();
    bench.send(&[key(LEFT, 0)]);
    assert_eq!(bench.desktop(), [key(LEFT, 1), key(LEFT, 0)]);
}

/// A mouse that cannot be written to could not tell the desktop about the release.
#[test]
fn a_held_button_that_could_get_stuck_prevents_the_grab() {
    let mut bench = Bench::with(CaptureMode::WhileOpen, |kernel, mouse| {
        kernel.with(mouse, |mouse| mouse.is_writable = false);
    });
    bench.send(&[key(LEFT, 1)]);
    assert!(matches!(
        bench.capture.begin(),
        Err(CaptureError::NoMouse(skipped)) if skipped[0].reason.contains("a button is down")
    ));
    assert!(!bench.is_grabbed());
    bench.send(&[key(LEFT, 0)]);
    bench.capture.begin().unwrap();
    assert!(bench.is_grabbed());
}

/// Buttons go down and up at random while menus open and close as fast as they can.
#[test]
fn no_button_is_stuck_however_the_timing() {
    for mode in [CaptureMode::WhileOpen, CaptureMode::Passthrough] {
        let mut bench = Bench::new(mode);
        if mode == CaptureMode::Passthrough {
            wait_until(|| !bench.capture.mirrors().is_empty());
        }
        let is_over = AtomicBool::new(false);
        let start = Instant::now();
        let (kernel, mouse) = (bench.kernel.clone(), bench.mouse);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut value = 0;
                while !is_over.load(Ordering::Relaxed) || value == 1 {
                    value = 1 - value;
                    kernel.send(mouse, &[key(LEFT, value)]);
                    // No switch bounces faster than that.
                    let jitter = 200_000 + start.elapsed().subsec_nanos() % 2_000_000;
                    std::thread::sleep(Duration::from_nanos(jitter.into()));
                }
            });
            let failed = (0..150).find_map(|_| {
                let result = bench.capture.begin();
                std::thread::sleep(Duration::from_millis(2));
                bench.capture.end();
                std::thread::sleep(Duration::from_millis(1));
                result.err()
            });
            // Before anything can panic, or the other thread would go on forever.
            is_over.store(true, Ordering::Relaxed);
            assert_eq!(failed, None, "{mode:?}");
        });
        std::thread::sleep(Duration::from_millis(100));
        // It was up in the end, and the desktop knows.
        let seen = if mode == CaptureMode::Passthrough {
            kernel.mirrored()
        } else {
            kernel.desktop(mouse)
        };
        assert_eq!(seen.last(), Some(&key(LEFT, 0)), "{mode:?}: {seen:?}");
    }
}

#[test]
fn the_time_runs_out() {
    let _shared = ALONE.read();
    let kernel = Kernel::new();
    let mouse = kernel.plug("Mouse");
    for mode in [CaptureMode::WhileOpen, CaptureMode::Passthrough] {
        let mut capture = kernel.capture(mode, Duration::from_millis(600));
        let events = capture.events();
        capture.begin().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        // Asked for again: it gets more time.
        capture.begin().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(kernel.is_grabbed(mouse));
        assert_eq!(events.try_recv().ok(), None);
        // Nobody calls `end`.
        let watchdog = PointerEvent::Lost(LostReason::Watchdog);
        assert_eq!(next(&events), Some(watchdog), "{mode:?}");
        // The desktop has the mouse again, or its mirror.
        kernel.desktop(mouse);
        kernel.send(mouse, &[rel(0, 3)]);
        let seen = match mode {
            CaptureMode::Passthrough if kernel.is_grabbed(mouse) => kernel.mirrored(),
            _ => kernel.desktop(mouse),
        };
        assert_eq!(seen, [rel(0, 3)], "{mode:?}");
        assert_eq!(next(&events), None);
        // The next menu works.
        capture.begin().unwrap();
        assert!(kernel.is_grabbed(mouse));
    }
}

/// What a click in the first menu leaves down is no button of the desktop in the second.
#[test]
fn a_click_that_outlasts_its_menu_is_not_made_again() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    for _ in 0..3 {
        bench.capture.begin().unwrap();
        bench.send(&[key(LEFT, 1)]);
        assert_eq!(bench.next(), left(true));
        bench.capture.end();
        assert!(!bench.is_grabbed());
        // Its action opens the next menu.
        bench.capture.begin().unwrap();
        assert!(bench.is_grabbed());
        bench.send(&[key(LEFT, 0)]);
        assert_eq!(bench.next(), left(false));
        bench.capture.end();
        assert_eq!(bench.desktop(), []);
    }
    // Let go between the menus, and pressed again for the desktop: now it is one of the desktop's.
    bench.capture.begin().unwrap();
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.next(), left(true));
    bench.capture.end();
    bench.send(&[key(LEFT, 0)]);
    bench.send(&[key(LEFT, 1)]);
    bench.capture.begin().unwrap();
    bench.send(&[key(LEFT, 0)]);
    assert_eq!((bench.next(), bench.next()), (left(false), None));
    let seen = [key(LEFT, 0), key(LEFT, 1), key(LEFT, 0)];
    assert_eq!(bench.desktop(), seen);
}

/// The kernel makes everyone wait who ends a grab, and many receivers and keyboards say that they are a
/// mouse as well: one after the other, that was most of a second without a mouse.
#[test]
fn many_mice_come_back_as_fast_as_one() {
    let mut bench = Bench::with(CaptureMode::WhileOpen, |kernel, _| {
        for _ in 0..6 {
            kernel.plug("Another");
        }
    });
    let waits = Duration::from_millis(100);
    assert_eq!(bench.capture.begin().unwrap().devices.len(), 7);
    bench.kernel.state.lock().waits = waits;
    for _ in 0..2 {
        bench.send(&[rel(0, 3)]);
        assert_eq!(bench.next(), moved(3.0, 0.0));
        let start = Instant::now();
        bench.capture.end();
        let took = start.elapsed();
        assert!(took >= waits && took < 4 * waits, "{took:?}");
        assert!((0..7).all(|mouse| !bench.kernel.is_grabbed(mouse)));
        // Nor does the next menu wait until each file is closed.
        let start = Instant::now();
        assert_eq!(bench.capture.begin().unwrap().devices.len(), 7);
        let took = start.elapsed();
        assert!(took < 6 * waits, "{took:?}");
    }
}

/// The files are closed as soon as nothing has to be remembered.
#[test]
fn the_mouse_is_left_alone_after_a_menu() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    let is_open =
        |bench: &Bench| (bench.kernel).with(bench.mouse, |mouse| !mouse.readers.is_empty());
    bench.capture.begin().unwrap();
    bench.capture.end();
    wait_until(|| !is_open(&bench));
    bench.capture.begin().unwrap();
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.next(), left(true));
    bench.capture.end();
    std::thread::sleep(Duration::from_millis(300));
    assert!(is_open(&bench) && !bench.is_grabbed());
    bench.send(&[key(LEFT, 0)]);
    wait_until(|| !is_open(&bench));
}

/// A capture that is replaced in the middle of a click, by a change of the settings: the next one
/// cannot tell whose the button is, so it writes nothing and leaves the mouse alone.
#[test]
fn a_doubtful_button_is_never_clicked() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.capture.begin().unwrap();
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.next(), left(true));
    bench.capture = bench.kernel.capture(CaptureMode::WhileOpen, LONG);
    wait_until(|| (bench.kernel).with(bench.mouse, |mouse| mouse.readers.is_empty()));
    for _ in 0..2 {
        assert!(matches!(
            bench.capture.begin(),
            Err(CaptureError::NoMouse(skipped)) if skipped[0].reason.contains("earlier menu")
        ));
        assert!(!bench.is_grabbed());
    }
    bench.send(&[key(LEFT, 0)]);
    bench.capture.begin().unwrap();
    assert!(bench.is_grabbed());
    assert_eq!(bench.desktop(), [key(LEFT, 0)]);
}

/// While the mouse is let go to release a button, so much happens that the buffer runs over.
#[test]
fn what_was_written_never_comes_back_as_a_click() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.send(&[key(LEFT, 1)]);
    bench.capture.begin().unwrap();
    bench.kernel.with(bench.mouse, |mouse| {
        mouse.during_ungrab = vec![vec![rel(0, 1)]; BUFFER * 2];
    });
    bench.send(&[key(LEFT, 0)]);
    let buttons: Vec<_> = std::iter::from_fn(|| bench.next())
        .filter(|event| !matches!(event, PointerEvent::Moved(_)))
        .collect();
    assert_eq!(Some(buttons), left(false).map(|it| vec![it]));
    let mut seen = bench.desktop();
    seen.retain(|event| event.kind == EV_KEY);
    assert_eq!(seen, [key(LEFT, 1), key(LEFT, 0)]);
    assert!(bench.is_grabbed());
}

/// A button goes up while the kernel is busy with the grab. Nobody can say who got the event, but
/// for the witness.
#[test]
fn a_release_at_the_edge_of_a_grab_is_not_lost() {
    // As soon as the grab is there.
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.send(&[key(LEFT, 1)]);
    let release = vec![vec![key(LEFT, 0)]];
    bench
        .kernel
        .with(bench.mouse, |mouse| mouse.during_grab = release.clone());
    bench.capture.begin().unwrap();
    assert_eq!(bench.next(), left(false));
    wait_until(|| {
        bench
            .kernel
            .with(bench.mouse, |mouse| mouse.held.is_empty())
    });
    assert_eq!(bench.desktop(), [key(LEFT, 1), key(LEFT, 0)]);
    bench.capture.end();
    // As soon as it is gone: the desktop has it, and nothing is written.
    bench.send(&[key(LEFT, 1)]);
    bench.capture.begin().unwrap();
    bench
        .kernel
        .with(bench.mouse, |mouse| mouse.during_ungrab = release);
    bench.capture.end();
    assert_eq!(bench.desktop(), [key(LEFT, 1), key(LEFT, 0)]);
}

/// The thread that reads the mouse hangs in the middle of a menu.
#[test]
fn a_hanging_reader_loses_the_mouse() {
    for mode in [CaptureMode::WhileOpen, CaptureMode::Passthrough] {
        let mut bench = Bench::new(mode);
        if mode == CaptureMode::Passthrough {
            wait_until(|| !bench.capture.mirrors().is_empty());
        }
        bench.capture.begin().unwrap();
        let trouble = |trouble| {
            let set = |mouse: &mut MouseState| mouse.trouble = trouble;
            bench.kernel.with(bench.mouse, set);
        };
        trouble(Trouble::Stall);
        bench.send(&[rel(0, 1)]);
        let start = Instant::now();
        wait_until(|| !bench.is_grabbed());
        assert!(start.elapsed() < Duration::from_secs(2));
        // The desktop has the mouse although the thread still hangs, and no mirror doubles it.
        bench.send(&[rel(0, 7)]);
        assert_eq!(bench.desktop(), [rel(0, 7)]);
        assert!((bench.kernel.state.lock().mirrors.iter()).all(|mirror| mirror.is_removed));
        trouble(Trouble::None);
        let lost = std::iter::from_fn(|| bench.next()).last();
        assert_eq!(lost, Some(PointerEvent::Lost(LostReason::Watchdog)));
        // A new thread takes over for the next menu.
        bench.capture.begin().unwrap();
        assert!(bench.is_grabbed());
    }
}

/// The thread goes on after the guard has given the mouse back. What happened since then belongs to
/// the desktop alone.
#[test]
fn a_late_reader_does_nothing() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.send(&[key(LEFT, 1)]);
    bench.capture.begin().unwrap();
    let set = |trouble| (bench.kernel).with(bench.mouse, |mouse| mouse.trouble = trouble);
    set(Trouble::Stall);
    bench.send(&[rel(0, 1)]);
    wait_until(|| !bench.is_grabbed());
    bench.send(&[key(LEFT, 0)]);
    bench.send(&[key(RIGHT, 1)]);
    set(Trouble::None);
    // No click for the menu before it learns that it is over.
    let lost = PointerEvent::Lost(LostReason::Watchdog);
    assert_eq!((bench.next(), bench.next()), (Some(lost), None));
    let seen = [key(LEFT, 1), key(LEFT, 0), key(RIGHT, 1)];
    assert_eq!(bench.desktop(), seen);
}

/// A button goes up that only the thread knows of, and the thread is stuck or gone.
#[test]
fn the_guard_releases_buttons() {
    for trouble in [Trouble::Stall, Trouble::Panic] {
        let mut bench = Bench::new(CaptureMode::WhileOpen);
        bench.send(&[key(LEFT, 1)]);
        bench.capture.begin().unwrap();
        let set = |trouble| (bench.kernel).with(bench.mouse, |mouse| mouse.trouble = trouble);
        set(trouble);
        bench.send(&[key(LEFT, 0)]);
        wait_until(|| {
            bench
                .kernel
                .with(bench.mouse, |mouse| mouse.held.is_empty())
        });
        assert!(!bench.is_grabbed());
        assert_eq!(bench.desktop(), [key(LEFT, 1), key(LEFT, 0)]);
        set(Trouble::None);
    }
    // One that went down in the menu is not the desktop's.
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.capture.begin().unwrap();
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.next(), left(true));
    (bench.kernel).with(bench.mouse, |mouse| mouse.trouble = Trouble::Panic);
    bench.send(&[key(LEFT, 0)]);
    wait_until(|| !bench.is_grabbed());
    assert_eq!(bench.desktop(), []);
}

/// A menu that opens right after the thread gave up does not wait for it.
#[test]
fn the_next_menu_does_not_wait_for_a_thread_that_ends() {
    for _ in 0..40 {
        let mut bench = Bench::new(CaptureMode::WhileOpen);
        bench.capture.begin().unwrap();
        (bench.kernel).with(bench.mouse, |mouse| mouse.trouble = Trouble::Panic);
        bench.send(&[rel(0, 1)]);
        assert_eq!(bench.next(), Some(PointerEvent::Lost(LostReason::System)));
        let start = Instant::now();
        bench.capture.begin().unwrap();
        assert!(start.elapsed() < Duration::from_millis(500));
        assert!(bench.is_grabbed());
    }
}

/// `end` while the thread hangs: it returns, and the mouse is free.
#[test]
fn the_end_does_not_wait_for_a_hanging_reader() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.capture.begin().unwrap();
    let set = |trouble| (bench.kernel).with(bench.mouse, |mouse| mouse.trouble = trouble);
    set(Trouble::Stall);
    bench.send(&[rel(0, 1)]);
    let start = Instant::now();
    bench.capture.end();
    assert!(start.elapsed() < Duration::from_millis(1500));
    assert!(!bench.kernel.is_grabbed(bench.mouse));
    set(Trouble::None);
}

#[test]
fn a_panic_lets_go() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.capture.begin().unwrap();
    (bench.kernel).with(bench.mouse, |mouse| mouse.trouble = Trouble::Panic);
    bench.send(&[rel(0, 1)]);
    let lost = PointerEvent::Lost(LostReason::System);
    assert_eq!(bench.next(), Some(lost));
    assert!(!bench.is_grabbed());
    bench.capture.begin().unwrap();
    assert!(bench.is_grabbed());
}

#[test]
fn everything_is_released_at_once_and_by_signals() {
    let _alone = ALONE.write();
    let kernel = Kernel::new();
    let mouse = kernel.plug("Mouse");
    // An app that handles the signal and takes its time to quit.
    // SAFETY: the action does nothing.
    unsafe { signal_hook_registry::register(libc::SIGTERM, || {}) }.unwrap();
    let ends: [fn(); 2] = [release_all, || {
        // SAFETY: sends a signal that has a handler to this thread.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
    }];
    for mode in [CaptureMode::WhileOpen, CaptureMode::Passthrough] {
        for end in ends {
            let mut capture = kernel.capture(mode, LONG);
            let events = capture.events();
            capture.begin().unwrap();
            assert!(kernel.is_grabbed(mouse));
            end();
            let released = PointerEvent::Lost(LostReason::Released);
            assert_eq!(next(&events), Some(released));
            wait_until(|| !kernel.is_grabbed(mouse));
        }
    }
}

#[test]
fn mice_can_come_and_go() {
    let mut bench = Bench::new(CaptureMode::WhileOpen);
    bench.capture.begin().unwrap();
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.next(), left(true));
    let second = bench.kernel.plug("Second");
    wait_until(|| bench.kernel.is_grabbed(second));
    bench.kernel.send(second, &[rel(1, 1)]);
    assert_eq!(bench.next(), moved(0.0, 1.0));
    // Unplugged with a button down.
    bench.kernel.unplug(bench.mouse);
    assert_eq!(bench.next(), left(false));
    bench.kernel.send(second, &[rel(1, -1)]);
    assert_eq!(bench.next(), moved(0.0, -1.0));
    bench.capture.end();
    assert!(!bench.kernel.is_grabbed(second));
    bench.kernel.unplug(second);
    assert!(matches!(
        bench.capture.begin(),
        Err(CaptureError::NoMouse(skipped)) if skipped.is_empty()
    ));
}

#[test]
fn only_mice_are_touched() {
    let mut bench = Bench::with(CaptureMode::WhileOpen, |kernel, _| {
        kernel.plug_kind("Pad", Kind::Touch("touchpads are left to the desktop"));
        kernel.plug_kind("Combo", Kind::Other("it is a keyboard as well"));
        let taken = kernel.plug("Taken");
        kernel.with(taken, |mouse| mouse.grabbed_by = Some(u32::MAX));
    });
    let report = bench.capture.begin().unwrap();
    assert_eq!(report.devices, ["Mouse"]);
    let skipped: Vec<_> = report.skipped.iter().map(|it| it.name.as_str()).collect();
    assert_eq!(skipped, ["Pad", "Combo", "Taken"]);
    assert!(report.skipped[2].reason.contains("another program"));
    // The two mice, each twice, and nothing else.
    assert_eq!(bench.kernel.state.lock().opened, 4);
}

#[test]
fn without_access_the_group_is_named() {
    let mut bench = Bench::with(CaptureMode::WhileOpen, |kernel, mouse| {
        kernel.with(mouse, |mouse| mouse.is_denied = true);
    });
    let error = bench.capture.begin().unwrap_err();
    assert!(matches!(&error, CaptureError::Permission { fix, .. } if fix.contains("usermod")));
    // Granted in the meantime.
    (bench.kernel).with(bench.mouse, |mouse| mouse.is_denied = false);
    bench.capture.begin().unwrap();
}

#[test]
fn when_forbidden_no_device_is_opened() {
    for mode in [CaptureMode::WhileOpen, CaptureMode::Passthrough] {
        let mut bench = Bench::with(mode, |kernel, _| kernel.state.lock().is_forbidden = true);
        assert!(matches!(
            bench.capture.begin(),
            Err(CaptureError::Unsupported(_))
        ));
        bench.capture.end();
        let state = bench.kernel.state.lock();
        assert_eq!((state.opened, state.mirrors.len()), (0, 0));
    }
}

/// The real hardware asks the environment. Only the question is run here, in a process of its own.
#[test]
fn the_environment_forbids_the_real_devices() {
    const CHILD: &str = "DECK_RADIAL_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let error = Evdev.check().unwrap_err().to_string();
        assert!(error.contains("RIZZY_DECK_NO_INPUT_DEVICES"), "{error}");
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact"])
        .arg("capture::linux::tests::the_environment_forbids_the_real_devices")
        .env(CHILD, "1")
        .env(deck_core::platform::NO_INPUT_DEVICES_ENV, "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
}

#[test]
fn a_mirror_passes_everything_but_the_menu() {
    let mut bench = Bench::mirrored(|_, _| {});
    let name = bench.capture.mirrors().remove(0);
    assert_eq!(name, "Rizzy Deck Pointer (Mouse)");
    assert_eq!(bench.kernel.state.lock().mirrors[0].name, name);
    assert!(bench.is_grabbed());
    bench.desktop();

    let motion = [rel(0, 1), rel(1, -1)];
    bench.send(&motion);
    assert_eq!(bench.kernel.mirrored(), motion);
    // The button is down for the desktop, and has to go up for it in the menu.
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.kernel.mirrored(), [key(LEFT, 1)]);
    bench.capture.begin().unwrap();
    bench.send(&[rel(0, 1)]);
    assert_eq!(bench.next(), moved(1.0, 0.0));
    bench.send(&[key(LEFT, 0)]);
    bench.send(&[key(LEFT, 1)]);
    assert_eq!((bench.next(), bench.next()), (left(false), left(true)));
    assert_eq!(bench.kernel.mirrored(), [key(LEFT, 0)]);
    bench.capture.end();
    // Pressed in the menu, so its release is nobody's business.
    bench.send(&[key(LEFT, 0)]);
    bench.send(&[rel(0, -1)]);
    assert_eq!(bench.kernel.mirrored(), [rel(0, -1)]);
    assert_eq!(bench.next(), None);
    assert_eq!(bench.desktop(), []);

    // It ends with a button down: the mirror lets go of it, and the mouse takes over again.
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.kernel.mirrored(), [key(LEFT, 1)]);
    drop(bench.capture);
    assert_eq!(bench.kernel.mirrored(), [key(LEFT, 0)]);
    assert!(!bench.kernel.is_grabbed(bench.mouse));
}

#[test]
fn a_mirror_waits_until_no_button_is_down() {
    let mut bench = Bench::with(CaptureMode::Passthrough, |kernel, mouse| {
        kernel.send(mouse, &[key(LEFT, 1)]);
    });
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(bench.capture.mirrors(), Vec::<String>::new());
    assert!(!bench.is_grabbed());
    // A menu in the meantime works all the same.
    bench.capture.begin().unwrap();
    assert!(bench.is_grabbed());
    bench.capture.end();
    assert!(!bench.is_grabbed());
    bench.send(&[key(LEFT, 0)]);
    wait_until(|| !bench.capture.mirrors().is_empty());
    assert!(bench.is_grabbed());
    assert_eq!(bench.desktop(), [key(LEFT, 1), key(LEFT, 0)]);
}

#[test]
fn without_uinput_the_mouse_is_only_taken_for_menus() {
    let mut bench = Bench::with(CaptureMode::Passthrough, |kernel, _| {
        kernel.state.lock().has_uinput = false;
    });
    std::thread::sleep(Duration::from_millis(900));
    assert!(!bench.is_grabbed());
    let report = bench.capture.begin().unwrap();
    assert!(report.note.unwrap().contains("/dev/uinput"));
    assert!(bench.is_grabbed());
    bench.capture.end();
    assert!(!bench.is_grabbed());
}

/// The kernel's buffer ran over while a button that was down went up and another went down.
#[test]
fn lost_events_leave_no_button_stuck() {
    let mut bench = Bench::mirrored(|_, _| {});
    bench.send(&[key(LEFT, 1)]);
    assert_eq!(bench.kernel.mirrored(), [key(LEFT, 1)]);
    bench.capture.begin().unwrap();
    bench.kernel.with(bench.mouse, |mouse| {
        mouse.report(&[key(LEFT, 0)]);
        for _ in 0..BUFFER {
            mouse.report(&[rel(0, 9)]);
        }
        mouse.report(&[key(RIGHT, 1)]);
        for _ in 0..BUFFER {
            mouse.report(&[rel(0, 9)]);
        }
    });
    let mut next = std::iter::from_fn(|| bench.next())
        .filter(|event| !matches!(event, PointerEvent::Moved(_)));
    assert_eq!(next.next(), left(false));
    assert_eq!(next.next(), button(MouseButton::Right, true));
    assert_eq!(bench.kernel.mirrored(), [key(LEFT, 0)]);
}

/// Grabs the real mice for a second. It simulates nothing, but nothing on the desktop gets the
/// mouse in the meantime. The process ends after three seconds, whatever happens.
#[test]
#[ignore = "creates input devices: run only when asked by the user"]
fn the_real_mice_are_taken_and_given_back() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(3));
        // Not `abort`, which would write a core dump before the mouse is free.
        // SAFETY: ends the process at once.
        unsafe { libc::_exit(1) };
    });
    let mut capture = LinuxCapture::new(CaptureOptions {
        mode: CaptureMode::WhileOpen,
        max_hold: Duration::from_millis(1200),
    });
    let report = capture.begin().unwrap();
    println!("{report:#?}");
    let end = Instant::now() + Duration::from_secs(1);
    while let Ok(TimedEvent { event, .. }) = capture.events().recv_deadline(end) {
        println!("{event:?}");
    }
    capture.end();
}
