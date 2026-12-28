//! How to get Tesseract and its languages, for each system, and those of Windows itself. The commands are only
//! shown, never run.
//!
//! The names of the packages are the same as in `scripts/setup.sh`.

use super::list;
use crate::language::Tag;
use std::fmt;

/// How to get what is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    /// A command to run in a terminal. `None` where the way to do it is not known.
    pub command: Option<String>,
    /// What else to know, as a sentence. Empty if the command says it all.
    pub note: String,
}

impl fmt::Display for Advice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let note = self.note.trim_end_matches('.');
        match &self.command {
            Some(command) if note.is_empty() => write!(f, "run `{command}`"),
            Some(command) => write!(f, "run `{command}`. {note}"),
            None => f.write_str(note),
        }
    }
}

/// A way to install programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum System {
    Arch,
    Debian,
    Fedora,
    Suse,
    MacOs,
    Windows,
    Other,
}

impl System {
    fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            let release = std::fs::read_to_string("/etc/os-release");
            Self::of_release(&release.unwrap_or_default())
        }
    }

    /// Reads the content of `/etc/os-release`.
    fn of_release(content: &str) -> Self {
        let value = |name: &str| {
            let line = content.lines().find_map(|line| line.strip_prefix(name));
            line.unwrap_or_default().trim_matches(['"', '\''])
        };
        // The names of the relatives come after the own one, the nearest first.
        let mut names =
            (value("ID=").split_whitespace()).chain(value("ID_LIKE=").split_whitespace());
        let found = names.find_map(|name| match name {
            "arch" => Some(Self::Arch),
            "debian" | "ubuntu" => Some(Self::Debian),
            "fedora" => Some(Self::Fedora),
            "suse" | "opensuse" => Some(Self::Suse),
            _ => None,
        });
        found.unwrap_or(Self::Other)
    }
}

/// The languages that Windows can read itself, once their packs are installed, by the names of these.
#[rustfmt::skip]
const PACKS: [(&str, &str); 30] = [
    ("ar", "ar-SA"), ("bg", "bg-BG"), ("bs", "bs-LATN-BA"), ("cs", "cs-CZ"), ("da", "da-DK"), ("de", "de-DE"),
    ("el", "el-GR"), ("en", "en-US"), ("es", "es-ES"), ("fi", "fi-FI"), ("fr", "fr-FR"), ("hr", "hr-HR"),
    ("hu", "hu-HU"), ("it", "it-IT"), ("ja", "ja-JP"), ("ko", "ko-KR"), ("nb", "nb-NO"), ("nl", "nl-NL"),
    ("pl", "pl-PL"), ("pt", "pt-PT"), ("ro", "ro-RO"), ("ru", "ru-RU"), ("sk", "sk-SK"), ("sl", "sl-SI"),
    ("sr", "sr-CYRL-RS"), ("sr-Latn", "sr-LATN-RS"), ("sv", "sv-SE"), ("tr", "tr-TR"), ("zh-Hans", "zh-CN"),
    ("zh-Hant", "zh-TW"),
];

/// The command that installs the packs, if Windows has one for each of the languages.
fn packs(languages: &[Tag]) -> Option<Advice> {
    let name = |tag: &Tag| PACKS.iter().find(|(own, _)| *own == tag.as_str());
    let packs: Option<Vec<_>> = languages.iter().map(name).collect();
    let packs = packs.filter(|packs| !packs.is_empty())?;
    let commands: Vec<String> = (packs.iter())
        .map(|(_, pack)| {
            format!("Add-WindowsCapability -Online -Name \"Language.OCR~~~{pack}~0.0.1.0\"")
        })
        .collect();
    Some(Advice {
        command: Some(commands.join("; ")),
        note: "Run it in PowerShell as administrator. Or add the language in the settings of \
               Windows, under \"Time & language\"."
            .into(),
    })
}

/// How to get the data for these languages on this system, and Tesseract with it unless it
/// `is_installed`. Languages that Tesseract does not know are left out.
pub fn advice(languages: &[Tag], is_installed: bool) -> Advice {
    advice_on(System::current(), languages, is_installed)
}

