//! Finds v4l2loopback devices, and out what is missing when there are none.

use crate::{BackendKind, CameraDevice, Setup, SetupFile, VcamError};
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// The parts of the file system that tell about the module. Tests make their own.
#[derive(Debug, Clone)]
pub(super) struct System {
    /// `/sys`.
    sys: PathBuf,
    /// `/dev`.
    dev: PathBuf,
    /// `/lib/modules/<release>`.
    modules: PathBuf,
}

impl Default for System {
    fn default() -> Self {
        let release = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        Self {
            sys: "/sys".into(),
            dev: "/dev".into(),
            modules: Path::new("/lib/modules").join(release.trim()),
        }
    }
}

/// The attributes v4l2loopback adds to its devices, and no other driver has.
const MARKERS: [&str; 2] = ["max_openers", "buffers"];

impl System {
    fn module(&self) -> PathBuf {
        self.sys.join("module/v4l2loopback")
    }

    fn class(&self) -> PathBuf {
        self.sys.join("class/video4linux")
    }

    /// Numbers of all video devices, loopback or not, sorted.
    fn numbers(&self) -> Vec<u32> {
        let entries = fs::read_dir(self.class()).into_iter().flatten().flatten();
        let mut numbers: Vec<u32> = entries
            .filter_map(|entry| {
                let name = entry.file_name();
                name.to_str()?.strip_prefix("video")?.parse().ok()
            })
            .collect();
        numbers.sort_unstable();
        numbers
    }

    /// All loopback devices, by number.
    pub fn devices(&self) -> Vec<CameraDevice> {
        let numbers: Vec<u32> = self
            .numbers()
            .into_iter()
            .filter(|number| {
                let device = self.class().join(format!("video{number}"));
                MARKERS.iter().all(|marker| device.join(marker).exists())
            })
            .collect();
        let exclusive = self.exclusive_caps(&numbers);
        numbers
            .iter()
            .zip(exclusive)
            .map(|(number, exclusive_caps)| {
                let file = format!("video{number}");
                let device = self.class().join(&file);
                CameraDevice {
                    name: read(&device.join("name")).unwrap_or_else(|| file.clone()),
                    path: self.dev.join(file),
                    // "capture" means that a program writes to it, or that it was told to pretend.
                    // Older versions of the module do not have the attribute.
                    free: read(&device.join("state")).map(|state| state == "output"),
                    exclusive_caps,
                }
            })
            .collect()
    }

    /// The module has one flag per device in the order it made them, which for devices without a
    /// requested number is the order of their numbers. Devices that were added later are not in the
    /// list.
    fn exclusive_caps(&self, numbers: &[u32]) -> Vec<Option<bool>> {
        let list = |name| {
            let values = read(&self.module().join("parameters").join(name)).unwrap_or_default();
            values.split(',').map(str::to_owned).collect::<Vec<_>>()
        };
        let requested: Vec<Option<u32>> = list("video_nr")
            .iter()
            .map(|value| value.trim().parse().ok())
            .collect();
        let flags: Vec<Option<bool>> = list("exclusive_caps")
            .iter()
            .map(|value| match value.trim() {
                "Y" | "1" => Some(true),
                "N" | "0" => Some(false),
                _ => None,
            })
            .collect();
        let mut unnumbered = (0..requested.len()).filter(|index| requested[*index].is_none());
        numbers
            .iter()
            .map(|number| {
                let index = requested
                    .iter()
                    .position(|requested| *requested == Some(*number))
                    .or_else(|| unnumbered.next())?;
                *flags.get(index)?
            })
            .collect()
    }

