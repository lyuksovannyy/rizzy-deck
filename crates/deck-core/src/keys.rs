//! Physical keys, mouse buttons and modifiers, and every platform's codes for them.
//!
//! A [`Key`] is a position on a US keyboard, not the character it types: [`Key::Q`] is the key
//! right of Tab on every layout. One table holds the codes, so every conversion agrees:
//!
//! - Linux evdev codes (`KEY_*`, `BTN_*`). An X11 keycode is the evdev code plus 8.
//! - Windows scan codes, which are positions like [`Key`] itself. Use them in keyboard hooks, for
//!   raw input and to simulate keys (`KEYEVENTF_SCANCODE`).
//! - Windows virtual-key codes, for `RegisterHotKey` and APIs that take nothing else. Windows
//!   assigns the codes of letters and punctuation by the active layout; the ones here are for the
//!   US layout, so on AZERTY the key right of Tab reports `VK_A` and converts to [`Key::A`]. Some
//!   codes are shared by two keys, see [`Key::from_windows_vk_extended`].
//! - macOS virtual keycodes (`kVK_*`), and the separate codes of its media keys.
//! - X11 keysyms and their names, which the XDG GlobalShortcuts portal uses. A keysym depends on
//!   the layout; the ones here are for the US layout.
//!
//! A conversion returns `None` when that platform has no code for the key.

use crate::platform::Platform;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::{BitOr, BitOrAssign};
use std::str::FromStr;

/// Marks a missing code in the table.
const NONE: u16 = u16::MAX;

struct KeyInfo {
    key: Key,
    name: &'static str,
    evdev: u16,
    vk: u16,
    mac: u16,
    keysym: u32,
    keysym_name: &'static str,
}

