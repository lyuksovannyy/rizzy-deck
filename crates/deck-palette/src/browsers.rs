//! Installed web browsers, the system's default, and opening addresses in them.
//!
//! | OS | Browsers | Default | Status |
//! |---|---|---|---|
//! | Linux | desktop entries that handle `x-scheme-handler/http(s)` | `xdg-settings`, `xdg-mime`, or else `mimeapps.list` | runs here |
//! | Windows | `SOFTWARE\Clients\StartMenuInternet` for the user and the machine | `UserChoice` of `https` | not run on this OS yet |
//! | macOS | bundles with a known bundle id | the `LSHandlers` of Launch Services | reading both is tested here; not run on this OS yet |

use crate::cache::Catalog;
use crate::item::Icon;
use crate::open::{CommandLine, OpenError};
use deck_core::paths::Paths;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// Stands for the address in [`BrowserLaunch::Command`].
pub const URL: &str = "{url}";

/// Identifies a browser on this machine: the desktop file id, the registry key or the bundle id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BrowserId(String);

impl BrowserId {
    /// An id.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BrowserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for BrowserId {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}

impl From<String> for BrowserId {
    fn from(id: String) -> Self {
        Self(id)
    }
}

/// What a browser descends from, which decides how to ask it for a private window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserFamily {
    /// Chrome, Chromium, Brave, Vivaldi and other relatives.
    Chromium,
    /// Microsoft Edge.
    Edge,
    /// Opera.
    Opera,
    /// Firefox, LibreWolf, Waterfox, Zen, Floorp and other relatives.
    Firefox,
    /// GNOME Web.
    Epiphany,
    /// KDE's Falkon.
    Falkon,
    /// qutebrowser.
    Qutebrowser,
    /// Safari, which has no option for private windows.
    Safari,
    /// Something else, whose options are not known.
    Other,
}

impl BrowserFamily {
    /// Guesses the family from the names of a browser: ids, titles or programs.
    pub fn detect(names: &[&str]) -> Self {
        const KNOWN: &[(&str, BrowserFamily)] = &[
            ("edge", BrowserFamily::Edge),
            ("opera", BrowserFamily::Opera),
            ("firefox", BrowserFamily::Firefox),
            ("librewolf", BrowserFamily::Firefox),
            ("waterfox", BrowserFamily::Firefox),
            ("floorp", BrowserFamily::Firefox),
            ("icecat", BrowserFamily::Firefox),
            ("palemoon", BrowserFamily::Firefox),
            ("mullvad", BrowserFamily::Firefox),
            ("zen", BrowserFamily::Firefox),
            ("brave", BrowserFamily::Chromium),
            ("vivaldi", BrowserFamily::Chromium),
            ("chrom", BrowserFamily::Chromium),
            ("thorium", BrowserFamily::Chromium),
            ("yandex", BrowserFamily::Chromium),
            ("epiphany", BrowserFamily::Epiphany),
            ("falkon", BrowserFamily::Falkon),
            ("qutebrowser", BrowserFamily::Qutebrowser),
            ("safari", BrowserFamily::Safari),
        ];
        // The first name that says anything decides: a title is less reliable than an id.
        let family = |name: &&str| {
            let name = name.to_lowercase();
            KNOWN.iter().find(|(part, _)| name.contains(part))
        };
        names.iter().find_map(family).map_or(Self::Other, |f| f.1)
    }

    /// The options before an address that open it in a private window; `None` if there are none.
    pub fn private_args(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Chromium => Some(&["--incognito"]),
            Self::Edge => Some(&["--inprivate"]),
            Self::Opera => Some(&["--private"]),
            Self::Firefox => Some(&["--private-window"]),
            Self::Epiphany => Some(&["--incognito-mode"]),
            Self::Falkon => Some(&["--private-browsing"]),
            Self::Qutebrowser => Some(&["--target", "private-window"]),
            Self::Safari | Self::Other => None,
        }
    }

    /// What the browser calls such a window.
    pub fn private_title(self) -> &'static str {
        match self {
            Self::Chromium => "Incognito Window",
            Self::Edge => "InPrivate Window",
            _ => "Private Window",
        }
    }
}

