//! The keyboard layouts of Windows. Not run on Windows yet; it compiles for it.
//!
//! Every thread has a layout of its own, so the active one is that of the window with the focus, and
//! switching means to ask that window. Programs may refuse, and those that run as administrator do not
//! hear the question of a program that does not. Console windows belong to a thread that tells no
//! layout, so there it is not known.
//!
//! The tables are read with a flag that leaves the state of dead keys alone (Windows 10 1607 and later),
//! so nobody's typing is disturbed.

use super::dead::mark_of_accent;
use super::{LayoutBackend, LayoutEvents};
use crate::error::{InputError, Result};
use deck_core::keys::{Key, Modifiers};
use deck_layout::{Kind, Language, Layout, LayoutId, Level, Out, Table};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM};
use windows_sys::Win32::Globalization::{
    GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SENGLISHDISPLAYNAME,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, GetKeyboardLayoutList, HKL, MAPVK_VSC_TO_VK_EX,
    MapVirtualKeyExW, ToUnicodeEx, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId, PostMessageW,
    WM_INPUTLANGCHANGEREQUEST,
};

/// How long an application may take to follow.
const PATIENCE: Duration = Duration::from_millis(200);
/// How often [`Windows::watch`] looks.
const INTERVAL: Duration = Duration::from_millis(250);
/// The flag of `ToUnicodeEx` that keeps the state of dead keys as it is.
const KEEP_STATE: u32 = 1 << 2;
const DOWN: u8 = 0x80;
const LAYOUTS: &str = r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts";

/// The layouts of the user's input languages.
pub(super) struct Windows;

/// A handle of a layout as a number: the language below, the layout above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Handle(usize);

impl Handle {
    fn raw(self) -> HKL {
        self.0 as HKL
    }

    /// The language that is written with it.
    fn language(self) -> u16 {
        self.0 as u16
    }

    /// Which layout it is: the number of its language, or `0xf…` and the number of a variant.
    fn device(self) -> u16 {
        (self.0 >> 16) as u16
    }

    /// Whether a program composes the text. Windows hides that program behind an ordinary layout, so
    /// the language decides: Chinese, Japanese and Korean.
    fn is_input_method(self) -> bool {
        matches!(self.language() & 0x3ff, 0x04 | 0x11 | 0x12)
    }
}

fn handles() -> Result<Vec<Handle>> {
    // SAFETY: with a length of 0 the function only counts.
    let count = unsafe { GetKeyboardLayoutList(0, std::ptr::null_mut()) };
    let mut list: Vec<HKL> = vec![std::ptr::null_mut(); count.max(0) as usize];
    // SAFETY: the list has room for `count` handles.
    let count = unsafe { GetKeyboardLayoutList(count.max(0), list.as_mut_ptr()) };
    if count <= 0 {
        let error = std::io::Error::last_os_error();
        return Err(InputError::os("listing the keyboard layouts", error));
    }
    list.truncate(count as usize);
    Ok(list
        .into_iter()
        .map(|handle| Handle(handle as usize))
        .collect())
}

/// The window that gets the keys, and its thread.
fn focus() -> Option<(HWND, u32)> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..GUITHREADINFO::default()
    };
    // SAFETY: `info` is valid for writes and has its size. Thread 0 is the one in front.
    if unsafe { GetGUIThreadInfo(0, &mut info) } == 0 {
        return None;
    }
    let window = [info.hwndFocus, info.hwndActive]
        .into_iter()
        .find(|window| !window.is_null())?;
    // SAFETY: the process is not asked for. A window that is gone gives 0.
    let thread = unsafe { GetWindowThreadProcessId(window, std::ptr::null_mut()) };
    (thread != 0).then_some((window, thread))
}

/// The layout of the focused window. `None` if nothing has the focus, or for a console.
fn focused_layout() -> Option<Handle> {
    let (_, thread) = focus()?;
    // SAFETY: no pointers.
    let handle = Handle(unsafe { GetKeyboardLayout(thread) } as usize);
    (handle.0 != 0).then_some(handle)
}

fn position(handles: &[Handle], wanted: Option<Handle>) -> Option<usize> {
    handles.iter().position(|handle| Some(*handle) == wanted)
}