macro_rules! keys {
    ($($(#[$doc:meta])* $key:ident $name:literal $evdev:tt $vk:tt $mac:tt $keysym:tt $keysym_name:literal;)*) => {
        /// A physical key. Text and serde form is its [`name`](Key::name).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(into = "String", try_from = "String")]
        #[allow(missing_docs)] // The names say it all.
        pub enum Key { $($(#[$doc])* $key,)* }

        /// Indexed by `Key as usize`.
        static TABLE: &[KeyInfo] = &[$(KeyInfo {
            key: Key::$key,
            name: $name,
            evdev: $evdev,
            vk: $vk,
            mac: $mac,
            keysym: $keysym,
            keysym_name: $keysym_name,
        },)*];
    };
}

keys! {
    // key  name  evdev  Windows  macOS  keysym  keysym name
    A "A" 30 0x41 0x00 0x61 "a";
    B "B" 48 0x42 0x0b 0x62 "b";
    C "C" 46 0x43 0x08 0x63 "c";
    D "D" 32 0x44 0x02 0x64 "d";
    E "E" 18 0x45 0x0e 0x65 "e";
    F "F" 33 0x46 0x03 0x66 "f";
    G "G" 34 0x47 0x05 0x67 "g";
    H "H" 35 0x48 0x04 0x68 "h";
    I "I" 23 0x49 0x22 0x69 "i";
    J "J" 36 0x4a 0x26 0x6a "j";
    K "K" 37 0x4b 0x28 0x6b "k";
    L "L" 38 0x4c 0x25 0x6c "l";
    M "M" 50 0x4d 0x2e 0x6d "m";
    N "N" 49 0x4e 0x2d 0x6e "n";
    O "O" 24 0x4f 0x1f 0x6f "o";
    P "P" 25 0x50 0x23 0x70 "p";
    Q "Q" 16 0x51 0x0c 0x71 "q";
    R "R" 19 0x52 0x0f 0x72 "r";
    S "S" 31 0x53 0x01 0x73 "s";
    T "T" 20 0x54 0x11 0x74 "t";
    U "U" 22 0x55 0x20 0x75 "u";
    V "V" 47 0x56 0x09 0x76 "v";
    W "W" 17 0x57 0x0d 0x77 "w";
    X "X" 45 0x58 0x07 0x78 "x";
    Y "Y" 21 0x59 0x10 0x79 "y";
    Z "Z" 44 0x5a 0x06 0x7a "z";
    Digit0 "0" 11 0x30 0x1d 0x30 "0";
    Digit1 "1" 2 0x31 0x12 0x31 "1";
    Digit2 "2" 3 0x32 0x13 0x32 "2";
    Digit3 "3" 4 0x33 0x14 0x33 "3";
    Digit4 "4" 5 0x34 0x15 0x34 "4";
    Digit5 "5" 6 0x35 0x17 0x35 "5";
    Digit6 "6" 7 0x36 0x16 0x36 "6";
    Digit7 "7" 8 0x37 0x1a 0x37 "7";
    Digit8 "8" 9 0x38 0x1c 0x38 "8";
    Digit9 "9" 10 0x39 0x19 0x39 "9";
    F1 "F1" 59 0x70 0x7a 0xffbe "F1";
    F2 "F2" 60 0x71 0x78 0xffbf "F2";
    F3 "F3" 61 0x72 0x63 0xffc0 "F3";
    F4 "F4" 62 0x73 0x76 0xffc1 "F4";
    F5 "F5" 63 0x74 0x60 0xffc2 "F5";
    F6 "F6" 64 0x75 0x61 0xffc3 "F6";
    F7 "F7" 65 0x76 0x62 0xffc4 "F7";
    F8 "F8" 66 0x77 0x64 0xffc5 "F8";
    F9 "F9" 67 0x78 0x65 0xffc6 "F9";
    F10 "F10" 68 0x79 0x6d 0xffc7 "F10";
    F11 "F11" 87 0x7a 0x67 0xffc8 "F11";
    F12 "F12" 88 0x7b 0x6f 0xffc9 "F12";
    F13 "F13" 183 0x7c 0x69 0xffca "F13";
    F14 "F14" 184 0x7d 0x6b 0xffcb "F14";
    F15 "F15" 185 0x7e 0x71 0xffcc "F15";
    F16 "F16" 186 0x7f 0x6a 0xffcd "F16";
    F17 "F17" 187 0x80 0x40 0xffce "F17";
    F18 "F18" 188 0x81 0x4f 0xffcf "F18";
    F19 "F19" 189 0x82 0x50 0xffd0 "F19";
    F20 "F20" 190 0x83 0x5a 0xffd1 "F20";
    F21 "F21" 191 0x84 NONE 0xffd2 "F21";
    F22 "F22" 192 0x85 NONE 0xffd3 "F22";
    F23 "F23" 193 0x86 NONE 0xffd4 "F23";
    F24 "F24" 194 0x87 NONE 0xffd5 "F24";
    Up "Up" 103 0x26 0x7e 0xff52 "Up";
    Down "Down" 108 0x28 0x7d 0xff54 "Down";
    Left "Left" 105 0x25 0x7b 0xff51 "Left";
    Right "Right" 106 0x27 0x7c 0xff53 "Right";
    Home "Home" 102 0x24 0x73 0xff50 "Home";
    End "End" 107 0x23 0x77 0xff57 "End";
    PageUp "PageUp" 104 0x21 0x74 0xff55 "Page_Up";
    PageDown "PageDown" 109 0x22 0x79 0xff56 "Page_Down";
    /// The Help key on old Apple keyboards.
    Insert "Insert" 110 0x2d 0x72 0xff63 "Insert";
    /// Forward delete, not the Mac "delete" key, which is [`Key::Backspace`].
    Delete "Delete" 111 0x2e 0x75 0xffff "Delete";
    Backspace "Backspace" 14 0x08 0x33 0xff08 "BackSpace";
    Enter "Enter" 28 0x0d 0x24 0xff0d "Return";
    Tab "Tab" 15 0x09 0x30 0xff09 "Tab";
    Space "Space" 57 0x20 0x31 0x20 "space";
    Escape "Escape" 1 0x1b 0x35 0xff1b "Escape";
    CapsLock "CapsLock" 58 0x14 0x39 0xffe5 "Caps_Lock";
    PrintScreen "PrintScreen" 99 0x2c NONE 0xff61 "Print";
    ScrollLock "ScrollLock" 70 0x91 NONE 0xff14 "Scroll_Lock";
    Pause "Pause" 119 0x13 NONE 0xff13 "Pause";
    /// The context menu key.
    Menu "Menu" 127 0x5d 0x6e 0xff67 "Menu";
    Minus "Minus" 12 0xbd 0x1b 0x2d "minus";
    Equal "Equal" 13 0xbb 0x18 0x3d "equal";
    BracketLeft "BracketLeft" 26 0xdb 0x21 0x5b "bracketleft";
    BracketRight "BracketRight" 27 0xdd 0x1e 0x5d "bracketright";
    Backslash "Backslash" 43 0xdc 0x2a 0x5c "backslash";
    Semicolon "Semicolon" 39 0xba 0x29 0x3b "semicolon";
    Quote "Quote" 40 0xde 0x27 0x27 "apostrophe";
    Backquote "Backquote" 41 0xc0 0x32 0x60 "grave";
    Comma "Comma" 51 0xbc 0x2b 0x2c "comma";
    Period "Period" 52 0xbe 0x2f 0x2e "period";
    Slash "Slash" 53 0xbf 0x2c 0x2f "slash";
    /// The extra key next to the left Shift on ISO keyboards.
    IntlBackslash "IntlBackslash" 86 0xe2 0x0a 0x3c "less";
    /// The extra key next to the right Shift on Japanese and Brazilian keyboards.
    IntlRo "IntlRo" 89 0xc1 0x5e 0x5f "underscore";
    /// The Yen key on Japanese keyboards.
    IntlYen "IntlYen" 124 NONE 0x5d 0xa5 "yen";
    /// Hangul on Korean keyboards, Kana on Japanese Apple keyboards.
    Lang1 "Lang1" 122 0x15 0x68 0xff31 "Hangul";
    /// Hanja on Korean keyboards, Eisu on Japanese Apple keyboards.
    Lang2 "Lang2" 123 0x19 0x66 0xff34 "Hangul_Hanja";
    /// Clear on Apple keyboards.
    NumLock "NumLock" 69 0x90 0x47 0xff7f "Num_Lock";
    Numpad0 "Numpad0" 82 0x60 0x52 0xffb0 "KP_0";
    Numpad1 "Numpad1" 79 0x61 0x53 0xffb1 "KP_1";
    Numpad2 "Numpad2" 80 0x62 0x54 0xffb2 "KP_2";
    Numpad3 "Numpad3" 81 0x63 0x55 0xffb3 "KP_3";
    Numpad4 "Numpad4" 75 0x64 0x56 0xffb4 "KP_4";
    Numpad5 "Numpad5" 76 0x65 0x57 0xffb5 "KP_5";
    Numpad6 "Numpad6" 77 0x66 0x58 0xffb6 "KP_6";
    Numpad7 "Numpad7" 71 0x67 0x59 0xffb7 "KP_7";
    Numpad8 "Numpad8" 72 0x68 0x5b 0xffb8 "KP_8";
    Numpad9 "Numpad9" 73 0x69 0x5c 0xffb9 "KP_9";
    NumpadAdd "NumpadAdd" 78 0x6b 0x45 0xffab "KP_Add";
    NumpadSubtract "NumpadSubtract" 74 0x6d 0x4e 0xffad "KP_Subtract";
    NumpadMultiply "NumpadMultiply" 55 0x6a 0x43 0xffaa "KP_Multiply";
    NumpadDivide "NumpadDivide" 98 0x6f 0x4b 0xffaf "KP_Divide";
    NumpadDecimal "NumpadDecimal" 83 0x6e 0x41 0xffae "KP_Decimal";
    /// Shares its Windows code with [`Key::Enter`].
    NumpadEnter "NumpadEnter" 96 0x0d 0x4c 0xff8d "KP_Enter";
    NumpadEqual "NumpadEqual" 117 NONE 0x51 0xffbd "KP_Equal";
    NumpadComma "NumpadComma" 121 0xc2 0x5f 0xffac "KP_Separator";
    MediaPlayPause "MediaPlayPause" 164 0xb3 NONE 0x1008ff14 "XF86AudioPlay";
    MediaStop "MediaStop" 166 0xb2 NONE 0x1008ff15 "XF86AudioStop";
    MediaNext "MediaNext" 163 0xb0 NONE 0x1008ff17 "XF86AudioNext";
    MediaPrevious "MediaPrevious" 165 0xb1 NONE 0x1008ff16 "XF86AudioPrev";
    MediaRewind "MediaRewind" 168 NONE NONE 0x1008ff3e "XF86AudioRewind";
    MediaFastForward "MediaFastForward" 208 NONE NONE 0x1008ff97 "XF86AudioForward";
    VolumeUp "VolumeUp" 115 0xaf 0x48 0x1008ff13 "XF86AudioRaiseVolume";
    VolumeDown "VolumeDown" 114 0xae 0x49 0x1008ff11 "XF86AudioLowerVolume";
    VolumeMute "VolumeMute" 113 0xad 0x4a 0x1008ff12 "XF86AudioMute";
    MicMute "MicMute" 248 NONE NONE 0x1008ffb2 "XF86AudioMicMute";
    BrightnessUp "BrightnessUp" 225 NONE NONE 0x1008ff02 "XF86MonBrightnessUp";
    BrightnessDown "BrightnessDown" 224 NONE NONE 0x1008ff03 "XF86MonBrightnessDown";
    BrowserBack "BrowserBack" 158 0xa6 NONE 0x1008ff26 "XF86Back";
    BrowserForward "BrowserForward" 159 0xa7 NONE 0x1008ff27 "XF86Forward";
    BrowserRefresh "BrowserRefresh" 173 0xa8 NONE 0x1008ff73 "XF86Reload";
    BrowserSearch "BrowserSearch" 217 0xaa NONE 0x1008ff1b "XF86Search";
    BrowserHome "BrowserHome" 172 0xac NONE 0x1008ff18 "XF86HomePage";
    LaunchMail "LaunchMail" 155 0xb4 NONE 0x1008ff19 "XF86Mail";
    LaunchMedia "LaunchMedia" 226 0xb5 NONE 0x1008ff32 "XF86AudioMedia";
    LaunchCalculator "LaunchCalculator" 140 0xb7 NONE 0x1008ff1d "XF86Calculator";
    Sleep "Sleep" 142 0x5f NONE 0x1008ff2f "XF86Sleep";
    ControlLeft "ControlLeft" 29 0xa2 0x3b 0xffe3 "Control_L";
    ControlRight "ControlRight" 97 0xa3 0x3e 0xffe4 "Control_R";
    ShiftLeft "ShiftLeft" 42 0xa0 0x38 0xffe1 "Shift_L";
    ShiftRight "ShiftRight" 54 0xa1 0x3c 0xffe2 "Shift_R";
    /// Option on Apple keyboards.
    AltLeft "AltLeft" 56 0xa4 0x3a 0xffe9 "Alt_L";
    AltRight "AltRight" 100 0xa5 0x3d 0xffea "Alt_R";
    /// The Windows, Super or Command key.
    MetaLeft "MetaLeft" 125 0x5b 0x37 0xffeb "Super_L";
    MetaRight "MetaRight" 126 0x5c 0x36 0xffec "Super_R";
}

/// Other spellings [`Key`]'s `FromStr` accepts, lowercase and without separators.
const ALIASES: &[(&str, Key)] = &[
    ("esc", Key::Escape),
    ("return", Key::Enter),
    ("spacebar", Key::Space),
    ("del", Key::Delete),
    ("ins", Key::Insert),
    ("back", Key::Backspace),
    ("pgup", Key::PageUp),
    ("prior", Key::PageUp),
    ("pgdn", Key::PageDown),
    ("pgdown", Key::PageDown),
    ("arrowup", Key::Up),
    ("arrowdown", Key::Down),
    ("arrowleft", Key::Left),
    ("arrowright", Key::Right),
    ("print", Key::PrintScreen),
    ("prtsc", Key::PrintScreen),
    ("prtscn", Key::PrintScreen),
    ("sysrq", Key::PrintScreen),
    ("break", Key::Pause),
    ("caps", Key::CapsLock),
    ("contextmenu", Key::Menu),
    ("apps", Key::Menu),
    ("dash", Key::Minus),
    ("hyphen", Key::Minus),
    ("equals", Key::Equal),
    ("plus", Key::Equal),
    ("lbracket", Key::BracketLeft),
    ("rbracket", Key::BracketRight),
    ("apostrophe", Key::Quote),
    ("grave", Key::Backquote),
    ("backtick", Key::Backquote),
    ("tilde", Key::Backquote),
    ("dot", Key::Period),
    ("-", Key::Minus),
    ("=", Key::Equal),
    ("+", Key::Equal),
    ("[", Key::BracketLeft),
    ("]", Key::BracketRight),
    ("\\", Key::Backslash),
    (";", Key::Semicolon),
    ("'", Key::Quote),
    ("`", Key::Backquote),
    (",", Key::Comma),
    (".", Key::Period),
    ("/", Key::Slash),
    ("numadd", Key::NumpadAdd),
    ("numpadplus", Key::NumpadAdd),
    ("numsub", Key::NumpadSubtract),
    ("numpadminus", Key::NumpadSubtract),
    ("nummult", Key::NumpadMultiply),
    ("numdiv", Key::NumpadDivide),
    ("numdec", Key::NumpadDecimal),
    ("numpadperiod", Key::NumpadDecimal),
    ("numenter", Key::NumpadEnter),
    ("playpause", Key::MediaPlayPause),
    ("mediatrackprevious", Key::MediaPrevious),
    ("mediatracknext", Key::MediaNext),
    ("audiovolumeup", Key::VolumeUp),
    ("audiovolumedown", Key::VolumeDown),
    ("audiovolumemute", Key::VolumeMute),
    ("mute", Key::VolumeMute),
    ("ctrl", Key::ControlLeft),
    ("control", Key::ControlLeft),
    ("lctrl", Key::ControlLeft),
    ("rctrl", Key::ControlRight),
    ("shift", Key::ShiftLeft),
    ("lshift", Key::ShiftLeft),
    ("rshift", Key::ShiftRight),
    ("alt", Key::AltLeft),
    ("option", Key::AltLeft),
    ("lalt", Key::AltLeft),
    ("ralt", Key::AltRight),
    ("altgr", Key::AltRight),
    ("meta", Key::MetaLeft),
    ("super", Key::MetaLeft),
    ("win", Key::MetaLeft),
    ("cmd", Key::MetaLeft),
    ("command", Key::MetaLeft),
    ("lwin", Key::MetaLeft),
    ("superleft", Key::MetaLeft),
    ("rwin", Key::MetaRight),
    ("superright", Key::MetaRight),
];

/// Extra keysyms that mean a key of the table: numpad keys with NumLock off and layout variants.
const KEYSYM_ALIASES: &[(u32, &str, Key)] = &[
    (0xfe20, "ISO_Left_Tab", Key::Tab),
    (0xfe03, "ISO_Level3_Shift", Key::AltRight),
    (0xff95, "KP_Home", Key::Numpad7),
    (0xff96, "KP_Left", Key::Numpad4),
    (0xff97, "KP_Up", Key::Numpad8),
    (0xff98, "KP_Right", Key::Numpad6),
    (0xff99, "KP_Down", Key::Numpad2),
    (0xff9a, "KP_Page_Up", Key::Numpad9),
    (0xff9a, "KP_Prior", Key::Numpad9),
    (0xff9b, "KP_Page_Down", Key::Numpad3),
    (0xff9b, "KP_Next", Key::Numpad3),
    (0xff9c, "KP_End", Key::Numpad1),
    (0xff9d, "KP_Begin", Key::Numpad5),
    (0xff9e, "KP_Insert", Key::Numpad0),
    (0xff9f, "KP_Delete", Key::NumpadDecimal),
    (0xff55, "Prior", Key::PageUp),
    (0xff56, "Next", Key::PageDown),
    (0x1008ff29, "XF86Refresh", Key::BrowserRefresh),
    (0x1008ff31, "XF86AudioPause", Key::MediaPlayPause),
];

/// What the usual key map of Linux makes of F13 to F24 (`symbols/inet`, section "evdev", of
/// xkeyboard-config). F19 and F24 are left as they are. It is the same in X11 and Wayland, for nearly
/// every keyboard and layout.
const LINUX_FUNCTION_KEYS: &[(Key, u32, &str)] = &[
    (Key::F13, 0x1008ff81, "XF86Tools"),
    (Key::F14, 0x1008ff45, "XF86Launch5"),
    (Key::F15, 0x1008ff46, "XF86Launch6"),
    (Key::F16, 0x1008ff47, "XF86Launch7"),
    (Key::F17, 0x1008ff48, "XF86Launch8"),
    (Key::F18, 0x1008ff49, "XF86Launch9"),
    (Key::F20, 0x1008ffb2, "XF86AudioMicMute"),
    (Key::F21, 0x1008ffa9, "XF86TouchpadToggle"),
    (Key::F22, 0x1008ffb0, "XF86TouchpadOn"),
    (Key::F23, 0x1008ffb1, "XF86TouchpadOff"),
];

/// Windows scan codes (set 1) with the extended flag, for the keys where they are not the evdev
/// code. The evdev codes 1 to 88 were taken from the same set.
const WINDOWS_SCANCODES: &[(Key, u16, bool)] = &[
    // Windows swaps the two: Pause has the code NumLock has on the wire.
    (Key::Pause, 0x45, false),
    (Key::NumLock, 0x45, true),
    (Key::NumpadEqual, 0x59, false),
    (Key::F13, 0x64, false),
    (Key::F14, 0x65, false),
    (Key::F15, 0x66, false),
    (Key::F16, 0x67, false),
    (Key::F17, 0x68, false),
    (Key::F18, 0x69, false),
    (Key::F19, 0x6a, false),
    (Key::F20, 0x6b, false),
    (Key::F21, 0x6c, false),
    (Key::F22, 0x6d, false),
    (Key::F23, 0x6e, false),
    (Key::F24, 0x76, false),
    (Key::Lang2, 0x71, false),
    (Key::Lang1, 0x72, false),
    (Key::IntlRo, 0x73, false),
    (Key::IntlYen, 0x7d, false),
    (Key::NumpadComma, 0x7e, false),
    (Key::MediaPrevious, 0x10, true),
    (Key::MediaNext, 0x19, true),
    (Key::NumpadEnter, 0x1c, true),
    (Key::ControlRight, 0x1d, true),
    (Key::VolumeMute, 0x20, true),
    (Key::LaunchCalculator, 0x21, true),
    (Key::MediaPlayPause, 0x22, true),
    (Key::MediaStop, 0x24, true),
    (Key::VolumeDown, 0x2e, true),
    (Key::VolumeUp, 0x30, true),
    (Key::BrowserHome, 0x32, true),
    (Key::NumpadDivide, 0x35, true),
    (Key::PrintScreen, 0x37, true),
    (Key::AltRight, 0x38, true),
    (Key::Home, 0x47, true),
    (Key::Up, 0x48, true),
    (Key::PageUp, 0x49, true),
    (Key::Left, 0x4b, true),
    (Key::Right, 0x4d, true),
    (Key::End, 0x4f, true),
    (Key::Down, 0x50, true),
    (Key::PageDown, 0x51, true),
    (Key::Insert, 0x52, true),
    (Key::Delete, 0x53, true),
    (Key::MetaLeft, 0x5b, true),
    (Key::MetaRight, 0x5c, true),
    (Key::Menu, 0x5d, true),
    (Key::Sleep, 0x5f, true),
    (Key::BrowserSearch, 0x65, true),
    (Key::BrowserRefresh, 0x67, true),
    (Key::BrowserForward, 0x69, true),
    (Key::BrowserBack, 0x6a, true),
    (Key::LaunchMail, 0x6c, true),
    (Key::LaunchMedia, 0x6d, true),
];

/// Media keys on macOS, which arrive as system events with their own codes (`NX_KEYTYPE_*`).
const MACOS_MEDIA: &[(u8, Key)] = &[
    (0, Key::VolumeUp),
    (1, Key::VolumeDown),
    (2, Key::BrightnessUp),
    (3, Key::BrightnessDown),
    (7, Key::VolumeMute),
    (16, Key::MediaPlayPause),
    (17, Key::MediaNext),
    (18, Key::MediaPrevious),
    (19, Key::MediaFastForward),
    (20, Key::MediaRewind),
];

/// A name that is not a key, a mouse button or a modifier.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a known key, mouse button or modifier")]
pub struct ParseKeyError(pub String);

impl Key {
    /// Every key.
    pub fn all() -> impl ExactSizeIterator<Item = Key> + Clone {
        TABLE.iter().map(|info| info.key)
    }

    fn info(self) -> &'static KeyInfo {
        &TABLE[self as usize]
    }

    fn find(matches: impl Fn(&KeyInfo) -> bool) -> Option<Self> {
        TABLE.iter().find(|info| matches(info)).map(|info| info.key)
    }

    /// The stable name used in files, such as "A", "1", "PageUp" or "NumpadAdd".
    pub fn name(self) -> &'static str {
        self.info().name
    }

    /// What is printed on the key, for display: "Esc", "[", "←". Differs from the [name](Self::name).
    pub fn label(self) -> &'static str {
        match self {
            Self::Up => "↑",
            Self::Down => "↓",
            Self::Left => "←",
            Self::Right => "→",
            Self::PageUp => "PgUp",
            Self::PageDown => "PgDn",
            Self::Insert => "Ins",
            Self::Delete => "Del",
            Self::Escape => "Esc",
            Self::CapsLock => "Caps Lock",
            Self::PrintScreen => "PrtSc",
            Self::ScrollLock => "Scroll Lock",
            Self::NumLock => "Num Lock",
            Self::Minus => "-",
            Self::Equal => "=",
            Self::BracketLeft => "[",
            Self::BracketRight => "]",
            Self::Backslash => "\\",
            Self::Semicolon => ";",
            Self::Quote => "'",
            Self::Backquote => "`",
            Self::Comma => ",",
            Self::Period => ".",
            Self::Slash => "/",
            Self::IntlBackslash => "<",
            Self::IntlRo => "Ro",
            Self::IntlYen => "¥",
            Self::Numpad0 => "Num 0",
            Self::Numpad1 => "Num 1",
            Self::Numpad2 => "Num 2",
            Self::Numpad3 => "Num 3",
            Self::Numpad4 => "Num 4",
            Self::Numpad5 => "Num 5",
            Self::Numpad6 => "Num 6",
            Self::Numpad7 => "Num 7",
            Self::Numpad8 => "Num 8",
            Self::Numpad9 => "Num 9",
            Self::NumpadAdd => "Num +",
            Self::NumpadSubtract => "Num -",
            Self::NumpadMultiply => "Num *",
            Self::NumpadDivide => "Num /",
            Self::NumpadDecimal => "Num .",
            Self::NumpadEnter => "Num Enter",
            Self::NumpadEqual => "Num =",
            Self::NumpadComma => "Num ,",
            Self::MediaPlayPause => "Play/Pause",
            Self::MediaStop => "Stop",
            Self::MediaNext => "Next Track",
            Self::MediaPrevious => "Previous Track",
            Self::MediaRewind => "Rewind",
            Self::MediaFastForward => "Fast Forward",
            Self::VolumeUp => "Volume Up",
            Self::VolumeDown => "Volume Down",
            Self::VolumeMute => "Mute",
            Self::MicMute => "Mic Mute",
            Self::BrightnessUp => "Brightness Up",
            Self::BrightnessDown => "Brightness Down",
            Self::BrowserBack => "Browser Back",
            Self::BrowserForward => "Browser Forward",
            Self::BrowserRefresh => "Browser Refresh",
            Self::BrowserSearch => "Browser Search",
            Self::BrowserHome => "Browser Home",
            Self::LaunchMail => "Mail",
            Self::LaunchMedia => "Media Player",
            Self::LaunchCalculator => "Calculator",
            Self::ControlLeft => "Left Ctrl",
            Self::ControlRight => "Right Ctrl",
            Self::ShiftLeft => "Left Shift",
            Self::ShiftRight => "Right Shift",
            Self::AltLeft => "Left Alt",
            Self::AltRight => "Right Alt",
            Self::MetaLeft => "Left Meta",
            Self::MetaRight => "Right Meta",
            other => other.name(),
        }
    }

    /// The Linux input event code (`KEY_*`). Every key has one.
    pub fn to_evdev(self) -> u16 {
        self.info().evdev
    }

    /// The key for a Linux input event code.
    pub fn from_evdev(code: u16) -> Option<Self> {
        Self::find(|info| info.evdev == code)
    }

    /// The Windows scan code (set 1) and whether it is extended (`KEYEVENTF_EXTENDEDKEY`). It names
    /// the position on every layout, so prefer it to [`Self::to_windows_vk`] for simulating keys.
    ///
    /// These are the codes a keyboard hook reports. For [`Key::Pause`] and [`Key::NumLock`] (0x45,
    /// plain and extended) `SendInput` does not take them: simulate those two by virtual key.
    pub fn to_windows_scancode(self) -> Option<(u16, bool)> {
        WINDOWS_SCANCODES
            .iter()
            .find(|(key, ..)| *key == self)
            .map(|(_, code, extended)| (*code, *extended))
            .or_else(|| match self.to_evdev() {
                code @ 1..=88 => Some((code, false)),
                _ => None,
            })
    }

    /// The key for a Windows scan code and the extended flag, as in `KBDLLHOOKSTRUCT` and window
    /// messages. An `0xE0` high byte also counts as the flag.
    ///
    /// `RAWKEYBOARD` has the codes from the wire, where NumLock is `0x45` without the flag and
    /// Pause is `0x1D` with `RI_KEY_E1`; tell these two apart by `VKey` first.
    pub fn from_windows_scancode(code: u16, extended: bool) -> Option<Self> {
        let (code, extended) = match code >> 8 {
            0xe0 => (code & 0xff, true),
            _ => (code, extended),
        };
        match (code, extended) {
            // Hooks mark the right Shift as extended although the keyboard does not.
            (0x36, true) => return Some(Self::ShiftRight),
            // With Alt and with Ctrl held.
            (0x54, false) => return Some(Self::PrintScreen),
            (0x46, true) => return Some(Self::Pause),
            // Older Korean keyboards.
            (0xf1, false) => return Some(Self::Lang2),
            (0xf2, false) => return Some(Self::Lang1),
            _ => {}
        }
        WINDOWS_SCANCODES
            .iter()
            .find(|(_, c, e)| (*c, *e) == (code, extended))
            .map(|(key, ..)| *key)
            .or_else(|| match (code, extended) {
                (1..=88, false) => Self::from_evdev(code),
                _ => None,
            })
    }

    /// The Windows virtual-key code on a US layout. Pass [`Self::is_windows_extended`] along when
    /// simulating.
    ///
    /// [`Key::Enter`] and [`Key::NumpadEnter`] share 0x0d and differ only in that flag, so a table
    /// keyed by the code alone holds one of them.
    pub fn to_windows_vk(self) -> Option<u16> {
        present(self.info().vk)
    }

    /// Whether Windows sends this key with the extended flag (`LLKHF_EXTENDED`,
    /// `KEYEVENTF_EXTENDEDKEY`).
    pub fn is_windows_extended(self) -> bool {
        use Key::*;
        matches!(
            self,
            Up | Down
                | Left
                | Right
                | Home
                | End
                | PageUp
                | PageDown
                | Insert
                | Delete
                | PrintScreen
                | Menu
                | NumLock
                | NumpadDivide
                | NumpadEnter
                | ControlRight
                | AltRight
                | MetaLeft
                | MetaRight
                | MediaPlayPause
                | MediaStop
                | MediaNext
                | MediaPrevious
                | VolumeUp
                | VolumeDown
                | VolumeMute
                | BrowserBack
                | BrowserForward
                | BrowserRefresh
                | BrowserSearch
                | BrowserHome
                | LaunchMail
                | LaunchMedia
                | LaunchCalculator
                | Sleep
        )
    }

    /// The key for a Windows virtual-key code on a US layout, when the extended flag is unknown.
    ///
    /// `VK_RETURN` is then [`Key::Enter`], and the side-less `VK_SHIFT`, `VK_CONTROL` and `VK_MENU`
    /// are the left keys.
    pub fn from_windows_vk(vk: u16) -> Option<Self> {
        match vk {
            0x10 => Some(Self::ShiftLeft),
            0x11 => Some(Self::ControlLeft),
            0x12 => Some(Self::AltLeft),
            0x0c => Some(Self::Numpad5),
            NONE => None,
            // Enter comes before NumpadEnter in the table.
            _ => Self::find(|info| info.vk == vk),
        }
    }

    /// The key for a Windows virtual-key code on a US layout and the extended flag of the event.
    /// Also recognizes numpad keys while NumLock is off.
    ///
    /// Raw input and window messages report both Shift keys as `VK_SHIFT` without telling them
    /// apart, which gives [`Key::ShiftLeft`] here. [`Self::from_windows_scancode`] knows the side.
    pub fn from_windows_vk_extended(vk: u16, extended: bool) -> Option<Self> {
        Some(match (vk, extended) {
            (0x0d, true) => Self::NumpadEnter,
            (0x11, true) => Self::ControlRight,
            (0x12, true) => Self::AltRight,
            (0x2d, false) => Self::Numpad0,
            (0x23, false) => Self::Numpad1,
            (0x28, false) => Self::Numpad2,
            (0x22, false) => Self::Numpad3,
            (0x25, false) => Self::Numpad4,
            (0x27, false) => Self::Numpad6,
            (0x24, false) => Self::Numpad7,
            (0x26, false) => Self::Numpad8,
            (0x21, false) => Self::Numpad9,
            (0x2e, false) => Self::NumpadDecimal,
            _ => return Self::from_windows_vk(vk),
        })
    }

    /// The macOS virtual keycode (`kVK_*`).
    pub fn to_macos(self) -> Option<u16> {
        present(self.info().mac)
    }

    /// The key for a macOS virtual keycode.
    pub fn from_macos(code: u16) -> Option<Self> {
        present(code).and_then(|code| Self::find(|info| info.mac == code))
    }

    /// The code macOS uses for this media key in system-defined events (`NX_KEYTYPE_*`), for
    /// simulating it.
    pub fn to_macos_media(self) -> Option<u8> {
        MACOS_MEDIA
            .iter()
            .find(|(_, key)| *key == self)
            .map(|(code, _)| *code)
    }

    /// The media key for an `NX_KEYTYPE_*` code.
    ///
    /// Apple's own keyboards send the fast-forward and rewind codes for the keys that skip tracks,
    /// so these are [`Key::MediaNext`] and [`Key::MediaPrevious`] here.
    pub fn from_macos_media(code: u8) -> Option<Self> {
        match code {
            19 => return Some(Self::MediaNext),
            20 => return Some(Self::MediaPrevious),
            _ => {}
        }
        MACOS_MEDIA
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, key)| *key)
    }

    /// The X11 keysym the key produces without modifiers on a US layout. Every key has one.
    pub fn to_keysym(self) -> u32 {
        self.info().keysym
    }

    /// The key that produces a keysym on a US layout. Uppercase letters and the numpad's
    /// NumLock-off keysyms are recognized too.
    pub fn from_keysym(keysym: u32) -> Option<Self> {
        let keysym = match keysym {
            0x41..=0x5a => keysym + 0x20,
            _ => keysym,
        };
        Self::find(|info| info.keysym == keysym).or_else(|| {
            KEYSYM_ALIASES
                .iter()
                .find(|(code, ..)| *code == keysym)
                .map(|(.., key)| *key)
        })
    }

    /// The keysym's name in `xkbcommon-keysyms.h` without `XKB_KEY_`, such as "Return" or
    /// "XF86AudioPlay". The GlobalShortcuts portal names keys this way.
    pub fn portal_name(self) -> &'static str {
        self.info().keysym_name
    }

    /// The key for a keysym name. Names are case-sensitive except for single letters.
    pub fn from_portal_name(name: &str) -> Option<Self> {
        Self::find(|info| {
            info.keysym_name == name
                || (name.len() == 1 && info.keysym_name.eq_ignore_ascii_case(name))
        })
        .or_else(|| {
            KEYSYM_ALIASES
                .iter()
                .find(|(_, alias, _)| *alias == name)
                .map(|(.., key)| *key)
        })
    }

    /// The X11 keysym that the usual key map of Linux gives the key: [`Self::to_keysym`], but for most
    /// of F13 to F24.
    pub fn to_linux_keysym(self) -> u32 {
        let renamed = LINUX_FUNCTION_KEYS.iter().find(|(key, ..)| *key == self);
        renamed.map_or_else(|| self.to_keysym(), |(_, keysym, _)| *keysym)
    }

    /// The key that a program under Linux hears of by the name of its keysym, in any case: F13 for
    /// "XF86Tools".
    ///
    /// "XF86AudioMicMute" is F20 as well as the microphone key, and nothing in the name tells them
    /// apart. It is taken for F20: X11 gives both the key code of F20, and the desktops take them for one.
    pub fn from_linux_keysym_name(name: &str) -> Option<Self> {
        let renamed = LINUX_FUNCTION_KEYS
            .iter()
            .map(|(key, _, name)| (*key, *name));
        let usual = TABLE.iter().map(|info| (info.key, info.keysym_name));
        let aliases = KEYSYM_ALIASES.iter().map(|(_, name, key)| (*key, *name));
        (renamed.chain(usual).chain(aliases))
            .find(|(_, known)| known.eq_ignore_ascii_case(name))
            .map(|(key, _)| key)
    }

    /// The modifier this key holds down, if it is a modifier key.
    pub fn as_modifier(self) -> Option<Modifiers> {
        match self {
            Self::ControlLeft | Self::ControlRight => Some(Modifiers::CTRL),
            Self::ShiftLeft | Self::ShiftRight => Some(Modifiers::SHIFT),
            Self::AltLeft | Self::AltRight => Some(Modifiers::ALT),
            Self::MetaLeft | Self::MetaRight => Some(Modifiers::META),
            _ => None,
        }
    }

    /// Whether the key types a character by itself: letters, digits, punctuation, space and the
    /// numpad.
    pub fn is_typing(self) -> bool {
        matches!(self.to_keysym(), 0x20..=0xff | 0xffaa..=0xffb9 | 0xffbd)
    }
}