/// How a browser is started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserLaunch {
    /// By a command, in which [`URL`] stands for the address.
    Command(CommandLine),
    /// A macOS bundle, by `open`.
    Bundle(PathBuf),
}

/// An installed browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Browser {
    /// Identifies it.
    pub id: BrowserId,
    /// The name shown.
    pub name: String,
    /// Its icon.
    pub icon: Option<Icon>,
    /// What it descends from.
    pub family: BrowserFamily,
    /// How to start it.
    pub launch: BrowserLaunch,
    /// Whether it is the system's default.
    pub is_default: bool,
}

impl Browser {
    /// Whether it can open an address in a private window.
    pub fn has_private_windows(&self) -> bool {
        self.family.private_args().is_some()
    }

    /// The command that opens `url` in this browser.
    pub fn command(&self, url: &str, private: bool) -> Result<CommandLine, OpenError> {
        crate::open::check_url(url)?;
        let options = match private {
            true => self
                .family
                .private_args()
                .ok_or_else(|| OpenError::NoPrivateWindows(self.name.clone()))?,
            false => &[],
        };
        match &self.launch {
            BrowserLaunch::Command(line) => {
                let mut line = line.clone();
                if !line.args.iter().any(|arg| arg.contains(URL)) {
                    line.args.push(URL.to_owned());
                }
                let mut at = line.args.iter().position(|arg| arg.contains(URL));
                // Flatpak wraps the address as "@@u address @@".
                if let Some(i) = at
                    && i > 0
                    && line.args[i - 1].starts_with("@@")
                {
                    at = Some(i - 1);
                }
                let at = at.unwrap_or(line.args.len());
                line.args
                    .splice(at..at, options.iter().map(|option| (*option).to_owned()));
                for arg in &mut line.args {
                    if arg.contains(URL) {
                        *arg = arg.replace(URL, url);
                    }
                }
                Ok(line)
            }
            BrowserLaunch::Bundle(path) => {
                let path = path.to_string_lossy().into_owned();
                let mut args = Vec::new();
                if private {
                    // A running program does not see "--args", so another instance is started,
                    // which hands them over to the first one.
                    args.extend(["-n".to_owned(), "-a".into(), path, "--args".into()]);
                    args.extend(options.iter().map(|option| (*option).to_owned()));
                } else {
                    args.extend(["-a".to_owned(), path]);
                }
                args.push(url.to_owned());
                Ok(CommandLine::new("/usr/bin/open", args))
            }
        }
    }
}

/// The installed browsers, the default first and the others sorted by name.
pub type BrowserCatalog = Catalog<Vec<Browser>>;

/// The browsers of this machine, remembered in the cache directory between runs.
pub fn system_catalog(paths: &Paths) -> BrowserCatalog {
    Catalog::new(Some(paths.cache_dir.join("palette/browsers.json")), detect)
}

/// Finds the browsers of this machine. May take a moment.
pub fn detect() -> Vec<Browser> {
    #[cfg(windows)]
    let browsers = registry::detect();
    #[cfg(target_os = "macos")]
    let browsers = bundled::detect(
        crate::apps::bundles::scan(&crate::apps::bundles::system_dirs()),
        bundled::default_handler().as_deref(),
    );
    #[cfg(not(any(windows, target_os = "macos")))]
    let browsers = {
        let env = crate::apps::xdg::XdgEnv::from_env();
        let default = desktop::ask_default().or_else(|| desktop::configured_default(&env));
        desktop::detect(&env, default.as_deref())
    };
    sorted(browsers)
}

fn sorted(mut browsers: Vec<Browser>) -> Vec<Browser> {
    browsers.sort_by_cached_key(|browser| (!browser.is_default, browser.name.to_lowercase()));
    browsers
}

/// Browsers on Linux and the BSDs.
#[cfg(not(any(windows, target_os = "macos")))]
pub mod desktop {
    use super::*;
    use crate::apps::xdg::{self, XdgEnv};
    use std::process::{Command, Stdio};

    const HTTPS: &str = "x-scheme-handler/https";
    const HTTP: &str = "x-scheme-handler/http";