/// Text that a function writes into a buffer, with a zero at the end. It returns the length with it.
fn read_text(read: impl FnOnce(*mut u16, i32) -> i32) -> Option<String> {
    let mut buffer = [0u16; 256];
    let length = read(buffer.as_mut_ptr(), buffer.len() as i32);
    (length > 1).then(|| String::from_utf16_lossy(&buffer[..length as usize - 1]))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The name of a language, such as `en-US`.
fn locale_name(language: u16) -> Option<String> {
    // SAFETY: the function writes at most as many units as it is told.
    read_text(|buffer, length| unsafe { LCIDToLocaleName(language.into(), buffer, length, 0) })
}

/// The name of a language for people, such as "English (United States)".
fn display_name(locale: &str) -> Option<String> {
    let locale = wide(locale);
    // SAFETY: the name ends with a zero, and the function writes at most as many units as it is told.
    read_text(|buffer, length| unsafe {
        GetLocaleInfoEx(locale.as_ptr(), LOCALE_SENGLISHDISPLAYNAME, buffer, length)
    })
}

/// A text in the registry about a layout.
fn registered(layout: &str, value: &str) -> Option<String> {
    let (key, value) = (wide(&format!(r"{LAYOUTS}\{layout}")), wide(value));
    let mut buffer = [0u16; 256];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: both names end with a zero, and the buffer has `size` bytes. The function puts a zero at
    // the end of the text.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let text = buffer.split(|unit| *unit == 0).next()?;
    (status == ERROR_SUCCESS && !text.is_empty()).then(|| String::from_utf16_lossy(text))
}

/// The names of all layouts that Windows has, such as `00020409`.
fn registered_layouts() -> Vec<String> {
    let mut key: HKEY = std::ptr::null_mut();
    let path = wide(LAYOUTS);
    // SAFETY: the path ends with a zero, and `key` is valid for writes.
    let status = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) };
    if status != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut names = Vec::new();
    loop {
        let mut buffer = [0u16; 64];
        let mut length = buffer.len() as u32;
        // SAFETY: the key is open, the buffer has `length` units, and the rest may be null.
        let status = unsafe {
            RegEnumKeyExW(
                key,
                names.len() as u32,
                buffer.as_mut_ptr(),
                &mut length,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buffer[..length as usize]));
    }
    // SAFETY: the key was opened above and is not used again.
    unsafe { RegCloseKey(key) };
    names
}

/// The name in the registry of the layout behind a handle, such as `00020409`.
fn registry_name(handle: Handle) -> Option<String> {
    let device = handle.device();
    if device & 0xf000 != 0xf000 {
        return Some(format!("{device:08x}"));
    }
    // Variants have a number of their own in the registry.
    let id = device & 0xfff;
    registered_layouts().into_iter().find(|name| {
        let found = registered(name, "Layout Id");
        found.is_some_and(|text| u16::from_str_radix(text.trim(), 16) == Ok(id))
    })
}

fn layout(handle: Handle) -> Layout {
    let language = handle.language();
    let locale = locale_name(language).unwrap_or_else(|| format!("{language:04x}"));
    let registry = registry_name(handle);
    // Most languages have one usual layout, whose number is that of the language.
    let is_usual = handle.device() == language;
    let variant = match &registry {
        _ if is_usual => "",
        Some(registry) => registry,
        None => "unknown",
    };
    let mut name = display_name(&locale).unwrap_or_else(|| locale.clone());
    if !is_usual
        && let Some(text) = registry
            .as_deref()
            .and_then(|it| registered(it, "Layout Text"))
    {
        name = format!("{name}, {text}");
    }
    Layout {
        id: LayoutId::with_variant(&locale, variant),
        name,
        languages: Language::parse(&locale).into_iter().collect(),
        kind: if handle.is_input_method() {
            Kind::InputMethod
        } else {
            Kind::Table(table(handle))
        },
    }
}

fn table(handle: Handle) -> Table {
    let mut table = Table::default();
    for level in [Level::Plain, Level::Shift, Level::AltGr, Level::ShiftAltGr] {
        let mut keys = [0u8; 256];
        if level.shift() {
            keys[usize::from(VK_SHIFT)] = DOWN;
        }
        if level.alt_gr() {
            // Windows has no AltGr but these two.
            keys[usize::from(VK_CONTROL)] = DOWN;
            keys[usize::from(VK_MENU)] = DOWN;
        }
        for key in Key::all().filter(|key| Table::covers(*key)) {
            if let Some(out) = out(key, &keys, handle) {
                table.insert(key, level, out);
            }
        }
    }
    table
}