fn present(code: u16) -> Option<u16> {
    (code != NONE).then_some(code)
}

/// Lowercase without the separators people put inside key names ("Page Up", "page_up").
fn normalize(name: &str) -> String {
    let name = name.trim();
    if name.chars().count() == 1 {
        return name.to_ascii_lowercase();
    }
    name.chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

impl FromStr for Key {
    type Err = ParseKeyError;

    /// Accepts [names](Key::name) in any case, common aliases ("Esc", "PgUp", "[") and W3C codes
    /// ("KeyA", "Digit1"). A side-less modifier ("Ctrl") is the left key.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let name = normalize(text);
        let short = name
            .strip_prefix("key")
            .or_else(|| name.strip_prefix("digit"))
            .filter(|rest| rest.len() == 1)
            .unwrap_or(&name);
        Self::find(|info| info.name.eq_ignore_ascii_case(short))
            .or_else(|| {
                ALIASES
                    .iter()
                    .find(|(alias, _)| *alias == name)
                    .map(|(_, key)| *key)
            })
            .ok_or_else(|| ParseKeyError(text.to_owned()))
    }
}

/// A mouse button. Text and serde form is its [`name`](MouseButton::name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum MouseButton {
    /// Button 1.
    Left,
    /// Button 2.
    Right,
    /// Button 3, usually the wheel.
    Middle,
    /// Button 4, the rear thumb button.
    Back,
    /// Button 5, the front thumb button.
    Forward,
    /// Button 6 and up, by number. Use [`MouseButton::from_number`], which never puts one of the
    /// named buttons here.
    Other(u8),
}