    /// The browsers among the desktop entries; `default` is the id of the default one.
    ///
    /// Other programs also claim web addresses to catch their own links, so only what calls itself
    /// a browser, belongs to a known family or is the default counts.
    pub fn detect(env: &XdgEnv, default: Option<&str>) -> Vec<Browser> {
        let mut files = xdg::desktop_files(env);
        files.retain(|file| {
            let is_default = default == Some(file.id.as_str());
            let handles = || {
                let types = file.list("MimeType");
                types.iter().any(|mime| mime == HTTP || mime == HTTPS)
            };
            let is_browser = || {
                file.list("Categories").iter().any(|c| c == "WebBrowser")
                    || BrowserFamily::detect(&[&file.id]) != BrowserFamily::Other
            };
            file.is_installed(env)
                && (is_default || (file.is_shown(env) && handles() && is_browser()))
        });
        let icons = xdg::icons_of(env, &files);
        files
            .iter()
            .filter_map(|file| {
                let name = file.name(env)?;
                let line = file.command(None, Some(URL), env)?;
                Some(Browser {
                    id: BrowserId::new(&file.id),
                    family: BrowserFamily::detect(&[&file.id, &line.program, &name]),
                    icon: file.icon().and_then(|icon| icons.find(&icon)),
                    launch: BrowserLaunch::Command(line),
                    is_default: default == Some(file.id.as_str()),
                    name,
                })
            })
            .collect()
    }

    /// Asks the desktop for the default browser, through `xdg-settings` and then `xdg-mime`.
    pub fn ask_default() -> Option<String> {
        let ask = |program: &str, args: &[&str]| {
            let output = Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            let id = String::from_utf8(output.stdout).ok()?;
            let id = id.lines().next()?.trim();
            (output.status.success() && id.ends_with(".desktop")).then(|| id.to_owned())
        };
        ask("xdg-settings", &["get", "default-web-browser"])
            .or_else(|| ask("xdg-mime", &["query", "default", HTTPS]))
    }

