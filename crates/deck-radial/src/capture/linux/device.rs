//! Finds the mice among the input devices, from what the kernel tells everyone in `/sys`. So the
//! other devices are never opened, and a mouse that may not be read is still known.

use std::fs;
use std::path::{Path, PathBuf};

const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const ABS_X: u16 = 0;
const ABS_MT_POSITION_X: u16 = 0x35;
const BTN_LEFT: u16 = 0x110;
const BTN_TOOL_PEN: u16 = 0x140;
const BTN_TOOL_FINGER: u16 = 0x145;
const BTN_TOUCH: u16 = 0x14a;
/// Escape to Space: the keys people type with.
const TYPING: std::ops::RangeInclusive<u16> = 1..=57;

/// The devices deck-input simulates with (`deck_input::simulate::linux::uinput::DEVICE_NAME_PREFIX`).
const SIMULATED: &str = "rizzy-deck virtual";

/// A set of codes, as the kernel prints it: words in hexadecimal, the highest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Codes(Vec<usize>);

impl Codes {
    pub fn parse(text: &str) -> Self {
        let words = text.split_whitespace().rev();
        Self(
            words
                .map(|word| usize::from_str_radix(word, 16).unwrap_or(0))
                .collect(),
        )
    }

    pub fn has(&self, code: u16) -> bool {
        let (word, bit) = (code as usize / 64, code as usize % 64);
        // Words are as long as the kernel's `long`, which is ours as well on 64-bit systems.
        let (word, bit) = if usize::BITS == 64 {
            (word, bit)
        } else {
            (code as usize / 32, code as usize % 32)
        };
        self.0.get(word).is_some_and(|bits| bits & (1 << bit) != 0)
    }
}

/// What kind of device it is, as far as a menu cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mouse,
    /// It points, but stays with the desktop. The text is the reason.
    Other(&'static str),
    /// The same for one that is touched.
    Touch(&'static str),
    /// It does not point, or is one of ours.
    Unrelated,
}

/// An input device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub name: String,
    pub kind: Kind,
}

pub fn classify(name: &str, keys: &Codes, relative: &Codes, absolute: &Codes) -> Kind {
    if name.starts_with(super::MIRROR_NAME) || name.starts_with(SIMULATED) {
        return Kind::Unrelated;
    }
    let types = TYPING.into_iter().any(|key| keys.has(key));
    if keys.has(BTN_LEFT) && relative.has(REL_X) && relative.has(REL_Y) {
        return if types {
            Kind::Other("it is a keyboard as well")
        } else {
            Kind::Mouse
        };
    }
    let is_absolute = absolute.has(ABS_X) || absolute.has(ABS_MT_POSITION_X);
    if is_absolute && !types {
        if keys.has(BTN_TOOL_PEN) {
            return Kind::Touch("a tablet points at the menu itself");
        }
        if keys.has(BTN_TOOL_FINGER) {
            return Kind::Touch("touchpads are left to the desktop");
        }
        if keys.has(BTN_TOUCH) || keys.has(BTN_LEFT) {
            return Kind::Touch("it points at the menu itself");
        }
    }
    Kind::Unrelated
}

/// Every pointing device.
pub fn find() -> Vec<Found> {
    find_in(Path::new("/dev/input"), Path::new("/sys/class/input"))
}