fn advice_on(system: System, languages: &[Tag], is_installed: bool) -> Advice {
    let known = languages.iter().filter_map(Tag::language);
    let codes: Vec<&str> = known.map(|language| language.tesseract).collect();
    let command = |start: &str, program: &str, data: &dyn Fn(&str) -> String| {
        let program = (!is_installed || codes.is_empty()).then(|| program.to_owned());
        let packages = program
            .into_iter()
            .chain(codes.iter().map(|code| data(code)));
        let packages: Vec<String> = packages.collect();
        Advice {
            command: Some(format!("{start} {}", packages.join(" "))),
            note: String::new(),
        }
    };
    match system {
        System::Arch => command("sudo pacman -S --needed", "tesseract", &|code| {
            format!("tesseract-data-{code}")
        }),
        // Names of packages have no underscores there.
        System::Debian => command("sudo apt install", "tesseract-ocr", &|code| {
            format!("tesseract-ocr-{}", code.replace('_', "-"))
        }),
        System::Fedora => command("sudo dnf install", "tesseract", &|code| {
            format!("tesseract-langpack-{code}")
        }),
        System::Suse => command("sudo zypper install", "tesseract-ocr", &|code| {
            format!("tesseract-ocr-traineddata-{code}")
        }),
        // One package has all languages.
        System::MacOs => Advice {
            command: Some(match is_installed {
                true => "brew install tesseract-lang".into(),
                false => "brew install tesseract tesseract-lang".into(),
            }),
            note: String::new(),
        },
        System::Windows => {
            if let Some(packs) = packs(languages) {
                return packs;
            }
            let names: Vec<&str> = languages.iter().map(Tag::name).collect();
            let names = match names.is_empty() {
                true => "your languages".to_owned(),
                false => list(&names),
            };
            Advice {
                // Without the last one it would only look for a newer version.
                command: Some(format!(
                    "winget install --id tesseract-ocr.tesseract --exact --interactive{}",
                    if is_installed { " --force" } else { "" }
                )),
                note: format!(
                    "In the installer, select {names} under \"Additional language data\"."
                ),
            }
        }
        System::Other => {
            let what = match (is_installed, codes.is_empty()) {
                (false, true) => "Tesseract".to_owned(),
                (false, false) => format!("Tesseract and its data for {}", list(&codes)),
                (true, _) => format!("the Tesseract data for {}", list(&codes)),
            };
            Advice {
                command: None,
                note: format!("install {what} with the package manager of your system."),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(system: System, tags: &[&str], is_installed: bool) -> String {
        let tags: Vec<Tag> = tags.iter().map(|tag| Tag::new(tag)).collect();
        advice_on(system, &tags, is_installed).command.unwrap()
    }

    #[test]
    fn every_system_has_its_command() {
        for (system, expected) in [
            (
                System::Arch,
                "sudo pacman -S --needed tesseract tesseract-data-ukr tesseract-data-chi_sim",
            ),
            (
                System::Debian,
                "sudo apt install tesseract-ocr tesseract-ocr-ukr tesseract-ocr-chi-sim",
            ),
            (
                System::Fedora,
                "sudo dnf install tesseract tesseract-langpack-ukr tesseract-langpack-chi_sim",
            ),
            (
                System::Suse,
                "sudo zypper install tesseract-ocr tesseract-ocr-traineddata-ukr tesseract-ocr-traineddata-chi_sim",
            ),
            (System::MacOs, "brew install tesseract tesseract-lang"),
        ] {
            assert_eq!(command(system, &["uk", "zh-CN", "tlh"], false), expected);
        }
        assert_eq!(
            command(System::Arch, &["uk"], true),
            "sudo pacman -S --needed tesseract-data-ukr"
        );
        assert_eq!(
            command(System::Arch, &[], false),
            "sudo pacman -S --needed tesseract"
        );
    }

    #[test]
    fn where_there_is_no_command_it_is_said_in_words() {
        let tags = [Tag::new("uk"), Tag::new("de")];
        let windows = advice_on(System::Windows, &tags, true);
        assert!(windows.note.contains("select Ukrainian and German under"));
        assert!(windows.command.unwrap().ends_with("--interactive --force"));
        let other = advice_on(System::Other, &tags, false);
        assert_eq!(
            other.to_string(),
            "install Tesseract and its data for ukr and deu with the package manager of your system"
        );
    }

    #[test]
    fn windows_has_packs_for_some_languages() {
        let packs = command(System::Windows, &["de", "zh"], false);
        assert_eq!(
            packs,
            "Add-WindowsCapability -Online -Name \"Language.OCR~~~de-DE~0.0.1.0\"; \
             Add-WindowsCapability -Online -Name \"Language.OCR~~~zh-CN~0.0.1.0\""
        );
        // One of them has none, so another program has to read it, which can read the other as well.
        assert!(command(System::Windows, &["de", "uk"], false).starts_with("winget"));
        assert!(command(System::Windows, &[], false).starts_with("winget"));
        for (own, pack) in PACKS {
            assert_eq!(Tag::new(own).as_str(), own);
            assert_eq!(Tag::new(pack).as_str(), own);
        }
    }

    #[test]
    fn distributions_are_known_by_their_relatives() {
        for (release, system) in [
            ("NAME=x\nID=arch\n", System::Arch),
            ("ID=cachyos\nID_LIKE=arch\n", System::Arch),
            ("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n", System::Debian),
            (
                "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"",
                System::Suse,
            ),
            ("VERSION_ID=43\nID=fedora", System::Fedora),
            ("ID=nixos", System::Other),
            ("", System::Other),
        ] {
            assert_eq!(System::of_release(release), system, "{release}");
        }
    }
}