impl MouseButton {
    /// The highest button number Linux has a code for.
    const MAX: u8 = 16;

    /// The button people call "Mouse N": 1 left, 2 right, 3 middle, 4 back, 5 forward.
    /// `None` for 0 and above 16.
    pub const fn from_number(number: u8) -> Option<Self> {
        Some(match number {
            1 => Self::Left,
            2 => Self::Right,
            3 => Self::Middle,
            4 => Self::Back,
            5 => Self::Forward,
            6..=Self::MAX => Self::Other(number),
            _ => return None,
        })
    }

    /// The number in "Mouse N".
    pub const fn number(self) -> u8 {
        match self {
            Self::Left => 1,
            Self::Right => 2,
            Self::Middle => 3,
            Self::Back => 4,
            Self::Forward => 5,
            Self::Other(number) => number,
        }
    }

    /// The stable name: "MouseLeft", "MouseRight", "MouseMiddle", then "Mouse4", "Mouse5", ...
    pub fn name(self) -> String {
        match self {
            Self::Left => "MouseLeft".into(),
            Self::Right => "MouseRight".into(),
            Self::Middle => "MouseMiddle".into(),
            other => format!("Mouse{}", other.number()),
        }
    }

    /// The name for display, such as "Left Click" or "Mouse 4".
    pub fn label(self) -> String {
        match self {
            Self::Left => "Left Click".into(),
            Self::Right => "Right Click".into(),
            Self::Middle => "Middle Click".into(),
            other => format!("Mouse {}", other.number()),
        }
    }