    /// The first installed default for `https` in the `mimeapps.list` files, for systems without
    /// xdg-utils.
    pub fn configured_default(env: &XdgEnv) -> Option<String> {
        let config = env.config_dirs.iter().cloned();
        let data = env.data_dirs.iter().map(|dir| dir.join("applications"));
        let desktops = env.desktops.iter();
        let mut names: Vec<_> = desktops
            .map(|desktop| format!("{}-mimeapps.list", desktop.to_lowercase()))
            .collect();
        names.push("mimeapps.list".into());
        let installed = |id: &String| {
            let mut dirs = env.data_dirs.iter();
            dirs.any(|dir| dir.join("applications").join(id).is_file())
        };
        config.chain(data).find_map(|dir| {
            names.iter().find_map(|name| {
                let file = xdg::KeyFile::load(&dir.join(name))?;
                let mut ids = [HTTPS, HTTP]
                    .into_iter()
                    .filter_map(|mime| file.list("Default Applications", mime))
                    .flatten();
                ids.find(installed)
            })
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::apps::xdg::tests::write;

        #[test]
        fn browsers_are_found_with_the_default_first() {
            let dir = tempfile::tempdir().unwrap();
            let env = XdgEnv {
                data_dirs: vec![dir.path().join("share")],
                config_dirs: vec![dir.path().join("config")],
                desktops: vec!["KDE".into()],
                ..XdgEnv::default()
            };
            let entry = |id: &str, name: &str, exec: &str, more: &str| {
                write(
                    dir.path().join(format!("share/applications/{id}.desktop")),
                    &format!(
                        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n\
                         MimeType=text/html;x-scheme-handler/https;\n{more}"
                    ),
                );
            };
            entry(
                "firefox",
                "Firefox",
                "firefox --name x %u",
                "Categories=Network;WebBrowser;",
            );
            entry("google-chrome", "Chrome", "google-chrome %U", "");
            entry("chatgpt", "ChatGPT", "chatgpt %U", "Categories=Utility;");
            entry("com.google.Chrome", "Chrome", "chrome %U", "NoDisplay=true");
            entry(
                "own",
                "Own",
                "own",
                "NoDisplay=true\nCategories=WebBrowser;",
            );
            write(
                dir.path().join("config/mimeapps.list"),
                "[Default Applications]\nx-scheme-handler/https=gone.desktop;own.desktop;\n",
            );
            let default = configured_default(&env);
            assert_eq!(default.as_deref(), Some("own.desktop"));
            let browsers = super::super::sorted(detect(&env, default.as_deref()));
            let ids: Vec<_> = browsers.iter().map(|b| b.id.as_str()).collect();
            assert_eq!(
                ids,
                ["own.desktop", "google-chrome.desktop", "firefox.desktop"]
            );
            assert!(browsers[0].is_default);
            let command = |i: usize, private| {
                let line = browsers[i].command("https://x.org/", private);
                line.map(|line| format!("{} {}", line.program, line.args.join(" ")))
            };
            assert_eq!(command(0, false).unwrap(), "own https://x.org/");
            assert!(matches!(
                command(0, true),
                Err(OpenError::NoPrivateWindows(_))
            ));
            assert_eq!(
                command(1, true).unwrap(),
                "google-chrome --incognito https://x.org/"
            );
            assert_eq!(
                command(2, true).unwrap(),
                "firefox --name x --private-window https://x.org/"
            );
        }
    }
}

/// Browsers on Windows. Not run on this OS yet.
#[cfg(windows)]
mod registry {
    use super::*;
    use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

    const CLIENTS: &str = r"SOFTWARE\Clients\StartMenuInternet";
    const CLIENTS_32: &str = r"SOFTWARE\WOW6432Node\Clients\StartMenuInternet";
    const CHOICE: &str =
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice";

    fn value(key: &Key, path: &str, name: &str) -> Option<String> {
        let value = key.open(path).ok()?.get_string(name).ok()?;
        (!value.trim().is_empty()).then_some(value)
    }

    pub fn detect() -> Vec<Browser> {
        let default = value(CURRENT_USER, CHOICE, "ProgId");
        let mut browsers: Vec<Browser> = Vec::new();
        for (root, path) in [
            (CURRENT_USER, CLIENTS),
            (LOCAL_MACHINE, CLIENTS),
            (LOCAL_MACHINE, CLIENTS_32),
        ] {
            let Ok(clients) = root.open(path) else {
                continue;
            };
            let Ok(ids) = clients.keys() else { continue };
            for id in ids {
                // Internet Explorer only redirects to Edge.
                if id.eq_ignore_ascii_case("IEXPLORE.EXE")
                    || browsers.iter().any(|b| b.id.as_str() == id)
                {
                    continue;
                }
                if let Some(browser) = read(&clients, &id, default.as_deref()) {
                    browsers.push(browser);
                }
            }
        }
        browsers
    }

    fn read(clients: &Key, id: &str, default: Option<&str>) -> Option<Browser> {
        let command = value(clients, &format!(r"{id}\shell\open\command"), "")?;
        let program = program_of(&command)?;
        if !std::path::Path::new(&program).is_file() {
            return None;
        }
        // The name may be a reference to a resource, such as "@C:\\x.dll,-100".
        let name = value(clients, &format!(r"{id}\Capabilities"), "ApplicationName")
            .into_iter()
            .chain(value(clients, id, ""))
            .find(|name| !name.starts_with('@'))
            .unwrap_or_else(|| id.to_owned());
        let handler = value(
            clients,
            &format!(r"{id}\Capabilities\URLAssociations"),
            "https",
        );
        Some(Browser {
            id: BrowserId::new(id),
            icon: Some(Icon::FileIcon(PathBuf::from(&program))),
            family: BrowserFamily::detect(&[id, &name, &program]),
            launch: BrowserLaunch::Command(CommandLine::new(program, [URL])),
            is_default: handler
                .zip(default)
                .is_some_and(|(handler, default)| handler.eq_ignore_ascii_case(default)),
            name,
        })
    }
}

/// The program of a Windows command line, without its arguments.
#[cfg(any(windows, test))]
fn program_of(command: &str) -> Option<String> {
    let command = command.trim();
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split_once('"')?.0,
        // Unquoted, the path may contain spaces.
        None => {
            let end = command
                .to_ascii_lowercase()
                .find(".exe")
                .map_or(command.len(), |at| at + 4);
            &command[..end]
        }
    };
    (!program.is_empty()).then(|| program.to_owned())
}

/// Browsers on macOS. Not run on this OS yet.
#[cfg(any(target_os = "macos", test))]
pub mod bundled {
    use super::*;
    use crate::apps::App;

