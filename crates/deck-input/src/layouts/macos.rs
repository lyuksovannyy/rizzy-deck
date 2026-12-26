//! The keyboard layouts of macOS, which are its input sources. Not run on macOS yet; it compiles for it.
//!
//! macOS stops a program that asks for them on another thread than the main one, so everything here runs
//! there, and the caller waits. The main thread must never wait for such a caller.

use super::dead::mark_of_accent;
use super::{LayoutBackend, LayoutEvent, LayoutEvents};
use crate::error::{InputError, Result};
use deck_core::keys::{Key, Modifiers};
use deck_layout::{Kind, Language, Layout, LayoutId, Level, Out, Table};
use dispatch2::{DispatchQueue, run_on_main};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFData, CFDictionary, CFNotificationCenter, CFNotificationName,
    CFNotificationSuspensionBehavior, CFRetained, CFString, CFType,
};
use objc2_core_graphics::{CGEventFlags, CGEventSource, CGEventSourceStateID};
use std::ffi::c_void;
use std::ptr::NonNull;

const SERVICE: &str = "the input sources";
/// The ids of Apple's layouts start with this.
const PREFIX: &str = "com.apple.keylayout.";

const SHIFT: u32 = 1 << 1;
const OPTION: u32 = 1 << 3;
const ACTION_DOWN: u16 = 0;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceID: &'static CFString;
    static kTISPropertyLocalizedName: &'static CFString;
    static kTISPropertyInputSourceLanguages: &'static CFString;
    static kTISPropertyInputSourceCategory: &'static CFString;
    static kTISPropertyInputSourceIsSelectCapable: &'static CFString;
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    static kTISCategoryKeyboardInputSource: &'static CFString;
    static kTISNotifySelectedKeyboardInputSourceChanged: &'static CFString;
    static kTISNotifyEnabledKeyboardInputSourcesChanged: &'static CFString;

    fn TISCreateInputSourceList(
        properties: Option<&CFDictionary>,
        include_all_installed: u8,
    ) -> Option<NonNull<CFArray>>;
    fn TISCopyCurrentKeyboardInputSource() -> Option<NonNull<CFType>>;
    fn TISGetInputSourceProperty(source: &CFType, key: &CFString) -> Option<NonNull<CFType>>;
    fn TISSelectInputSource(source: &CFType) -> i32;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const u8,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        room: usize,
        length: *mut usize,
        text: *mut u16,
    ) -> i32;
}

/// The input sources that are switched on.
pub(super) struct InputSources;

/// An input source. Only for the main thread.
struct Source(CFRetained<CFType>);

impl Source {
    fn property(&self, key: &CFString) -> Option<CFRetained<CFType>> {
        // SAFETY: `self.0` is an input source. The property belongs to it, so it is retained here.
        unsafe { TISGetInputSourceProperty(&self.0, key).map(|value| CFRetained::retain(value)) }
    }

    fn text(&self, key: &CFString) -> Option<String> {
        Some(self.property(key)?.downcast_ref::<CFString>()?.to_string())
    }

    fn id(&self) -> String {
        // SAFETY: a constant of the framework.
        self.text(unsafe { kTISPropertyInputSourceID })
            .unwrap_or_default()
    }

    /// Whether it is a layout or an input method that can be selected, and not, say, the emoji picker.
    fn is_keyboard(&self) -> bool {
        // SAFETY: constants of the framework.
        let (category, keyboard, selectable) = unsafe {
            (
                kTISPropertyInputSourceCategory,
                kTISCategoryKeyboardInputSource,
                kTISPropertyInputSourceIsSelectCapable,
            )
        };
        let can_select = self.property(selectable);
        self.text(category) == Some(keyboard.to_string())
            && can_select.is_some_and(|value| {
                value
                    .downcast_ref::<CFBoolean>()
                    .is_some_and(CFBoolean::as_bool)
            })
    }