    /// The Linux input event code (`BTN_*`); `None` for an out-of-range [`Self::Other`].
    pub fn to_evdev(self) -> Option<u16> {
        matches!(self.number(), 1..=Self::MAX).then(|| 0x110 + u16::from(self.number()) - 1)
    }

    /// The button for a Linux input event code. `BTN_SIDE` is back and `BTN_EXTRA` is forward, as
    /// mice and desktops treat them.
    pub fn from_evdev(code: u16) -> Option<Self> {
        let index = code.checked_sub(0x110)?;
        Self::from_number(u8::try_from(index).ok()?.checked_add(1)?)
    }

    /// The Windows virtual-key code (`VK_LBUTTON`, `VK_XBUTTON1`, ...). Windows knows five buttons.
    pub fn to_windows_vk(self) -> Option<u16> {
        match self.number() {
            1 => Some(1),
            2 => Some(2),
            n @ 3..=5 => Some(u16::from(n) + 1),
            _ => None,
        }
    }

    /// The button for a Windows virtual-key code.
    pub fn from_windows_vk(vk: u16) -> Option<Self> {
        match vk {
            1 => Some(Self::Left),
            2 => Some(Self::Right),
            4 => Some(Self::Middle),
            5 => Some(Self::Back),
            6 => Some(Self::Forward),
            _ => None,
        }
    }