    /// The bundle ids of browsers, in lower case.
    const KNOWN: &[(&str, BrowserFamily)] = &[
        ("com.apple.safari", BrowserFamily::Safari),
        ("com.apple.safaritechnologypreview", BrowserFamily::Safari),
        ("com.google.chrome", BrowserFamily::Chromium),
        ("com.google.chrome.beta", BrowserFamily::Chromium),
        ("com.google.chrome.dev", BrowserFamily::Chromium),
        ("com.google.chrome.canary", BrowserFamily::Chromium),
        ("org.chromium.chromium", BrowserFamily::Chromium),
        ("com.brave.browser", BrowserFamily::Chromium),
        ("com.brave.browser.beta", BrowserFamily::Chromium),
        ("com.brave.browser.nightly", BrowserFamily::Chromium),
        ("com.vivaldi.vivaldi", BrowserFamily::Chromium),
        ("ru.yandex.desktop.yandex-browser", BrowserFamily::Chromium),
        ("com.microsoft.edgemac", BrowserFamily::Edge),
        ("com.microsoft.edgemac.beta", BrowserFamily::Edge),
        ("com.microsoft.edgemac.dev", BrowserFamily::Edge),
        ("com.operasoftware.opera", BrowserFamily::Opera),
        ("com.operasoftware.operagx", BrowserFamily::Opera),
        ("org.mozilla.firefox", BrowserFamily::Firefox),
        (
            "org.mozilla.firefoxdeveloperedition",
            BrowserFamily::Firefox,
        ),
        ("org.mozilla.nightly", BrowserFamily::Firefox),
        ("io.gitlab.librewolf-community", BrowserFamily::Firefox),
        ("org.mozilla.librewolf", BrowserFamily::Firefox),
        ("net.waterfox.waterfox", BrowserFamily::Firefox),
        ("app.zen-browser.zen", BrowserFamily::Firefox),
        ("org.mozilla.floorp", BrowserFamily::Firefox),
        ("net.mullvad.mullvadbrowser", BrowserFamily::Firefox),
        ("company.thebrowser.browser", BrowserFamily::Other),
        ("company.thebrowser.dia", BrowserFamily::Other),
        ("com.kagi.kagimacos", BrowserFamily::Other),
        ("com.duckduckgo.macos.browser", BrowserFamily::Other),
    ];

    /// The browsers among the bundles; `default` is the bundle id of the default one. Whatever is
    /// the default counts as a browser.
    pub fn detect(apps: Vec<App>, default: Option<&str>) -> Vec<Browser> {
        apps.into_iter()
            .filter_map(|app| {
                let id = app.id.to_lowercase();
                let is_default = default.is_some_and(|default| default.to_lowercase() == id);
                let known = KNOWN.iter().find(|(known, _)| *known == id);
                if known.is_none() && !is_default {
                    return None;
                }
                Some(Browser {
                    id: BrowserId::new(app.id),
                    name: app.name,
                    icon: app.icon,
                    family: known.map_or(BrowserFamily::Other, |(_, family)| *family),
                    launch: BrowserLaunch::Bundle(app.path?),
                    is_default,
                })
            })
            .collect()
    }

    /// Reads the default browser from the preferences of Launch Services.
    #[cfg(target_os = "macos")]
    pub(super) fn default_handler() -> Option<String> {
        const FILE: &str =
            "Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist";
        let handlers = plist::Value::from_file(std::env::home_dir()?.join(FILE));
        Some(handler_in(handlers.ok().as_ref()))
    }