fn find_in(dev: &Path, sys: &Path) -> Vec<Found> {
    let entries = fs::read_dir(dev).into_iter().flatten().flatten();
    let mut found: Vec<_> = entries
        .filter_map(|entry| {
            let file = entry.file_name();
            if !file.to_string_lossy().starts_with("event") {
                return None;
            }
            let about = sys.join(&file).join("device");
            let read = |name: &str| fs::read_to_string(about.join(name)).ok();
            let codes = |name: &str| read(name).map_or_else(Codes::default, |it| Codes::parse(&it));
            let name = read("name")?.trim_end().to_owned();
            let kind = classify(
                &name,
                &codes("capabilities/key"),
                &codes("capabilities/rel"),
                &codes("capabilities/abs"),
            );
            (kind != Kind::Unrelated).then(|| Found {
                path: entry.path(),
                name,
                kind,
            })
        })
        .collect();
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(name: &str, keys: &str, relative: &str, absolute: &str) -> Kind {
        classify(
            name,
            &Codes::parse(keys),
            &Codes::parse(relative),
            &Codes::parse(absolute),
        )
    }

    #[test]
    fn codes_are_read_from_the_right() {
        let codes = Codes::parse("1f0000 0 0 0 0\n");
        assert!((0x110..=0x114).all(|code| codes.has(code)));
        assert!(!codes.has(0x10f) && !codes.has(0x115) && !codes.has(0x2ff));
        assert!(!Codes::parse("0").has(0));
        assert!(!Codes::parse("").has(0));
    }

    /// From real devices.
    #[test]
    fn devices_are_told_apart() {
        let mouse = kind("Razer Naga", "1f0000 0 0 0 0", "1943", "0");
        assert_eq!(mouse, Kind::Mouse);
        // A mouse and the keys that Steam lets a controller type with.
        let controller = kind(
            "Steam Controller",
            "30000 0 0 e080ffdf01cfffff fffffffffffffffe",
            "1943",
            "0",
        );
        assert!(matches!(controller, Kind::Other(reason) if reason.contains("keyboard")));
        // A keyboard with a wheel but no motion.
        let keyboard = kind(
            "Naga Keyboard",
            "733eff 0 0 483ffff17aff32d bfd4444600000000 1 130c730b17c007 ffbf7bfad941dfff \
             febeffdfffefffff fffffffffffffffe",
            "1040",
            "100000000",
        );
        assert_eq!(keyboard, Kind::Unrelated);
        let touchpad = kind("Touchpad", "e520 10000 0 0 0 0", "0", "2e0800000000003");
        assert!(matches!(touchpad, Kind::Touch(reason) if reason.contains("touchpad")));
        let tablet = kind("Pen", "1c03 0 0 0 0 0", "0", "1000003");
        assert!(matches!(tablet, Kind::Touch(reason) if reason.contains("tablet")));
        // The microphone jack of a sound card has nothing at all.
        assert_eq!(kind("Rear Mic", "", "", ""), Kind::Unrelated);
        for ours in ["Rizzy Deck Pointer (Naga)", "rizzy-deck virtual mouse"] {
            assert_eq!(kind(ours, "1f0000 0 0 0 0", "1943", "0"), Kind::Unrelated);
        }
    }

    #[test]
    fn mice_are_found_without_opening_them() {
        let root = tempfile::tempdir().unwrap();
        let (dev, sys) = (root.path().join("dev"), root.path().join("sys"));
        let add = |event: &str, name: &str, keys: &str, relative: &str| {
            fs::create_dir_all(&dev).unwrap();
            fs::write(dev.join(event), "").unwrap();
            let about = sys.join(event).join("device");
            fs::create_dir_all(about.join("capabilities")).unwrap();
            fs::write(about.join("name"), format!("{name}\n")).unwrap();
            fs::write(about.join("capabilities/key"), keys).unwrap();
            fs::write(about.join("capabilities/rel"), relative).unwrap();
        };
        add("event0", "Mouse A", "1f0000 0 0 0 0", "3");
        add("event1", "Keyboard", "fffffffffffffffe", "0");
        add("event2", "Mouse B", "1f0000 0 0 0 0", "3");
        add("mouse0", "Mouse A", "1f0000 0 0 0 0", "3");
        let found = find_in(&dev, &sys);
        let names: Vec<_> = found.iter().map(|it| it.name.as_str()).collect();
        assert_eq!(names, ["Mouse A", "Mouse B"]);
        assert!(find_in(Path::new("/nonexistent"), &sys).is_empty());
    }
}