    /// The devices worth trying to open, best first, or what to do to get one. All of them are free
    /// and may be opened by this program, as far as can be told without doing it.
    pub fn candidates(
        &self,
        name: &str,
        wanted: Option<&Path>,
    ) -> Result<Vec<CameraDevice>, VcamError> {
        let mut devices = self.devices();
        if devices.is_empty() {
            return Err(self.missing(name, wanted));
        }
        if let Some(wanted) = wanted {
            // A link such as /dev/v4l/by-path/... is fine too.
            let target = fs::canonicalize(wanted).unwrap_or_else(|_| wanted.to_owned());
            devices.retain(|device| device.path == target || device.path == wanted);
            if devices.is_empty() {
                return Err(self.not_loopback(name, wanted));
            }
        }
        if devices.iter().all(|device| device.free == Some(false)) {
            let names: Vec<String> = devices
                .iter()
                .map(|device| format!("{} ({})", device.path.display(), device.name))
                .collect();
            return Err(unavailable(
                format!(
                    "another program already sends to {}. Stop it, or add a device",
                    names.join(", ")
                ),
                wanted
                    .is_none()
                    .then(|| self.one_more(name, self.free_number())),
            ));
        }
        devices.retain(|device| device.free != Some(false));
        let mut refused = None;
        devices.retain(|device| match may_open(&device.path) {
            Ok(()) => true,
            Err(error) => {
                refused.get_or_insert(open_error(&device.path, error));
                false
            }
        });
        if let Some(refused) = refused
            && devices.is_empty()
        {
            return Err(refused);
        }
        devices.sort_by_key(|device| {
            (
                device.name != name,
                device.exclusive_caps != Some(true),
                device.free.is_none(),
            )
        });
        Ok(devices)
    }

    /// A number for a new device: not taken, and high enough that a webcam plugged in later does
    /// not want it.
    fn free_number(&self) -> u32 {
        let taken = self.numbers();
        (10..).find(|number| !taken.contains(number)).unwrap_or(10)
    }

    /// How to add a device to those that are there.
    fn one_more(&self, name: &str, number: u32) -> Setup {
        // The module only takes options when it is loaded, so name what is there too.
        let devices = self.devices();
        let mut labels: Vec<(u32, &str)> = devices
            .iter()
            .filter_map(|device| Some((number_of(&device.path)?, &*device.name)))
            .collect();
        labels.push((number, name));
        setup(
            "Close all programs that use the camera, then load the module again with one more \
             device:",
            &["sudo modprobe -r v4l2loopback"],
            &labels,
        )
    }

    /// The number of a wanted device, if it is a plain path that is still free.
    fn free_number_of(&self, wanted: &Path) -> Option<u32> {
        let number = number_of(wanted).filter(|number| !self.numbers().contains(number))?;
        (wanted == self.dev.join(format!("video{number}"))).then_some(number)
    }

    /// The error for a wanted device that is not among those of the module.
    fn not_loopback(&self, name: &str, wanted: &Path) -> VcamError {
        match self.free_number_of(wanted) {
            Some(number) => unavailable(
                format!("there is no {}", wanted.display()),
                Some(self.one_more(name, number)),
            ),
            None => unavailable(
                format!("{} is not a v4l2loopback device", wanted.display()),
                None,
            ),
        }
    }

    /// The error when the module has no devices at all.
    fn missing(&self, name: &str, wanted: Option<&Path>) -> VcamError {
        let number = wanted
            .and_then(|wanted| self.free_number_of(wanted))
            .unwrap_or_else(|| self.free_number());
        let labels = [(number, name)];
        if self.module().exists() {
            return unavailable(
                "the v4l2loopback module is loaded but has no devices",
                Some(setup(
                    "Load it again with a device:",
                    &["sudo modprobe -r v4l2loopback"],
                    &labels,
                )),
            );
        }
        if self.is_installed() {
            return unavailable(
                "the v4l2loopback kernel module is not loaded",
                Some(setup("Load it with a device:", &[], &labels)),
            );
        }
        unavailable(
            "the v4l2loopback kernel module is not installed for the running kernel",
            Some(setup(
                "Install the v4l2loopback-dkms package (Arch, Debian and Ubuntu; akmod-v4l2loopback \
                 from RPM Fusion on Fedora) and the headers of your kernel, then load the module:",
                &[],
                &labels,
            )),
        )
    }

    fn is_installed(&self) -> bool {
        // The index of modprobe itself, so this covers every place a distribution puts modules.
        ["modules.dep", "modules.builtin"].iter().any(|index| {
            fs::read_to_string(self.modules.join(index))
                .is_ok_and(|index| index.contains("/v4l2loopback.ko"))
        })
    }
}

