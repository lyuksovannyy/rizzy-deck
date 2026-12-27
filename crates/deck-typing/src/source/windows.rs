//! The keyboard and the mouse of Windows, through raw input. Not run on this OS yet; it only passed the
//! compiler. What the events mean is tested, see `windows_events.rs`.
//!
//! Raw input is a copy of what the devices send. Unlike a keyboard hook it cannot keep a key from
//! anybody, cannot make one late, and is not removed without a word when this process is slow. There is
//! no hook here at all.
//!
//! One thread has a window that nobody sees, which gets the events of all other windows
//! (`RIDEV_INPUTSINK`), and does nothing else. To pause, it gives the registration back.
//!
//! What has to be tried on Windows:
//!
//! - whether `ExtraInformation` has the mark that the deck gives to `SendInput`. If not, its keys count
//!   as those of another program, which clears what was typed. That is safe, but after each fix the next
//!   press would start anew;
//! - whether `GetKeyState` tells Caps Lock right on this thread, which has no window with the focus;
//! - programs that run as administrator, whose keys do not come here.

use super::down::Down;
use super::windows_events::{Meaning, RawKey, buttons, key};
use super::{Held, Input, KeySource};
use crate::Setup;
use crate::vault::{Blank, Protected, RingWriter};
use crate::windows::MessageWindow;
use deck_core::keys::Key;
use flume::{Receiver, Sender};
use std::cell::RefCell;
use std::io;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState, VK_CAPITAL};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DispatchMessageW, GetMessageW, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    WM_APP, WM_INPUT,
};

/// Tells the thread to look at its orders.
const WM_ORDERS: u32 = WM_APP + 1;
const PATIENCE: Duration = Duration::from_secs(2);

enum Order {
    Pause(Sender<()>),
    Resume(Sender<io::Result<bool>>),
    CatchUp(Sender<()>),
    Stop,
}

/// The source. Its thread lives from [`KeySource::start`] to [`KeySource::stop`].
#[derive(Default)]
pub(super) struct RawInput {
    thread: Option<Handle>,
    is_reading: bool,
}

struct Handle {
    orders: Sender<Order>,
    /// The window of the thread, as a number.
    window: usize,
    down: Arc<AtomicUsize>,
    thread: JoinHandle<()>,
}

impl Handle {
    fn wake(&self) {
        // SAFETY: a window that is gone only makes it fail.
        unsafe { PostMessageW(self.window as HWND, WM_ORDERS, 0, 0) };
    }

    fn ask<T>(&self, order: impl FnOnce(Sender<T>) -> Order) -> Option<T> {
        let (reply, answer) = flume::bounded(1);
        self.orders.send(order(reply)).ok()?;
        self.wake();
        answer.recv_timeout(PATIENCE).ok()
    }
}

impl KeySource for RawInput {
    fn access(&self) -> Result<(), Setup> {
        // Every program may ask for it.
        Ok(())
    }

    fn start(&mut self, ring: RingWriter) -> Result<(), Setup> {
        self.stop();
        let refused = |_| Setup::NoProtectedMemory;
        let (down, raw) = (
            Protected::new().map_err(refused)?,
            Protected::new().map_err(refused)?,
        );
        let count = Arc::new(AtomicUsize::new(0));
        let state = State {
            ring,
            down,
            raw,
            count: count.clone(),
            is_reading: false,
        };
        let (orders, inbox) = flume::unbounded();
        let (ready, started) = flume::bounded(1);
        let thread = std::thread::Builder::new()
            .name("typing-windows".into())
            .spawn(move || run(state, &inbox, &ready))
            .map_err(|error| Setup::from_error(&error))?;
        let window = started.recv().unwrap_or_else(|_| {
            let error = io::Error::other("the thread that reads the keyboard has ended");
            Err(error)
        });
        self.thread = Some(Handle {
            orders,
            window: window.map_err(|error| Setup::from_error(&error))?,
            down: count,
            thread,
        });
        Ok(())
    }

    fn pause(&mut self) {
        self.is_reading = false;
        if let Some(thread) = &self.thread
            && thread.ask(Order::Pause).is_none()
        {
            // It does not answer, so nobody knows what it still does.
            self.stop();
        }
    }

