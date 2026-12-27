//! Which devices there are, and whether they may be read. Finding out opens none of them.

use super::sys::{self, KeyBits};
use crate::Setup;
use deck_core::injected::DEVICE_NAME_PREFIX;
use deck_core::keys::MouseButton;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const DIR: &str = "/dev/input";
/// How long udev may take to set the permissions of a new device.
pub const SETTLE: Duration = Duration::from_secs(2);

/// The highest code of a key on a keyboard. What follows are buttons.
pub const LAST_KEY: u16 = 0xff;
/// Something touches a touchpad or touchscreen.
pub const TOUCH: u16 = 0x14a;
/// Only touchpads tell fingers from pens and the like.
const FINGER: u16 = 0x145;

/// The buttons of a mouse.
pub const BUTTONS: std::ops::RangeInclusive<u16> = 0x110..=0x11f;

/// What the kernel is asked for while the reader reads: keys, mouse buttons and touches, and none of a
/// gamepad.
pub fn wanted() -> KeyBits {
    (1..=LAST_KEY).chain(BUTTONS).chain([TOUCH]).collect()
}

/// Whether to read a device of that name: not what the deck itself presses. The mouse that a radial menu
/// puts in the place of a grabbed one is read, as the clicks of the user only come from there.
pub fn is_users(name: &str) -> bool {
    !name.starts_with(DEVICE_NAME_PREFIX)
}

/// Whether it has something to read.
pub fn is_useful(keys: &KeyBits) -> bool {
    keys.and(&wanted()).codes().next().is_some()
}

/// Whether a touch of it is a tap only if it is short.
pub fn is_touchpad(keys: &KeyBits) -> bool {
    keys.has(TOUCH) && keys.has(FINGER)
}

/// Whether a device is a keyboard or a mouse, rather than the media or power keys of something.
/// Programs may lack access to those without any harm.
fn is_main(keys: &KeyBits) -> bool {
    /// Escape to F12 with the numpad, and F13 to F24.
    const TYPING: [std::ops::RangeInclusive<u16>; 2] = [1..=88, 183..=194];
    let click = MouseButton::Left.to_evdev();
    click.is_some_and(|code| keys.has(code)) || TYPING.into_iter().flatten().any(|c| keys.has(c))
}

pub fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
}

/// Where the kernel lists the input devices.
pub struct Nodes<'a> {
    /// The devices themselves.
    dev: &'a Path,
    /// What everyone may know about them.
    sys: &'a Path,
    /// How long udev may take to set the permissions of a new device.
    settle: Duration,
}

/// What [`Nodes::access`] found.
pub struct Access {
    pub result: Result<(), Setup>,
    /// A device is so new that udev may still be setting its permissions. Look again soon.
    pub is_settling: bool,
}

impl Nodes<'static> {
    pub fn system() -> Self {
        Self {
            dev: Path::new(DIR),
            sys: Path::new("/sys/class/input"),
            settle: SETTLE,
        }
    }
}

impl Nodes<'_> {
    pub fn files(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(self.dev).into_iter().flatten().flatten();
        entries
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("event"))
            .map(|entry| entry.path())
            .collect()
    }

    /// The name and keys of a device, which can be read without access to it.
    fn describe(&self, path: &Path) -> Option<(String, KeyBits)> {
        let about = self.sys.join(path.file_name()?).join("device");
        let name = fs::read_to_string(about.join("name")).ok()?;
        let keys = fs::read_to_string(about.join("capabilities/key")).ok()?;
        Some((name.trim_end().to_owned(), KeyBits::parse(&keys)?))
    }

    /// Whether the input devices can be read, or what to do about it.
    ///
    /// Desktops open some devices to every program, such as gamepads that also act as a keyboard.
    /// So one that can be read says nothing about the keyboard the user types on: a single one
    /// that cannot is a problem.
    pub fn access(&self) -> Access {
        let files = self.files();
        let mut readable = false;
        let mut is_settling = false;
        // The groups of what cannot be read: keyboards and mice, and the rest.
        let (mut denied, mut others) = (None, None);
        for path in &files {
            let about = self.describe(path);
            if (about.as_ref()).is_some_and(|(name, _)| !is_users(name)) {
                continue;
            }
            let keys = about.map(|(_, keys)| keys);
            // Without a word about its keys it could be the keyboard.
            let is_wanted = keys.as_ref().is_none_or(is_main);
            match sys::can_read(path) {
                Ok(()) => readable |= is_wanted,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    let Ok(node) = fs::metadata(path) else {
                        continue;
                    };
                    if self.is_new(&node) {
                        is_settling = true;
                    } else if is_wanted {
                        denied = Some(node.gid());
                    } else {
                        others = Some(node.gid());
                    }
                }
                // It was just unplugged.
                Err(_) => {}
            }
        }
        let result = match denied.or(others.filter(|_| !readable)) {
            Some(gid) => {
                let group_file = fs::read_to_string("/etc/group").unwrap_or_default();
                let user = std::env::var("USER").unwrap_or_default();
                Err(no_access(&group_file, gid, &user, &sys::groups()))
            }
            None if readable => Ok(()),
            None if files.is_empty() => Err(Setup::System(NO_DEVICES.to_owned())),
            None => Err(Setup::System(NOTHING_CONNECTED.to_owned())),
        };
        Access {
            result,
            is_settling,
        }
    }

    /// The group that lets this process read the keyboard or the mouse. `None` if it is in none, or is
    /// root.
    pub fn group(&self) -> Option<String> {
        let own = sys::groups();
        let gid = self.files().iter().find_map(|path| {
            let (name, keys) = self.describe(path)?;
            let node = fs::metadata(path).ok()?;
            let is_it = is_users(&name) && is_main(&keys) && node.mode() & 0o040 != 0;
            (is_it && node.gid() != 0 && own.contains(&node.gid())).then(|| node.gid())
        })?;
        let group_file = fs::read_to_string("/etc/group").ok()?;
        Some(group_of(&group_file, gid)?.0.to_owned())
    }

    /// Whether udev may not be done with a device: the kernel makes them for root alone.
    fn is_new(&self, node: &fs::Metadata) -> bool {
        let changed = Duration::from_secs(node.ctime().max(0).unsigned_abs());
        let age = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH + changed);
        age.is_ok_and(|age| age < self.settle)
    }
}