/// Whether this program may read and write a file.
fn may_open(path: &Path) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a C string that is valid for the call.
    match unsafe { libc::access(path.as_ptr(), libc::R_OK | libc::W_OK) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The error for a device that the module has but that cannot be opened.
pub(super) fn open_error(path: &Path, error: io::Error) -> VcamError {
    if error.kind() == io::ErrorKind::NotFound {
        return unavailable(
            format!(
                "the module has a device, but this program cannot see {}. It probably runs in a \
                 sandbox or container without access to devices",
                path.display()
            ),
            None,
        );
    }
    if error.kind() == io::ErrorKind::PermissionDenied {
        return unavailable(
            format!("you have no permission to use {}", path.display()),
            Some(Setup {
                summary: "Join the group that owns video devices, then log in again:".to_owned(),
                commands: vec!["sudo usermod -aG video \"$USER\"".to_owned()],
                files: Vec::new(),
            }),
        );
    }
    VcamError::io(format!("cannot open {}", path.display()), error)
}

pub(super) fn unavailable(reason: impl Into<String>, setup: Option<Setup>) -> VcamError {
    VcamError::Unavailable {
        backend: BackendKind::V4l2Loopback,
        reason: reason.into(),
        setup: setup.map(Box::new),
    }
}

/// How to load the module with these devices, now and at every start.
fn setup(summary: &str, before: &[&str], devices: &[(u32, &str)]) -> Setup {
    let join = |value: &dyn Fn(&(u32, &str)) -> String| {
        devices.iter().map(value).collect::<Vec<_>>().join(",")
    };
    // The module splits labels at commas, and modprobe.d and the shell have no common way to quote
    // a quote.
    let label = |name: &str| {
        let clean = |c: char| !matches!(c, ',' | '"' | '\'' | '\\' | '$' | '`') && !c.is_control();
        // The kernel keeps 31 bytes.
        let mut label: String = name.chars().filter(|c| clean(*c)).collect();
        while label.len() > 31 {
            label.pop();
        }
        label
    };
    let options = format!(
        "devices={} video_nr={} card_label=\"{}\" exclusive_caps={}",
        devices.len(),
        join(&|(number, _)| number.to_string()),
        join(&|(_, name)| label(name)),
        join(&|_| "1".to_owned()),
    );
    let mut commands: Vec<String> = before.iter().map(|command| (*command).to_owned()).collect();
    commands.push(format!("sudo modprobe v4l2loopback {options}"));
    Setup {
        summary: summary.to_owned(),
        commands,
        files: vec![
            SetupFile {
                path: "/etc/modules-load.d/v4l2loopback.conf".into(),
                contents: "v4l2loopback\n".to_owned(),
            },
            SetupFile {
                path: "/etc/modprobe.d/v4l2loopback.conf".into(),
                contents: format!("options v4l2loopback {options}\n"),
            },
        ],
    }
}

fn number_of(path: &Path) -> Option<u32> {
    path.file_name()?
        .to_str()?
        .strip_prefix("video")?
        .parse()
        .ok()
}

fn read(path: &Path) -> Option<String> {
    Some(fs::read_to_string(path).ok()?.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    struct Fake {
        dir: TempDir,
        system: System,
    }

    impl Fake {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let system = System {
                sys: dir.path().join("sys"),
                dev: dir.path().join("dev"),
                modules: dir.path().join("modules"),
            };
            Self { dir, system }
        }

        fn write(&self, path: &str, contents: &str) -> &Self {
            let path = self.dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
            self
        }

        fn load(&self, video_nr: &str, exclusive_caps: &str) -> &Self {
            self.write("sys/module/v4l2loopback/parameters/video_nr", video_nr)
                .write(
                    "sys/module/v4l2loopback/parameters/exclusive_caps",
                    exclusive_caps,
                )
        }

        fn loopback(&self, number: u32, name: &str, state: Option<&str>) -> &Self {
            let device = format!("sys/class/video4linux/video{number}");
            self.write(&format!("{device}/name"), &format!("{name}\n"))
                .write(&format!("{device}/max_openers"), "10\n")
                .write(&format!("{device}/buffers"), "0\n")
                .write(&format!("{device}/format"), "");
            if let Some(state) = state {
                self.write(&format!("{device}/state"), &format!("{state}\n"));
            }
            self.write(&format!("dev/video{number}"), "")
        }

        fn names(&self, wanted: &str) -> Vec<String> {
            let devices = self.system.candidates(wanted, None).unwrap();
            devices.into_iter().map(|device| device.name).collect()
        }

        fn problem(&self) -> (String, Option<Setup>) {
            match self.system.candidates("Rizzy Deck Camera", None) {
                Err(VcamError::Unavailable { reason, setup, .. }) => (reason, setup.map(|s| *s)),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn webcams_are_not_loopback_devices() {
        let fake = Fake::new();
        fake.load("10,-1", "Y,N")
            .write("sys/class/video4linux/video0/name", "Integrated Camera\n")
            .write("sys/class/video4linux/v4l-subdev0/name", "sensor\n")
            .loopback(10, "OBS Virtual Camera", Some("output"));
        assert_eq!(
            fake.system.devices(),
            [CameraDevice {
                name: "OBS Virtual Camera".into(),
                path: fake.system.dev.join("video10"),
                free: Some(true),
                exclusive_caps: Some(true),
            }]
        );
    }

    #[test]
    fn flags_belong_to_the_devices_in_the_order_they_were_made() {
        let fake = Fake::new();
        fake.load("20,-1,-1,-1", "N,Y,N,N")
            .loopback(2, "a", None)
            .loopback(3, "b", None)
            .loopback(20, "c", None);
        let caps: Vec<_> = fake
            .system
            .devices()
            .iter()
            .map(|device| (device.name.clone(), device.exclusive_caps, device.free))
            .collect();
        assert_eq!(
            caps,
            [
                ("a".into(), Some(true), None),
                ("b".into(), Some(false), None),
                ("c".into(), Some(false), None)
            ]
        );
    }

    #[test]
    fn the_best_device_comes_first() {
        let fake = Fake::new();
        fake.load("10,11,12,13", "N,Y,N,Y")
            .loopback(10, "plain", Some("output"))
            .loopback(11, "exclusive", Some("output"))
            .loopback(12, "mine", Some("output"))
            .loopback(13, "busy", Some("capture"));
        assert_eq!(fake.names("mine"), ["mine", "exclusive", "plain"]);
        assert_eq!(fake.names("busy"), ["exclusive", "plain", "mine"]);
    }

    #[test]
    fn a_wanted_device_is_the_only_candidate() {
        let fake = Fake::new();
        fake.load("10,11", "Y,Y")
            .loopback(10, "a", Some("output"))
            .loopback(11, "b", Some("output"));
        let wanted = fake.system.dev.join("video11");
        let devices = fake.system.candidates("a", Some(&wanted)).unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].name, "b");
        // A webcam, and no device at all.
        fake.write("sys/class/video4linux/video0/name", "Webcam\n");
        let other = fake.system.dev.join("video0");
        let error = fake.system.candidates("a", Some(&other)).unwrap_err();
        assert!(error.to_string().contains("is not a v4l2loopback device"));
        assert_eq!(error.setup(), None);
        let other = fake.system.dev.join("video12");
        let error = fake.system.candidates("a", Some(&other)).unwrap_err();
        assert!(error.to_string().contains("there is no "), "{error}");
        let commands = &error.setup().unwrap().commands;
        assert!(commands[1].contains("video_nr=10,11,12 "), "{commands:?}");
    }

    #[test]
    fn a_wanted_device_without_the_module_comes_with_the_commands() {
        let fake = Fake::new();
        let wanted = fake.system.dev.join("video7");
        let error = fake.system.candidates("a", Some(&wanted)).unwrap_err();
        assert!(error.to_string().contains("not installed"), "{error}");
        let commands = &error.setup().unwrap().commands;
        assert!(commands[0].contains("video_nr=7 "), "{commands:?}");
    }

    #[test]
    fn devices_that_cannot_be_opened_are_not_available() {
        let fake = Fake::new();
        fake.load("10,11", "Y,Y")
            .loopback(10, "a", Some("output"))
            .loopback(11, "b", Some("output"));
        // A sandbox shows /sys but not the device.
        let node = |number: u32| fake.system.dev.join(format!("video{number}"));
        fs::remove_file(node(10)).unwrap();
        assert_eq!(fake.names("a"), ["b"]);
        fs::remove_file(node(11)).unwrap();
        let (reason, setup) = fake.problem();
        assert!(reason.contains("cannot see"), "{reason}");
        assert!(reason.contains("video10"), "{reason}");
        assert_eq!(setup, None);

        fake.write("dev/video11", "");
        fs::set_permissions(node(11), fs::Permissions::from_mode(0o400)).unwrap();
        if may_open(&node(11)).is_ok() {
            // Root may do everything.
            return;
        }
        fs::remove_dir_all(fake.dir.path().join("sys/class/video4linux/video10")).unwrap();
        let (reason, setup) = fake.problem();
        assert!(reason.contains("no permission"), "{reason}");
        assert!(setup.unwrap().commands[0].contains("-aG video"));
    }

    #[test]
    fn a_missing_module_comes_with_the_commands() {
        let fake = Fake::new();
        let (reason, setup) = fake.problem();
        assert!(reason.contains("not installed"), "{reason}");
        assert!(setup.unwrap().summary.contains("v4l2loopback-dkms"));

        fake.write("modules/modules.dep", "updates/dkms/v4l2loopback.ko.zst:\n");
        let (reason, setup) = fake.problem();
        assert!(reason.contains("not loaded"), "{reason}");
        let options = "devices=1 video_nr=10 card_label=\"Rizzy Deck Camera\" exclusive_caps=1";
        assert_eq!(
            setup.unwrap(),
            Setup {
                summary: "Load it with a device:".into(),
                commands: vec![format!("sudo modprobe v4l2loopback {options}")],
                files: vec![
                    SetupFile {
                        path: "/etc/modules-load.d/v4l2loopback.conf".into(),
                        contents: "v4l2loopback\n".into(),
                    },
                    SetupFile {
                        path: "/etc/modprobe.d/v4l2loopback.conf".into(),
                        contents: format!("options v4l2loopback {options}\n"),
                    },
                ],
            }
        );
    }

    #[test]
    fn a_loaded_module_without_devices_is_reloaded() {
        let fake = Fake::new();
        fake.load("-1,-1", "N,N")
            .write("sys/class/video4linux/video10/name", "Webcam\n");
        let (reason, setup) = fake.problem();
        assert!(reason.contains("has no devices"), "{reason}");
        let commands = setup.unwrap().commands;
        assert_eq!(commands[0], "sudo modprobe -r v4l2loopback");
        // Ten is taken.
        assert!(commands[1].contains("video_nr=11 "), "{commands:?}");
    }

    #[test]
    fn busy_devices_are_kept_when_adding_one() {
        let fake = Fake::new();
        fake.load("10", "Y")
            .loopback(10, "OBS Virtual Camera", Some("capture"));
        let (reason, setup) = fake.problem();
        assert!(reason.contains("another program"), "{reason}");
        let commands = setup.unwrap().commands;
        assert_eq!(
            commands[1],
            "sudo modprobe v4l2loopback devices=2 video_nr=10,11 \
             card_label=\"OBS Virtual Camera,Rizzy Deck Camera\" exclusive_caps=1,1"
        );
    }

    #[test]
    fn names_cannot_break_out_of_the_command() {
        let setup = setup(
            "",
            &[],
            &[(
                10,
                "a\"; $(rm) `x`, \u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
            )],
        );
        let command = &setup.commands[0];
        assert_eq!(command.matches('"').count(), 2, "{command}");
        assert!(!command.contains(['$', '`', '\'']), "{command}");
        let label = command.split('"').nth(1).unwrap();
        assert!(label.len() <= 31, "{label}");
    }
}