/// What a key types while others are down.
fn out(key: Key, keys: &[u8; 256], handle: Handle) -> Option<Out> {
    let (code, extended) = key.to_windows_scancode()?;
    let code = u32::from(code) | if extended { 0xe000 } else { 0 };
    // SAFETY: no pointers.
    let vk = unsafe { MapVirtualKeyExW(code, MAPVK_VSC_TO_VK_EX, handle.raw()) };
    if vk == 0 {
        return None;
    }
    let mut buffer = [0u16; 16];
    // SAFETY: there are 256 keys, and the buffer has the length that is given.
    let count = unsafe {
        ToUnicodeEx(
            vk,
            code,
            keys.as_ptr(),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
            KEEP_STATE,
            handle.raw(),
        )
    };
    typed(count, &buffer)
}

/// Reads the answer of `ToUnicodeEx`: a negative number means a dead key, whose accent is in the buffer.
fn typed(count: i32, buffer: &[u16]) -> Option<Out> {
    if count < 0 {
        let accent = char::decode_utf16(buffer.iter().copied()).next()?.ok()?;
        return mark_of_accent(accent).map(Out::Dead);
    }
    let text = String::from_utf16_lossy(buffer.get(..count as usize)?);
    let is_text = !text.is_empty() && !text.chars().any(char::is_control);
    is_text.then(|| Out::Text(text.into()))
}

/// The modifiers that are down.
pub(super) fn held_modifiers() -> Modifiers {
    // SAFETY: no pointers. The highest bit says that the key is down.
    let is_down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.into()) } < 0;
    Modifiers::new(
        is_down(VK_CONTROL),
        is_down(VK_SHIFT),
        is_down(VK_MENU),
        is_down(VK_LWIN) || is_down(VK_RWIN),
    )
}

impl LayoutBackend for Windows {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        let mut layouts: Vec<Layout> = handles()?.into_iter().map(layout).collect();
        deck_layout::add_locales(&mut layouts, &super::locales::locales());
        Ok(layouts)
    }

    fn active(&self) -> Result<Option<usize>> {
        Ok(position(&handles()?, focused_layout()))
    }

    fn activate(&self, index: usize) -> Result<()> {
        let refused = || {
            InputError::service(
                "the focused app",
                "it did not accept the change of the keyboard layout. Programs that run as \
                 administrator do not take it from other apps",
            )
        };
        let wanted = *handles()?.get(index).ok_or_else(refused)?;
        let (window, _) = focus().ok_or_else(refused)?;
        if focused_layout() == Some(wanted) {
            return Ok(());
        }
        // SAFETY: the message carries two numbers. A window that is gone makes the call fail.
        let sent =
            unsafe { PostMessageW(window, WM_INPUTLANGCHANGEREQUEST, 0, wanted.0 as LPARAM) };
        if sent == 0 {
            return Err(refused());
        }
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            if focused_layout() == Some(wanted) {
                return Ok(());
            }
        }
        Err(refused())
    }

    /// Windows tells a change only to the window whose layout it is.
    fn watch(&self) -> Result<LayoutEvents> {
        super::poll(INTERVAL, || {
            let handles = handles().unwrap_or_default();
            let active = position(&handles, focused_layout());
            (handles, active)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_have_a_language_and_a_layout() {
        let usual = Handle(0x0409_0409);
        assert_eq!((usual.language(), usual.device()), (0x409, 0x409));
        // The upper half is filled up with the sign.
        let variant = Handle(0xffff_ffff_f002_0409u64 as usize);
        assert_eq!((variant.language(), variant.device()), (0x409, 0xf002));
        assert!(Handle(0x0411_0411).is_input_method());
        assert!(!Handle(0x0419_0419).is_input_method());
    }

    #[test]
    fn answers_become_characters() {
        let units = |text: &str| wide(text);
        assert_eq!(typed(1, &units("ф")), Some(Out::Text("ф".into())));
        assert_eq!(typed(2, &units("لا")), Some(Out::Text("لا".into())));
        assert_eq!(typed(-1, &units("´")), Some(Out::Dead('\u{301}')));
        assert_eq!(typed(0, &units("")), None);
        assert_eq!(typed(1, &[1, 0]), None, "Ctrl+A");
    }
}