const NO_DEVICES: &str = "There are no input devices in /dev/input, which is normal in containers and \
                          sandboxes.";
const NOTHING_CONNECTED: &str = "No keyboard or mouse is connected.";

/// The name of a group and its members.
fn group_of(group_file: &str, gid: u32) -> Option<(&str, &str)> {
    group_file.lines().find_map(|line| {
        let mut fields = line.split(':');
        let (name, _, id, members) = (fields.next()?, fields.next(), fields.next()?, fields.next());
        (id.parse() == Ok(gid)).then_some((name, members.unwrap_or_default()))
    })
}

/// Explains why devices of the group `gid` cannot be read.
fn no_access(group_file: &str, gid: u32, user: &str, own_groups: &[u32]) -> Setup {
    // What the kernel says for a group that a container does not know.
    const UNKNOWN: u32 = 65534;
    let group = group_of(group_file, gid).filter(|_| gid != UNKNOWN);
    let (name, members) = group.unwrap_or(("input", ""));
    let is_member = !user.is_empty() && members.split(',').any(|member| member == user);
    let group = name.to_owned();
    if own_groups.contains(&gid) {
        Setup::Refused { group }
    } else if is_member {
        Setup::OldSession { group }
    } else {
        Setup::NotInGroup { group }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const GROUPS: &str = "root:x:0:\ninput:x:992:ann,bob\nplugdev:x:46:\n";

    #[test]
    fn explains_the_missing_group() {
        let text = |user, own: &[u32]| no_access(GROUPS, 992, user, own);
        let group = || "input".to_owned();
        assert_eq!(text("eve", &[1000]), Setup::NotInGroup { group: group() });
        assert_eq!(text("bob", &[1000]), Setup::OldSession { group: group() });
        assert_eq!(text("bob", &[1000, 992]), Setup::Refused { group: group() });
        // An unknown group is most likely called what it is called everywhere.
        let unknown = Setup::NotInGroup { group: group() };
        assert_eq!(no_access("", 5, "", &[]), unknown);
        let nobody = no_access("nobody:x:65534:\n", 65534, "", &[]);
        assert_eq!(nobody, unknown);
        let other = no_access(GROUPS, 46, "eve", &[]);
        assert_eq!(other.command().unwrap(), "sudo usermod -aG plugdev $USER");
    }

    /// Two directories like those of the kernel. The files of `dev` are plain ones, so only their
    /// permissions count.
    struct FakeNodes {
        dir: tempfile::TempDir,
    }

    impl FakeNodes {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn add(&self, number: u32, name: &str, keys: &str, mode: u32) {
            let about = self.dir.path().join(format!("sys/event{number}/device"));
            fs::create_dir_all(about.join("capabilities")).unwrap();
            fs::write(about.join("name"), format!("{name}\n")).unwrap();
            fs::write(about.join("capabilities/key"), format!("{keys}\n")).unwrap();
            let dev = self.dir.path().join("dev");
            fs::create_dir_all(&dev).unwrap();
            let node = dev.join(format!("event{number}"));
            if !node.exists() {
                fs::write(&node, "").unwrap();
            }
            fs::set_permissions(&node, fs::Permissions::from_mode(mode)).unwrap();
        }

        fn ask<T>(&self, question: impl FnOnce(&Nodes<'_>) -> T) -> T {
            let (dev, sys) = (self.dir.path().join("dev"), self.dir.path().join("sys"));
            question(&Nodes {
                dev: &dev,
                sys: &sys,
                settle: Duration::ZERO,
            })
        }

        fn access(&self) -> Result<(), Setup> {
            self.ask(|nodes| nodes.access().result)
        }
    }

    const KEYBOARD: &str = "1000000000007 ff98007a000007ff febeffdfffefffff fffffffffffffffe";

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn looking_for_access_opens_no_device() {
        let nodes = FakeNodes::new();
        let dev = nodes.dir.path().join("dev");
        fs::create_dir_all(&dev).unwrap();
        // A socket has permissions like any file but cannot be opened.
        let _socket = std::os::unix::net::UnixListener::bind(dev.join("event0")).unwrap();
        assert!(open(&dev.join("event0")).is_err());
        nodes.add(0, "Keyboard", KEYBOARD, 0o600);
        assert_eq!(nodes.access(), Ok(()));
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_readable_gamepad_does_not_hide_that_the_keyboard_is_not() {
        if sys::groups().contains(&0) {
            return; // Root can read everything.
        }
        // From a real machine: only the first two are open to every program.
        let puck = "30000 0 0 e080ffdf01cfffff fffffffffffffffe";
        let system = "c000 0 0 40000001000000 1200000000 0 100000800000000 40000010cc00 \
                      10168000000000 0";
        let (open, denied) = (0o600, 0o000);
        let nodes = FakeNodes::new();
        nodes.add(14, "Valve Software Steam Controller Puck", puck, open);
        nodes.add(10, "Dongle System Control", system, open);
        assert_eq!(nodes.access(), Ok(()));
        // Nobody misses these.
        nodes.add(0, "Power Button", "8000 10000000000000 0", denied);
        nodes.add(7, "Video Bus", "3e000b00000000 0 0 0", denied);
        nodes.add(13, "PC Speaker", "0", denied);
        assert_eq!(nodes.access(), Ok(()));

        nodes.add(12, "Dongle Keyboard", KEYBOARD, denied);
        // Which of the three it is depends on who runs the test.
        assert!(matches!(
            nodes.access(),
            Err(Setup::NotInGroup { .. } | Setup::OldSession { .. } | Setup::Refused { .. })
        ));
        nodes.add(12, "Dongle Keyboard", KEYBOARD, open);
        assert_eq!(nodes.access(), Ok(()));
        // The deck's own keyboard need not be readable.
        nodes.add(20, "rizzy-deck virtual keyboard", KEYBOARD, denied);
        assert_eq!(nodes.access(), Ok(()));
        nodes.add(9, "Mouse", "ff0000 0 0 0 0", denied);
        assert!(nodes.access().is_err());

        let none = FakeNodes::new();
        let empty = Err(Setup::System(NO_DEVICES.to_owned()));
        assert_eq!(none.access(), empty);
        none.add(0, "Power Button", "8000 10000000000000 0", open);
        let only_a_button = Err(Setup::System(NOTHING_CONNECTED.to_owned()));
        assert_eq!(none.access(), only_a_button);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn the_group_to_leave_is_the_one_that_opens_the_keyboard() {
        let nodes = FakeNodes::new();
        nodes.add(0, "Power Button", "8000 10000000000000 0", 0o640);
        assert_eq!(nodes.ask(|it| it.group()), None, "that is no keyboard");
        // Everybody can read it without a group.
        nodes.add(1, "Keyboard", KEYBOARD, 0o604);
        assert_eq!(nodes.ask(|it| it.group()), None);
        nodes.add(1, "Keyboard", KEYBOARD, 0o640);
        let own = fs::metadata(nodes.dir.path().join("dev/event1")).unwrap();
        let file = fs::read_to_string("/etc/group").unwrap_or_default();
        let expected = group_of(&file, own.gid()).filter(|_| own.gid() != 0);
        let expected = expected.map(|(name, _)| name.to_owned());
        assert_eq!(nodes.ask(|it| it.group()), expected);
    }

    #[test]
    fn only_the_decks_own_keys_are_left_out() {
        assert!(!is_users("rizzy-deck virtual keyboard"));
        assert!(!is_users("rizzy-deck virtual mouse"));
        assert!(is_users("Rizzy Deck Pointer (Mouse)"));
        assert!(is_users("AT Translated Set 2 keyboard"));
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn devices_are_told_by_what_they_have() {
        let keyboard = KeyBits::parse(KEYBOARD).unwrap();
        assert!(is_useful(&keyboard) && is_main(&keyboard) && !is_touchpad(&keyboard));
        let touchpad: KeyBits = [0x110, FINGER, TOUCH].into_iter().collect();
        assert!(is_useful(&touchpad) && is_touchpad(&touchpad));
        let touchscreen: KeyBits = [TOUCH].into_iter().collect();
        assert!(is_useful(&touchscreen) && !is_touchpad(&touchscreen));
        let gamepad: KeyBits = (0x130..0x13f).collect();
        assert!(!is_useful(&gamepad));
    }
}