    /// The bundle id that opens `https`. The system only writes it down once the user has chosen a
    /// browser; until then it is Safari.
    pub fn handler_in(preferences: Option<&plist::Value>) -> String {
        let find = |scheme: &str| {
            let handlers = preferences?.as_dictionary()?.get("LSHandlers")?;
            handlers.as_array()?.iter().find_map(|handler| {
                let handler = handler.as_dictionary()?;
                let text = |key: &str| handler.get(key)?.as_string();
                if !text("LSHandlerURLScheme")?.eq_ignore_ascii_case(scheme) {
                    return None;
                }
                text("LSHandlerRoleAll").or_else(|| text("LSHandlerRoleViewer"))
            })
        };
        find("https")
            .or_else(|| find("http"))
            .unwrap_or("com.apple.Safari")
            .to_owned()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::apps::Launch;

        fn app(id: &str, name: &str) -> App {
            let path = PathBuf::from(format!("/Applications/{name}.app"));
            App {
                id: id.into(),
                name: name.into(),
                description: String::new(),
                keywords: Vec::new(),
                icon: None,
                path: Some(path.clone()),
                launch: Launch::Open(path),
                actions: Vec::new(),
            }
        }

        #[test]
        fn known_bundles_and_the_default_are_browsers() {
            let xml =
                br#"<?xml version="1.0"?><plist version="1.0"><dict><key>LSHandlers</key><array>
                <dict><key>LSHandlerContentType</key><string>public.html</string></dict>
                <dict><key>LSHandlerURLScheme</key><string>https</string>
                <key>LSHandlerRoleAll</key><string>com.brave.browser</string></dict>
                </array></dict></plist>"#;
            let plist = plist::Value::from_reader_xml(&xml[..]).unwrap();
            let default = handler_in(Some(&plist));
            assert_eq!(default, "com.brave.browser");
            assert_eq!(handler_in(None), "com.apple.Safari");
            let browsers = detect(
                vec![
                    app("com.apple.Safari", "Safari"),
                    app("com.apple.TextEdit", "TextEdit"),
                    app("com.brave.Browser", "Brave Browser"),
                ],
                Some(&default),
            );
            assert_eq!(browsers.len(), 2);
            assert!(browsers[1].is_default);
            let args = |i: usize, private| browsers[i].command("https://x.org/", private);
            assert_eq!(
                args(0, false).unwrap().args,
                ["-a", "/Applications/Safari.app", "https://x.org/"]
            );
            assert!(args(0, true).is_err());
            assert_eq!(
                args(1, true).unwrap().args,
                [
                    "-n",
                    "-a",
                    "/Applications/Brave Browser.app",
                    "--args",
                    "--incognito",
                    "https://x.org/"
                ]
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_are_told_apart() {
        use BrowserFamily as F;
        for (name, family) in [
            ("microsoft-edge.desktop", F::Edge),
            ("brave-browser.desktop", F::Chromium),
            ("org.mozilla.firefox.desktop", F::Firefox),
            ("app.zen_browser.zen", F::Firefox),
            ("org.gnome.Epiphany.desktop", F::Epiphany),
            ("something", F::Other),
        ] {
            assert_eq!(F::detect(&[name]), family, "{name}");
        }
        assert_eq!(F::detect(&["x", "/usr/bin/chromium"]), F::Chromium);
    }

    #[test]
    fn options_go_before_the_flatpak_markers() {
        let args = "run --command=firefox --file-forwarding org.mozilla.firefox @@u {url} @@";
        let browser = Browser {
            id: "org.mozilla.firefox.desktop".into(),
            name: "Firefox".into(),
            icon: None,
            family: BrowserFamily::Firefox,
            launch: BrowserLaunch::Command(CommandLine::new("flatpak", args.split(' '))),
            is_default: false,
        };
        let line = browser.command("https://x.org/?q={url}", true).unwrap();
        assert_eq!(
            line.args.join(" "),
            "run --command=firefox --file-forwarding org.mozilla.firefox \
             --private-window @@u https://x.org/?q={url} @@"
        );
        assert!(matches!(
            browser.command("--evil", false),
            Err(OpenError::BadUrl(_))
        ));
    }

    #[test]
    fn programs_are_cut_from_command_lines() {
        for command in [
            r#""C:\Program Files\X\x.exe" -url "%1""#,
            r"C:\Program Files\X\x.exe -url",
            r"C:\Program Files\X\x.exe",
        ] {
            assert_eq!(
                program_of(command).as_deref(),
                Some(r"C:\Program Files\X\x.exe")
            );
        }
        assert_eq!(program_of(""), None);
    }
}