    /// The macOS button number (`CGMouseButton`): 0 left, 1 right, 2 middle, 3 back, 4 forward.
    pub fn to_macos(self) -> Option<u8> {
        self.number().checked_sub(1)
    }

    /// The button for a macOS button number.
    pub fn from_macos(number: u8) -> Option<Self> {
        Self::from_number(number.checked_add(1)?)
    }

    /// The X11 button number: 1 left, 2 middle, 3 right, 8 back, 9 forward. 4 to 7 are the wheel.
    pub fn to_x11(self) -> Option<u8> {
        match self.number() {
            1 => Some(1),
            2 => Some(3),
            3 => Some(2),
            n @ 4..=Self::MAX => Some(n + 4),
            _ => None,
        }
    }

    /// The button for an X11 button number; `None` for the wheel.
    pub fn from_x11(button: u8) -> Option<Self> {
        match button {
            1 => Some(Self::Left),
            2 => Some(Self::Middle),
            3 => Some(Self::Right),
            8.. => Self::from_number(button - 4),
            _ => None,
        }
    }
}

impl fmt::Display for MouseButton {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.name())
    }
}

impl FromStr for MouseButton {
    type Err = ParseKeyError;

    /// Accepts "Mouse4", "Mouse Left", "LeftClick", "MouseBack" and the like, in any case.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let name = normalize(text);
        let button = match name.as_str() {
            "mouseleft" | "leftclick" | "leftmouse" | "lmb" => Some(Self::Left),
            "mouseright" | "rightclick" | "rightmouse" | "rmb" => Some(Self::Right),
            "mousemiddle" | "middleclick" | "middlemouse" | "mmb" => Some(Self::Middle),
            "mouseback" => Some(Self::Back),
            "mouseforward" => Some(Self::Forward),
            other => other
                .strip_prefix("mouse")
                .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|digits| digits.parse().ok())
                .and_then(Self::from_number),
        };
        button.ok_or_else(|| ParseKeyError(text.to_owned()))
    }
}

/// A set of modifier keys, without telling left from right.
///
/// Text and serde form joins the names with "+", such as "Ctrl+Shift"; the empty set is "".
///
/// To follow key events, keep the set of [`Key`]s that are down and collect it:
/// `held.iter().copied().collect::<Modifiers>()`. A `Modifiers` alone cannot do it, because
/// releasing one Ctrl must not clear Ctrl while the other is still held.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Modifiers(u8);

impl Modifiers {
    /// No modifier.
    pub const NONE: Self = Self(0);
    /// Control.
    pub const CTRL: Self = Self(1);
    /// Alt, or Option on macOS.
    pub const ALT: Self = Self(2);
    /// Shift.
    pub const SHIFT: Self = Self(4);
    /// The Windows key, Super, or Command on macOS.
    pub const META: Self = Self(8);