    /// The language that it is meant for. macOS lists others that can be typed with it after that, which
    /// are dozens for the US layout.
    fn language(&self) -> Option<Language> {
        // SAFETY: a constant of the framework.
        let languages = self.property(unsafe { kTISPropertyInputSourceLanguages })?;
        let languages = languages.downcast_ref::<CFArray>()?;
        // SAFETY: the property is an array of strings.
        let languages = unsafe { languages.cast_unchecked::<CFString>() };
        Language::parse(&languages.get(0)?.to_string())
    }

    fn describe(&self) -> Layout {
        let id = self.id();
        // SAFETY: constants of the framework.
        let (name, data) = unsafe { (kTISPropertyLocalizedName, kTISPropertyUnicodeKeyLayoutData) };
        let short = id.strip_prefix(PREFIX).unwrap_or(&id);
        // Input methods have no such data.
        let data = self.property(data);
        let table = data.and_then(|data| Some(table(data.downcast_ref::<CFData>()?)));
        Layout {
            id: LayoutId::new(short),
            name: self.text(name).unwrap_or_else(|| short.to_owned()),
            languages: self.language().into_iter().collect(),
            kind: table.map_or(Kind::InputMethod, Kind::Table),
        }
    }
}

/// The sources in the order of the system. Only for the main thread.
fn sources() -> Vec<Source> {
    // SAFETY: "Create" functions return an object that the caller owns, or null.
    let list = unsafe {
        TISCreateInputSourceList(None, 0).map(|list| CFRetained::<CFArray>::from_raw(list))
    };
    let Some(list) = list else {
        return Vec::new();
    };
    // SAFETY: the array has input sources, which are objects of Core Foundation.
    let list = unsafe { list.cast_unchecked::<CFType>() };
    let sources = list.iter().map(Source);
    sources.filter(Source::is_keyboard).collect()
}

/// The place of the selected source. Only for the main thread.
fn selected(sources: &[Source]) -> Option<usize> {
    // SAFETY: "Copy" functions return an object that the caller owns, or null.
    let current = unsafe { Source(CFRetained::from_raw(TISCopyCurrentKeyboardInputSource()?)) };
    let id = current.id();
    sources.iter().position(|source| source.id() == id)
}

fn table(data: &CFData) -> Table {
    let mut table = Table::default();
    // SAFETY: no arguments.
    let keyboard = unsafe { LMGetKbdType() }.into();
    for level in [Level::Plain, Level::Shift, Level::AltGr, Level::ShiftAltGr] {
        let held = if level.shift() { SHIFT } else { 0 } | if level.alt_gr() { OPTION } else { 0 };
        for key in Key::all().filter(|key| Table::covers(*key)) {
            if let Some(out) = key
                .to_macos()
                .and_then(|code| out(data, code, held, keyboard))
            {
                table.insert(key, level, out);
            }
        }
    }
    table
}

/// What a key types.
fn out(data: &CFData, code: u16, held: u32, keyboard: u32) -> Option<Out> {
    let mut dead = 0;
    let text = translate(data, code, held, keyboard, &mut dead)?;
    if dead == 0 {
        let is_text = !text.is_empty() && !text.chars().any(char::is_control);
        return is_text.then(|| Out::Text(text.into()));
    }
    // A dead key types nothing. The space bar after it gives its accent.
    let space = Key::Space.to_macos()?;
    let accent = translate(data, space, 0, keyboard, &mut dead)?;
    accent
        .chars()
        .next()
        .and_then(mark_of_accent)
        .map(Out::Dead)
}

fn translate(data: &CFData, code: u16, held: u32, keyboard: u32, dead: &mut u32) -> Option<String> {
    let mut text = [0u16; 8];
    let mut length = 0;
    // SAFETY: the data is the layout of an input source and outlives the call. The state, the length and
    // the text are valid for writes, and the text has the room that is given.
    let status = unsafe {
        UCKeyTranslate(
            data.byte_ptr(),
            code,
            ACTION_DOWN,
            held,
            keyboard,
            0,
            dead,
            text.len(),
            &mut length,
            text.as_mut_ptr(),
        )
    };
    (status == 0).then(|| String::from_utf16_lossy(&text[..length.min(text.len())]))
}