    fn resume(&mut self) -> Result<Held, Setup> {
        let thread = self.thread.as_ref();
        let answer = thread.and_then(|thread| thread.ask(Order::Resume));
        let gone = || io::Error::other("the thread that reads the keyboard has ended");
        let caps_lock = answer.unwrap_or_else(|| Err(gone()));
        let caps_lock = caps_lock.map_err(|error| Setup::from_error(&error))?;
        self.is_reading = true;
        let modifiers = Key::all().filter(|key| key.as_modifier().is_some());
        Ok(Held {
            modifiers: modifiers.filter(|key| is_down(*key)).collect(),
            caps_lock: Some(caps_lock),
        })
    }

    fn catch_up(&mut self) {
        if let Some(thread) = &self.thread {
            thread.ask(Order::CatchUp);
        }
    }

    fn stop(&mut self) {
        self.is_reading = false;
        if let Some(thread) = self.thread.take() {
            let _ = thread.orders.send(Order::Stop);
            thread.wake();
            let _ = thread.thread.join();
        }
    }

    fn any_key_down(&self) -> Result<bool, Setup> {
        Ok(match &self.thread {
            Some(thread) if self.is_reading => {
                // What was held before the reading began is not counted there.
                thread.down.load(Ordering::SeqCst) > 0
                    || Key::all().any(|key| key.as_modifier().is_some() && is_down(key))
            }
            _ => Key::all().any(is_down),
        })
    }

    /// The keyboard itself repeats, so everybody gets the same repetitions.
    fn counts_repeats(&self) -> bool {
        true
    }
}

fn is_down(key: Key) -> bool {
    let Some(vk) = key.to_windows_vk() else {
        return false;
    };
    // SAFETY: takes a number and only answers.
    unsafe { GetAsyncKeyState(vk.into()) < 0 }
}

/// Room for one event of a keyboard or a mouse.
#[repr(C, align(8))]
struct Raw([u8; size_of::<RAWINPUT>()]);

impl Blank for Raw {
    const BLANK: Self = Self([0; size_of::<RAWINPUT>()]);
}

struct State {
    ring: RingWriter,
    down: Protected<Down>,
    raw: Protected<Raw>,
    count: Arc<AtomicUsize>,
    is_reading: bool,
}