    /// The four modifiers in canonical order with their names.
    const NAMES: [(Self, &'static str); 4] = [
        (Self::CTRL, "Ctrl"),
        (Self::ALT, "Alt"),
        (Self::SHIFT, "Shift"),
        (Self::META, "Meta"),
    ];

    /// The set with these modifiers.
    pub const fn new(ctrl: bool, shift: bool, alt: bool, meta: bool) -> Self {
        Self(ctrl as u8 | (alt as u8) << 1 | (shift as u8) << 2 | (meta as u8) << 3)
    }

    /// Whether Control is in the set.
    pub const fn ctrl(self) -> bool {
        self.contains(Self::CTRL)
    }

    /// Whether Shift is in the set.
    pub const fn shift(self) -> bool {
        self.contains(Self::SHIFT)
    }

    /// Whether Alt is in the set.
    pub const fn alt(self) -> bool {
        self.contains(Self::ALT)
    }

    /// Whether Meta is in the set.
    pub const fn meta(self) -> bool {
        self.contains(Self::META)
    }

    /// Whether the set is empty.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether everything in `other` is in the set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Everything in either set.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The set without what is in `other`.
    #[must_use]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Adds (`on`) or removes the modifiers in `other`.
    pub fn set(&mut self, other: Self, on: bool) {
        *self = if on {
            self.union(other)
        } else {
            self.difference(other)
        };
    }

    /// The modifiers in the set one by one, in the order Ctrl, Alt, Shift, Meta.
    pub fn iter(self) -> impl Iterator<Item = Self> {
        Self::NAMES
            .into_iter()
            .map(|(modifier, _)| modifier)
            .filter(move |modifier| self.contains(*modifier))
    }

    /// The keycaps to draw on `platform`, in the order that platform writes them: "⌃", "⇧" on
    /// macOS, "Win", "Shift" on Windows.
    pub fn parts_for(self, platform: Platform) -> Vec<String> {
        const CTRL: Modifiers = Modifiers::CTRL;
        const ALT: Modifiers = Modifiers::ALT;
        const SHIFT: Modifiers = Modifiers::SHIFT;
        const META: Modifiers = Modifiers::META;
        let names = match platform {
            Platform::MacOs => [(CTRL, "⌃"), (ALT, "⌥"), (SHIFT, "⇧"), (META, "⌘")],
            Platform::Windows => [
                (META, "Win"),
                (CTRL, "Ctrl"),
                (ALT, "Alt"),
                (SHIFT, "Shift"),
            ],
            Platform::Linux => [
                (META, "Super"),
                (CTRL, "Ctrl"),
                (ALT, "Alt"),
                (SHIFT, "Shift"),
            ],
        };
        names
            .into_iter()
            .filter(|(modifier, _)| self.contains(*modifier))
            .map(|(_, name)| name.to_owned())
            .collect()
    }

    /// The text to show on `platform`: "⌃⇧" on macOS, "Win+Shift" on Windows.
    pub fn display_for(self, platform: Platform) -> String {
        self.parts_for(platform)
            .join(crate::shortcut::separator(platform))
    }

    /// The left-hand keys to press for the set, in the order of [`Self::iter`].
    pub fn keys(self) -> impl Iterator<Item = Key> {
        [
            Key::ControlLeft,
            Key::AltLeft,
            Key::ShiftLeft,
            Key::MetaLeft,
        ]
        .into_iter()
        .filter(move |key| key.as_modifier().is_some_and(|m| self.contains(m)))
    }
}

/// The modifiers that a set of held keys amounts to; other keys do not count.
impl FromIterator<Key> for Modifiers {
    fn from_iter<I: IntoIterator<Item = Key>>(keys: I) -> Self {
        keys.into_iter()
            .filter_map(Key::as_modifier)
            .fold(Self::NONE, Self::union)
    }
}

impl BitOr for Modifiers {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

impl BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, other: Self) {
        *self = self.union(other);
    }
}

impl fmt::Display for Modifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut separator = "";
        for (modifier, name) in Self::NAMES {
            if self.contains(modifier) {
                write!(f, "{separator}{name}")?;
                separator = "+";
            }
        }
        Ok(())
    }
}

impl fmt::Debug for Modifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Modifiers({self})")
    }
}

impl FromStr for Modifiers {
    type Err = ParseKeyError;

    /// Accepts the names and aliases of [`Shortcut`](crate::shortcut::Shortcut).
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.trim().is_empty() {
            return Ok(Self::NONE);
        }
        text.split('+').try_fold(Self::NONE, |set, name| {
            crate::shortcut::parse_modifier(name, Platform::current())
                .map(|modifier| set | modifier)
                .ok_or_else(|| ParseKeyError(name.trim().to_owned()))
        })
    }
}