/// The modifiers that are down.
pub(super) fn held_modifiers() -> Modifiers {
    let flags = CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState);
    let has = |flag| flags.contains(flag);
    Modifiers::new(
        has(CGEventFlags::MaskControl),
        has(CGEventFlags::MaskShift),
        has(CGEventFlags::MaskAlternate),
        has(CGEventFlags::MaskCommand),
    )
}

impl LayoutBackend for InputSources {
    fn name(&self) -> &'static str {
        "input-sources"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        let mut layouts: Vec<Layout> =
            run_on_main(|_| sources().iter().map(Source::describe).collect());
        if layouts.is_empty() {
            return Err(InputError::service(SERVICE, "macOS lists none"));
        }
        deck_layout::add_locales(&mut layouts, &super::locales::locales());
        Ok(layouts)
    }

    fn active(&self) -> Result<Option<usize>> {
        Ok(run_on_main(|_| selected(&sources())))
    }

    fn activate(&self, index: usize) -> Result<()> {
        let status = run_on_main(|_| {
            let sources = sources();
            // SAFETY: it is an input source, and this is the main thread.
            let status = unsafe { TISSelectInputSource(&sources.get(index)?.0) };
            (status == 0 && selected(&sources) == Some(index)).then_some(())
        });
        status
            .ok_or_else(|| InputError::service(SERVICE, "macOS did not switch the keyboard layout"))
    }

    fn watch(&self) -> Result<LayoutEvents> {
        let (sender, receiver) = flume::unbounded::<LayoutEvent>();
        // The notifications carry this pointer. It is freed once they have ended.
        let observer = Box::into_raw(Box::new(sender)) as usize;
        let is_watching = run_on_main(move |_| {
            let Some(center) = CFNotificationCenter::distributed_center() else {
                return false;
            };
            // SAFETY: constants of the framework.
            let names = unsafe {
                [
                    kTISNotifySelectedKeyboardInputSourceChanged,
                    kTISNotifyEnabledKeyboardInputSourcesChanged,
                ]
            };
            for name in names {
                // SAFETY: the function lives forever, and the observer until it is removed below. The
                // center calls on the thread that asked, which is the main one.
                unsafe {
                    center.add_observer(
                        observer as *const c_void,
                        Some(on_change),
                        Some(name),
                        std::ptr::null(),
                        CFNotificationSuspensionBehavior::DeliverImmediately,
                    );
                }
            }
            true
        });
        let stop = move || {
            // Without waiting, as the main thread may be the one that drops the events, or wait for it.
            DispatchQueue::main().exec_async(move || {
                let observer = observer as *mut flume::Sender<LayoutEvent>;
                if let Some(center) = CFNotificationCenter::distributed_center() {
                    // SAFETY: it is the observer from above, on the thread that gets its calls.
                    unsafe { center.remove_every_observer(observer.cast_const().cast()) };
                }
                // SAFETY: it comes from `Box::into_raw`, and nobody calls with it any more.
                drop(unsafe { Box::from_raw(observer) });
            });
        };
        if !is_watching {
            stop();
            let message = "macOS does not tell when they change";
            return Err(InputError::service(SERVICE, message));
        }
        Ok(LayoutEvents::new(receiver, stop))
    }
}

/// Runs on the main thread, when the user selects another source or changes the list of them.
unsafe extern "C-unwind" fn on_change(
    _: *mut CFNotificationCenter,
    observer: *mut c_void,
    name: *const CFNotificationName,
    _: *const c_void,
    _: *const CFDictionary,
) {
    // SAFETY: it is the sender of `watch`, which lives until its notifications have ended.
    let sender = unsafe { &*observer.cast::<flume::Sender<LayoutEvent>>() };
    // SAFETY: the name is null or a string that lives during the call, and the constant is one of the
    // framework.
    let is_list = unsafe {
        name.as_ref()
            .is_some_and(|name| *name == *kTISNotifyEnabledKeyboardInputSourcesChanged)
    };
    let event = if is_list {
        LayoutEvent::ListChanged
    } else {
        match selected(&sources()) {
            Some(index) => LayoutEvent::Active(index),
            None => LayoutEvent::ListChanged,
        }
    };
    // Nobody may be listening any more.
    let _ = sender.send(event);
}