thread_local! {
    /// Where the window finds it. It runs in the loop below, when nothing else uses it.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(run: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

fn run(state: State, orders: &Receiver<Order>, ready: &Sender<io::Result<usize>>) {
    let window = match MessageWindow::new("RizzyDeckTyping", Some(on_message)) {
        Ok(window) => window,
        Err(error) => return drop(ready.send(Err(error))),
    };
    STATE.set(Some(state));
    let _ = ready.send(Ok(window.handle() as usize));
    let mut message = MSG::default();
    // SAFETY: `message` is valid for writes, and the messages of this thread are handled by the window's
    // procedure below.
    while unsafe { GetMessageW(&raw mut message, null_mut(), 0, 0) } > 0 {
        if message.message != WM_ORDERS {
            // SAFETY: a message that was just received.
            unsafe { DispatchMessageW(&raw const message) };
            continue;
        }
        let mut is_over = false;
        for order in orders.try_iter() {
            match order {
                Order::Pause(reply) => {
                    pause(&window);
                    let _ = reply.send(());
                }
                Order::Resume(reply) => drop(reply.send(resume(&window))),
                Order::CatchUp(reply) => {
                    take_waiting(&window, true);
                    let _ = reply.send(());
                }
                Order::Stop => is_over = true,
            }
        }
        if is_over || orders.is_disconnected() {
            break;
        }
    }
    pause(&window);
    STATE.set(None);
}

/// Events that wait: worked on, or thrown away.
fn take_waiting(window: &MessageWindow, is_wanted: bool) {
    let mut message = MSG::default();
    // SAFETY: `message` is valid for writes, and the window is ours.
    while unsafe {
        PeekMessageW(
            &raw mut message,
            window.handle(),
            WM_INPUT,
            WM_INPUT,
            PM_REMOVE,
        )
    } != 0
    {
        if is_wanted {
            // SAFETY: a message that was just received.
            unsafe { DispatchMessageW(&raw const message) };
        }
    }
}

/// Asks for the events of all keyboards and mice, or gives that back.
fn register(window: Option<&MessageWindow>) -> io::Result<()> {
    const GENERIC: u16 = 1;
    const MOUSE: u16 = 2;
    const KEYBOARD: u16 = 6;
    let device = |usage| RAWINPUTDEVICE {
        usUsagePage: GENERIC,
        usUsage: usage,
        dwFlags: match window {
            Some(_) => RIDEV_INPUTSINK,
            None => RIDEV_REMOVE,
        },
        // It has to be null to give it back.
        hwndTarget: window.map_or(null_mut(), MessageWindow::handle),
    };
    let devices = [device(KEYBOARD), device(MOUSE)];
    // SAFETY: the pointer, the count and the size describe `devices`.
    let is_done = unsafe {
        RegisterRawInputDevices(
            devices.as_ptr(),
            devices.len() as u32,
            size_of::<RAWINPUTDEVICE>() as u32,
        )
    };
    match is_done {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

fn pause(window: &MessageWindow) {
    // If nothing was registered this fails, which is as good.
    let _ = register(None);
    with_state(|state| state.is_reading = false);
    take_waiting(window, false);
    with_state(|state| {
        state.down.wipe();
        state.raw.wipe();
        state.count.store(0, Ordering::SeqCst);
    });
}

/// Returns whether Caps Lock is on.
fn resume(window: &MessageWindow) -> io::Result<bool> {
    pause(window);
    with_state(|state| state.is_reading = true);
    register(Some(window))?;
    // SAFETY: takes a number and only answers.
    Ok(unsafe { GetKeyState(VK_CAPITAL.into()) } & 1 != 0)
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    if message == WM_INPUT {
        with_state(|state| state.input(second as HRAWINPUT));
    }
    // SAFETY: the same arguments. For WM_INPUT it cleans up.
    unsafe { DefWindowProcW(window, message, first, second) }
}

impl State {
    fn input(&mut self, handle: HRAWINPUT) {
        if !self.is_reading {
            return;
        }
        let mut size = size_of::<Raw>() as u32;
        let raw: *mut Raw = &mut *self.raw;
        // SAFETY: the pointer and `size` describe our memory.
        let length = unsafe {
            GetRawInputData(
                handle,
                RID_INPUT,
                raw.cast(),
                &raw mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if length == u32::MAX || (length as usize) < size_of::<RAWINPUTHEADER>() {
            self.ring.push(Input::Lost);
            return;
        }
        // SAFETY: the memory is large enough and aligned, and Windows has written an event into it, all
        // of whose fields are plain numbers.
        let event = unsafe { &*raw.cast::<RAWINPUT>() };
        let has_device = !event.header.hDevice.is_null();
        match event.header.dwType {
            RIM_TYPEKEYBOARD => {
                // SAFETY: the type says which of the fields it is.
                let keyboard = unsafe { event.data.keyboard };
                self.key(RawKey {
                    make: keyboard.MakeCode,
                    flags: keyboard.Flags,
                    vk: keyboard.VKey,
                    extra: keyboard.ExtraInformation,
                    has_device,
                });
            }
            RIM_TYPEMOUSE => {
                // SAFETY: as above, and both forms of the buttons are plain numbers.
                let (flags, extra) = unsafe {
                    let mouse = event.data.mouse;
                    (
                        mouse.Anonymous.Anonymous.usButtonFlags,
                        mouse.ulExtraInformation,
                    )
                };
                for number in buttons(flags, extra) {
                    self.ring.push(match number {
                        1..=3 => Input::Click,
                        number => Input::Side(number),
                    });
                }
            }
            _ => {}
        }
        self.raw.wipe();
    }

    fn key(&mut self, raw: RawKey) {
        let input = match key(raw) {
            Meaning::Nothing => return,
            Meaning::Foreign => Input::Key {
                code: Key::Space.into(),
                down: true,
                repeat: false,
                foreign: true,
            },
            Meaning::Key { code, down } => {
                let Some(key) = code.key() else { return };
                let is_change = self.down.set(key, down);
                self.count.store(self.down.count(), Ordering::SeqCst);
                Input::Key {
                    code,
                    down,
                    repeat: down && !is_change,
                    foreign: false,
                }
            }
        };
        self.ring.push(input);
    }
}