macro_rules! string_conversions {
    ($($type:ty)*) => {$(
        impl From<$type> for String {
            fn from(value: $type) -> Self {
                value.to_string()
            }
        }

        impl TryFrom<String> for $type {
            type Error = ParseKeyError;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                text.parse()
            }
        }
    )*};
}
string_conversions!(Key MouseButton Modifiers);

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_table_is_indexed_by_key_and_has_no_duplicates() {
        fn unique<T: std::hash::Hash + Eq>(items: impl Iterator<Item = T>) -> bool {
            let mut seen = HashSet::new();
            items.into_iter().all(|item| seen.insert(item))
        }
        for (i, info) in TABLE.iter().enumerate() {
            assert_eq!(info.key as usize, i);
        }
        assert!(unique(TABLE.iter().map(|i| i.evdev)));
        assert!(unique(TABLE.iter().filter_map(|i| present(i.mac))));
        assert!(unique(TABLE.iter().map(|i| i.keysym)));
        assert!(unique(TABLE.iter().map(|i| i.keysym_name)));
        assert!(unique(Key::all().map(Key::label)));
        assert!(unique(TABLE.iter().map(|i| i.name.to_ascii_lowercase())));
        let vks = TABLE.iter().filter(|i| i.key != Key::NumpadEnter);
        assert!(unique(vks.filter_map(|i| present(i.vk))));
        assert!(unique(ALIASES.iter().map(|(alias, _)| alias)));
    }

    #[test]
    fn every_key_round_trips_through_every_mapping() {
        for key in Key::all() {
            assert_eq!(key.name().parse(), Ok(key));
            assert_eq!(key.name().to_uppercase().parse(), Ok(key));
            assert_eq!(Key::from_evdev(key.to_evdev()), Some(key));
            assert_eq!(Key::from_keysym(key.to_keysym()), Some(key));
            assert_eq!(Key::from_portal_name(key.portal_name()), Some(key));
            if let Some(vk) = key.to_windows_vk() {
                let extended = key.is_windows_extended();
                assert_eq!(Key::from_windows_vk_extended(vk, extended), Some(key));
                if key != Key::NumpadEnter {
                    assert_eq!(Key::from_windows_vk(vk), Some(key));
                }
            }
            if let Some(code) = key.to_macos() {
                assert_eq!(Key::from_macos(code), Some(key));
            }
            if let Some((code, extended)) = key.to_windows_scancode() {
                assert_eq!(Key::from_windows_scancode(code, extended), Some(key));
                assert_eq!(extended, key.is_windows_extended(), "{key}");
            }
            if let Some(code) = key.to_macos_media() {
                let expected = match key {
                    Key::MediaFastForward => Key::MediaNext,
                    Key::MediaRewind => Key::MediaPrevious,
                    key => key,
                };
                assert_eq!(Key::from_macos_media(code), Some(expected));
            }
            let json = serde_json::to_string(&key).unwrap();
            assert_eq!(serde_json::from_str::<Key>(&json).unwrap(), key);
        }
    }

    #[test]
    fn unknown_codes_have_no_key() {
        assert_eq!(Key::from_evdev(0), None);
        assert_eq!(Key::from_windows_vk(NONE), None);
        assert_eq!(Key::from_windows_vk_extended(NONE, true), None);
        assert_eq!(Key::from_macos(NONE), None);
        assert_eq!(Key::from_keysym(0), None);
        assert_eq!(Key::from_portal_name(""), None);
        assert_eq!(Key::from_portal_name("RETURN"), None);
        assert_eq!(Key::F24.to_macos(), None);
    }

    #[test]
    fn windows_codes_shared_by_two_keys_follow_the_extended_flag() {
        let key = Key::from_windows_vk_extended;
        assert_eq!(key(0x0d, true), Some(Key::NumpadEnter));
        assert_eq!(key(0x0d, false), Some(Key::Enter));
        assert_eq!(key(0x24, true), Some(Key::Home));
        assert_eq!(key(0x24, false), Some(Key::Numpad7));
        assert_eq!(key(0x0c, false), Some(Key::Numpad5));
        assert_eq!(key(0x11, true), Some(Key::ControlRight));
        assert_eq!(key(0x10, true), Some(Key::ShiftLeft));
    }

    #[test]
    fn windows_scancodes_are_positions() {
        for (key, code) in [
            (Key::Q, (0x10, false)),
            (Key::Backslash, (0x2b, false)),
            (Key::ShiftRight, (0x36, false)),
            (Key::Numpad7, (0x47, false)),
            (Key::Home, (0x47, true)),
            (Key::IntlBackslash, (0x56, false)),
            (Key::F12, (0x58, false)),
            (Key::F24, (0x76, false)),
        ] {
            assert_eq!(key.to_windows_scancode(), Some(code), "{key}");
        }
        let missing: Vec<_> = Key::all()
            .filter(|key| key.to_windows_scancode().is_none())
            .collect();
        assert_eq!(
            missing,
            [
                Key::MediaRewind,
                Key::MediaFastForward,
                Key::MicMute,
                Key::BrightnessUp,
                Key::BrightnessDown,
            ]
        );
        let key = Key::from_windows_scancode;
        assert_eq!(key(0x36, true), Some(Key::ShiftRight));
        assert_eq!(key(0xe01d, false), Some(Key::ControlRight));
        assert_eq!(key(0x54, false), Some(Key::PrintScreen));
        // The Shift that keyboards fake around the arrow keys.
        assert_eq!(key(0x2a, true), None);
        assert_eq!(key(0, false), None);
        assert_eq!(key(0x7f, false), None);
        assert_eq!(key(u16::MAX, true), None);
    }

    #[test]
    fn keysyms_with_modifiers_find_the_same_key() {
        assert_eq!(Key::from_keysym('A' as u32), Some(Key::A));
        assert_eq!(Key::from_keysym(0xff95), Some(Key::Numpad7));
        assert_eq!(Key::from_keysym(0xfe20), Some(Key::Tab));
        assert_eq!(Key::from_portal_name("A"), Some(Key::A));
        assert_eq!(Key::from_portal_name("Prior"), Some(Key::PageUp));
    }

    #[test]
    fn linux_has_other_names_for_most_extra_function_keys() {
        for (key, name) in [
            (Key::F12, "F12"),
            (Key::F13, "XF86Tools"),
            (Key::F14, "XF86Launch5"),
            (Key::F15, "XF86Launch6"),
            (Key::F16, "XF86Launch7"),
            (Key::F17, "XF86Launch8"),
            (Key::F18, "XF86Launch9"),
            (Key::F19, "F19"),
            (Key::F20, "XF86AudioMicMute"),
            (Key::F21, "XF86TouchpadToggle"),
            (Key::F22, "XF86TouchpadOn"),
            (Key::F23, "XF86TouchpadOff"),
            (Key::F24, "F24"),
            (Key::MediaPlayPause, "XF86AudioPlay"),
            (Key::Enter, "Return"),
        ] {
            assert_eq!(Key::from_linux_keysym_name(name), Some(key));
            let name = name.to_lowercase();
            assert_eq!(Key::from_linux_keysym_name(&name), Some(key));
        }
        // Where the key map was changed to give the plain names.
        assert_eq!(Key::from_linux_keysym_name("f13"), Some(Key::F13));
        assert_eq!(Key::from_linux_keysym_name("xf86launch0"), None);
        assert_eq!(Key::F15.to_linux_keysym(), 0x1008_ff46);
        assert_eq!(Key::F19.to_linux_keysym(), Key::F19.to_keysym());
        assert_eq!(Key::A.to_linux_keysym(), Key::A.to_keysym());
    }

    #[test]
    fn names_are_forgiving() {
        for (text, key) in [
            ("esc", Key::Escape),
            (" Page Up ", Key::PageUp),
            ("page_down", Key::PageDown),
            ("KeyA", Key::A),
            ("Digit7", Key::Digit7),
            ("-", Key::Minus),
            ("numpad-add", Key::NumpadAdd),
            ("AltGr", Key::AltRight),
        ] {
            assert_eq!(text.parse(), Ok(key), "{text:?}");
        }
        for bad in ["", " ", "key", "keyab", "F25", "é", "Mouse4", "--"] {
            assert!(bad.parse::<Key>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn typing_keys_are_the_ones_that_produce_text() {
        for key in [
            Key::A,
            Key::Digit0,
            Key::Slash,
            Key::Space,
            Key::Numpad5,
            Key::NumpadDivide,
            Key::NumpadEqual,
            Key::IntlYen,
        ] {
            assert!(key.is_typing(), "{key}");
        }
        for key in [
            Key::F1,
            Key::Enter,
            Key::NumpadEnter,
            Key::Up,
            Key::VolumeUp,
            Key::ShiftLeft,
            Key::Lang1,
        ] {
            assert!(!key.is_typing(), "{key}");
        }
    }

    #[test]
    fn mouse_buttons_round_trip() {
        for number in 1..=16 {
            let button = MouseButton::from_number(number).unwrap();
            assert_eq!(button.number(), number);
            assert_eq!(button.name().parse(), Ok(button));
            assert_eq!(format!("mouse {number}").parse(), Ok(button));
            assert_eq!(
                MouseButton::from_evdev(button.to_evdev().unwrap()),
                Some(button)
            );
            assert_eq!(
                MouseButton::from_x11(button.to_x11().unwrap()),
                Some(button)
            );
            assert_eq!(
                MouseButton::from_macos(button.to_macos().unwrap()),
                Some(button)
            );
            match button.to_windows_vk() {
                Some(vk) => assert_eq!(MouseButton::from_windows_vk(vk), Some(button)),
                None => assert!(number > 5),
            }
        }
        assert_eq!(MouseButton::Back.to_evdev(), Some(0x113));
        assert_eq!(MouseButton::Middle.to_x11(), Some(2));
        assert_eq!(MouseButton::Middle.to_windows_vk(), Some(4));
    }

    #[test]
    fn impossible_mouse_buttons_are_rejected() {
        for bad in [0, 17, 255] {
            assert_eq!(MouseButton::from_number(bad), None);
            assert_eq!(MouseButton::Other(bad).to_evdev(), None);
            assert_eq!(MouseButton::Other(bad).to_x11(), None);
        }
        for wheel in 4..=7 {
            assert_eq!(MouseButton::from_x11(wheel), None);
        }
        assert_eq!(MouseButton::from_x11(255), None);
        assert_eq!(MouseButton::from_evdev(0x10f), None);
        assert_eq!(MouseButton::from_evdev(u16::MAX), None);
        for bad in ["mouse", "mouse0", "mouse+4", "mouse17", "mouse999", "left"] {
            assert!(bad.parse::<MouseButton>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn modifiers_behave_as_a_set() {
        let mut set = Modifiers::new(true, true, false, false);
        assert_eq!(set, Modifiers::CTRL | Modifiers::SHIFT);
        assert!(set.ctrl() && set.shift() && !set.alt() && !set.meta());
        set.set(Modifiers::META, true);
        set.set(Modifiers::CTRL, false);
        assert_eq!(set.to_string(), "Shift+Meta");
        assert_eq!(
            set.iter().collect::<Vec<_>>(),
            [Modifiers::SHIFT, Modifiers::META]
        );
        assert_eq!(
            set.keys().collect::<Vec<_>>(),
            [Key::ShiftLeft, Key::MetaLeft]
        );
        assert!(set.contains(Modifiers::NONE) && !Modifiers::NONE.contains(set));
        assert_eq!("shift + super".parse(), Ok(set));
        assert_eq!("".parse(), Ok(Modifiers::NONE));
        assert!("Ctrl+A".parse::<Modifiers>().is_err());
        assert_eq!(serde_json::to_string(&set).unwrap(), "\"Shift+Meta\"");
        assert_eq!(set.parts_for(Platform::Windows), ["Win", "Shift"]);
        assert_eq!(set.display_for(Platform::Linux), "Super+Shift");
        assert_eq!(set.display_for(Platform::MacOs), "⇧⌘");
        assert_eq!(Modifiers::NONE.display_for(Platform::MacOs), "");
    }

    #[test]
    fn held_keys_keep_a_modifier_until_both_sides_are_up() {
        let mut held = HashSet::from([Key::ControlLeft, Key::ControlRight, Key::A]);
        let modifiers = |held: &HashSet<Key>| held.iter().copied().collect::<Modifiers>();
        held.remove(&Key::ControlRight);
        assert_eq!(modifiers(&held), Modifiers::CTRL);
        held.remove(&Key::ControlLeft);
        assert_eq!(modifiers(&held), Modifiers::NONE);
    }
}
