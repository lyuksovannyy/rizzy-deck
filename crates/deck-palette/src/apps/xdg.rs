//! Desktop entries of Linux and the BSDs, after the freedesktop.org Desktop Entry Specification.

use super::icons::IconFinder;
use super::{App, AppAction, Launch};
use crate::item::Icon;
use crate::open::CommandLine;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const MAIN: &str = "Desktop Entry";
/// Guards against links that go in circles.
const DEPTH: usize = 8;

/// Everything in the environment that decides which entries exist and how they read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XdgEnv {
    /// The data directories, the most important first.
    pub data_dirs: Vec<PathBuf>,
    /// The configuration directories, the most important first.
    pub config_dirs: Vec<PathBuf>,
    /// The names of the current desktop, such as "KDE".
    pub desktops: Vec<String>,
    /// The locales to look for in names, the best first, as [`locales`] makes them.
    pub locales: Vec<String>,
    /// The directories of programs.
    pub path: Vec<PathBuf>,
    /// The home directory.
    pub home: Option<PathBuf>,
}

impl XdgEnv {
    /// Reads the environment variables.
    pub fn from_env() -> Self {
        let home = std::env::home_dir();
        let var = |name: &str| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
        // Relative paths are to be ignored.
        let absolute = |dirs: String| -> Vec<PathBuf> {
            std::env::split_paths(&dirs)
                .filter(|dir| dir.is_absolute())
                .collect()
        };
        let dirs = |one: &str, below_home: &str, many: &str, fallback: &str| {
            let own = var(one).map(PathBuf::from).filter(|dir| dir.is_absolute());
            let own = own.or_else(|| Some(home.as_ref()?.join(below_home)));
            let mut dirs: Vec<_> = own.into_iter().collect();
            let shared = absolute(var(many).unwrap_or_else(|| fallback.into()));
            for dir in shared {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
            dirs
        };
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(var)
            .unwrap_or_default();
        Self {
            data_dirs: dirs(
                "XDG_DATA_HOME",
                ".local/share",
                "XDG_DATA_DIRS",
                "/usr/local/share:/usr/share",
            ),
            config_dirs: dirs("XDG_CONFIG_HOME", ".config", "XDG_CONFIG_DIRS", "/etc/xdg"),
            desktops: var("XDG_CURRENT_DESKTOP")
                .map(|names| names.split(':').map(str::to_owned).collect())
                .unwrap_or_default(),
            locales: locales(&var("LANGUAGE").unwrap_or_default(), &locale),
            path: absolute(var("PATH").unwrap_or_default()),
            home,
        }
    }
}

/// The keys to try for a translated value, best first, from `$LANGUAGE` and the locale
/// (`lang_COUNTRY.ENCODING@MODIFIER`).
pub fn locales(language: &str, locale: &str) -> Vec<String> {
    let is_none = |name: &str| {
        let name = name.split('.').next().unwrap_or(name);
        name.is_empty() || name == "C" || name == "POSIX"
    };
    if is_none(locale) {
        return Vec::new();
    }
    let mut keys = Vec::new();
    let names = language.split(':').filter(|name| !is_none(name));
    for name in names.chain([locale]) {
        let (name, modifier) = match name.split_once('@') {
            Some((name, modifier)) => (name, Some(modifier)),
            None => (name, None),
        };
        let name = name.split('.').next().unwrap_or(name);
        let lang = name.split('_').next().unwrap_or(name);
        let with = |name: &str| modifier.map(|modifier| format!("{name}@{modifier}"));
        let candidates = [
            with(name),
            Some(name.to_owned()),
            with(lang),
            Some(lang.to_owned()),
        ];
        for key in candidates.into_iter().flatten() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// A file of `[Group]`s with `key=value` lines. Desktop entries, icon themes, `mimeapps.list` and
/// the settings of KDE and GTK all use it.
#[derive(Debug, Clone, Default)]
pub struct KeyFile {
    groups: HashMap<String, HashMap<String, String>>,
}

impl KeyFile {
    /// Reads a file. Lines that make no sense are skipped.
    pub fn parse(text: &str) -> Self {
        let mut groups: HashMap<String, HashMap<String, String>> = HashMap::new();
        let mut group = None;
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                group = Some(name.to_owned());
                groups.entry(name.to_owned()).or_default();
            } else if let (Some(group), Some((key, value))) = (&group, line.split_once('='))
                && let Some(group) = groups.get_mut(group)
            {
                // Of duplicates the first counts.
                group
                    .entry(key.trim_end().to_owned())
                    .or_insert_with(|| value.trim_start().to_owned());
            }
        }
        Self { groups }
    }

    /// Reads a file from disk, whatever its encoding.
    pub fn load(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        Some(Self::parse(&String::from_utf8_lossy(&bytes)))
    }

    /// Whether there is such a group.
    pub fn has_group(&self, group: &str) -> bool {
        self.groups.contains_key(group)
    }

    /// The value as written, escapes included.
    pub fn raw(&self, group: &str, key: &str) -> Option<&str> {
        self.groups.get(group)?.get(key).map(String::as_str)
    }

    /// A string.
    pub fn string(&self, group: &str, key: &str) -> Option<String> {
        self.raw(group, key).map(unescape)
    }

    /// A string in the first of the locales that has it, or untranslated.
    pub fn localized(&self, group: &str, key: &str, locales: &[String]) -> Option<String> {
        self.localized_raw(group, key, locales).map(unescape)
    }

    fn localized_raw(&self, group: &str, key: &str, locales: &[String]) -> Option<&str> {
        locales
            .iter()
            .find_map(|locale| self.raw(group, &format!("{key}[{locale}]")))
            .or_else(|| self.raw(group, key))
    }

    /// A boolean; `false` if missing.
    pub fn flag(&self, group: &str, key: &str) -> bool {
        self.raw(group, key) == Some("true")
    }

    /// A list of strings separated by semicolons. `None` if missing.
    pub fn list(&self, group: &str, key: &str) -> Option<Vec<String>> {
        self.raw(group, key).map(split_list)
    }
}

fn split_list(raw: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            ';' => items.push(std::mem::take(&mut item)),
            '\\' => match chars.next() {
                Some(';') => item.push(';'),
                Some(other) => item.extend(['\\', other]),
                None => item.push('\\'),
            },
            c => item.push(c),
        }
    }
    items.push(item);
    items.retain(|item| !item.trim().is_empty());
    items.iter().map(|item| unescape(item.trim())).collect()
}

fn unescape(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => text.push(' '),
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            Some('\\') => text.push('\\'),
            Some(other) => text.extend(['\\', other]),
            None => text.push('\\'),
        }
    }
    text
}

/// The programs that were chosen for types of files and addresses, from the `mimeapps.list` files after the
/// freedesktop.org MIME Applications Associations Specification.
#[derive(Debug, Clone, Default)]
pub struct Defaults {
    /// The files that there are, the most important first.
    files: Vec<KeyFile>,
    data_dirs: Vec<PathBuf>,
}

impl Defaults {
    /// Reads the files of the user, of the system and of the current desktop.
    pub fn load(env: &XdgEnv) -> Self {
        let config = env.config_dirs.iter().cloned();
        let data = env.data_dirs.iter().map(|dir| dir.join("applications"));
        let desktops = env.desktops.iter();
        let mut names: Vec<_> = desktops
            .map(|desktop| format!("{}-mimeapps.list", desktop.to_lowercase()))
            .collect();
        names.push("mimeapps.list".into());
        let files = config
            .chain(data)
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)));
        Self {
            files: files.filter_map(|file| KeyFile::load(&file)).collect(),
            data_dirs: env.data_dirs.clone(),
        }
    }

    /// The id of the first installed program that was chosen for one of these types. `None` if nobody chose, and
    /// then the desktop takes any that offers itself.
    pub fn of(&self, types: &[&str]) -> Option<String> {
        let installed = |id: &String| {
            let mut dirs = self.data_dirs.iter();
            dirs.any(|dir| dir.join("applications").join(id).is_file())
        };
        self.files.iter().find_map(|file| {
            let mut ids = types
                .iter()
                .filter_map(|mime| file.list("Default Applications", mime))
                .flatten();
            ids.find(installed)
        })
    }
}

/// What the field codes of an `Exec` line stand for.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExecFields<'a> {
    /// The address for `%u` and `%U`; files (`%f`, `%F`) are never given.
    pub url: Option<&'a str>,
    /// The translated name, for `%c`.
    pub name: &'a str,
    /// The `Icon` key, for `%i`.
    pub icon: Option<&'a str>,
    /// The desktop file, for `%k`.
    pub file: &'a str,
}

/// Splits an `Exec` line (with the escapes of strings already undone) into arguments and expands
/// its field codes. `None` if it is empty or a quote is not closed.
pub fn parse_exec(exec: &str, fields: ExecFields<'_>) -> Option<Vec<String>> {
    let mut args: Vec<String> = Vec::new();
    let mut chars = exec.trim().chars().peekable();
    while let Some(first) = chars.peek().copied() {
        if first.is_whitespace() {
            chars.next();
            continue;
        }
        let mut arg = String::new();
        // An argument that is only a code for something that is not there disappears; `""` stays.
        let mut keep = false;
        let mut icon = None;
        while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
            match c {
                '"' => {
                    keep = true;
                    loop {
                        match chars.next()? {
                            '"' => break,
                            '\\' => arg.push(chars.next()?),
                            // The specification forbids codes in quotes, but `"%u"` occurs. Only
                            // the harmless "%%" is undone.
                            '%' if chars.next_if_eq(&'%').is_some() => arg.push('%'),
                            '%' if chars.next_if(|c| "uU".contains(*c)).is_some() => {
                                arg.push_str(fields.url.unwrap_or_default());
                                keep = fields.url.is_some();
                            }
                            '%' if chars.next_if(|c| "fF".contains(*c)).is_some() => keep = false,
                            c => arg.push(c),
                        }
                    }
                }
                '\\' => {
                    keep = true;
                    arg.push(chars.next()?);
                }
                '%' => match chars.next() {
                    Some('%') => {
                        keep = true;
                        arg.push('%');
                    }
                    Some('u' | 'U') => {
                        arg.push_str(fields.url.unwrap_or_default());
                        keep |= fields.url.is_some();
                    }
                    Some('c') => {
                        keep = true;
                        arg.push_str(fields.name);
                    }
                    Some('k') => {
                        keep = true;
                        arg.push_str(fields.file);
                    }
                    Some('i') => icon = fields.icon.filter(|icon| !icon.is_empty()),
                    // %f and %F: no files. %d %D %n %N %v %m: deprecated, to be removed.
                    _ => {}
                },
                c => {
                    keep = true;
                    arg.push(c);
                }
            }
        }
        if let Some(icon) = icon {
            args.extend(["--icon".to_owned(), icon.to_owned()]);
        }
        if keep {
            args.push(arg);
        }
    }
    (!args.is_empty() && !args[0].is_empty()).then_some(args)
}

/// Finds a program by path or name in `dirs`.
pub fn find_program(program: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    deck_core::executables::find_in(program, dirs)
}

/// A desktop file that was found, not yet judged.
#[derive(Debug, Clone)]
pub struct DesktopFile {
    /// Its path below `applications`, with "-" for "/".
    pub id: String,
    /// Where it is.
    pub path: PathBuf,
    /// What it says.
    pub keys: KeyFile,
}

/// Reads all desktop files. One in a more important directory hides others with its id, even if it
/// is itself hidden: that is how users remove an entry.
pub fn desktop_files(env: &XdgEnv) -> Vec<DesktopFile> {
    fn collect(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.extension().is_some_and(|ext| ext == "desktop") {
                files.push(path);
            } else if depth > 0 && path.is_dir() {
                collect(&path, depth - 1, files);
            }
        }
    }
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for dir in &env.data_dirs {
        let dir = dir.join("applications");
        let mut files = Vec::new();
        collect(&dir, DEPTH, &mut files);
        files.sort();
        for path in files {
            let Ok(relative) = path.strip_prefix(&dir) else {
                continue;
            };
            let id = relative.to_string_lossy().replace('/', "-");
            if seen.contains(&id) {
                continue;
            }
            if let Some(keys) = KeyFile::load(&path) {
                seen.insert(id.clone());
                found.push(DesktopFile { id, path, keys });
            }
        }
    }
    found
}

impl DesktopFile {
    /// Whether it is an installed program, shown in menus or not.
    pub fn is_installed(&self, env: &XdgEnv) -> bool {
        let keys = &self.keys;
        keys.raw(MAIN, "Type") == Some("Application")
            && !keys.flag(MAIN, "Hidden")
            && keys
                .string(MAIN, "TryExec")
                .is_none_or(|program| find_program(&program, &env.path).is_some())
    }

    /// Whether menus of the current desktop show it.
    pub fn is_shown(&self, env: &XdgEnv) -> bool {
        if self.keys.flag(MAIN, "NoDisplay") {
            return false;
        }
        let only = self.keys.list(MAIN, "OnlyShowIn");
        let not = self.keys.list(MAIN, "NotShowIn").unwrap_or_default();
        // The first desktop that either key names decides.
        for desktop in &env.desktops {
            if only.as_ref().is_some_and(|only| only.contains(desktop)) {
                return true;
            }
            if not.contains(desktop) {
                return false;
            }
        }
        only.is_none()
    }

    /// The translated name.
    pub fn name(&self, env: &XdgEnv) -> Option<String> {
        self.keys
            .localized(MAIN, "Name", &env.locales)
            .filter(|name| !name.trim().is_empty())
    }

    /// The `Icon` key.
    pub fn icon(&self) -> Option<String> {
        self.keys
            .string(MAIN, "Icon")
            .filter(|icon| !icon.is_empty())
    }

    /// A list, such as "Categories".
    pub fn list(&self, key: &str) -> Vec<String> {
        self.keys.list(MAIN, key).unwrap_or_default()
    }

    /// The command that starts it, or one of its actions, with an address or without.
    pub fn command(
        &self,
        action: Option<&str>,
        url: Option<&str>,
        env: &XdgEnv,
    ) -> Option<CommandLine> {
        let group = action.map(|action| format!("Desktop Action {action}"));
        let group = group.as_deref().unwrap_or(MAIN);
        let cwd = self
            .keys
            .string(MAIN, "Path")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        let args = match self.keys.string(group, "Exec") {
            Some(exec) => parse_exec(
                &exec,
                ExecFields {
                    url,
                    name: &self.keys.localized(group, "Name", &env.locales)?,
                    icon: self.icon().as_deref(),
                    file: &self.path.to_string_lossy(),
                },
            )?,
            // Without a command, the program is started over D-Bus.
            None if self.keys.flag(MAIN, "DBusActivatable") => {
                let mut args = vec!["gapplication".to_owned()];
                args.push(if action.is_some() { "action" } else { "launch" }.into());
                args.push(self.id.trim_end_matches(".desktop").to_owned());
                args.extend(action.or(url).map(str::to_owned));
                args
            }
            None => return None,
        };
        let mut args = args.into_iter();
        Some(CommandLine {
            program: args.next()?,
            args: args.collect(),
            cwd,
            terminal: self.keys.flag(MAIN, "Terminal"),
        })
    }

    fn app(&self, env: &XdgEnv, icons: &IconFinder) -> Option<App> {
        let name = self.name(env)?;
        let launch = Launch::Command(self.command(None, None, env)?);
        let keys = &self.keys;
        let description = keys
            .localized(MAIN, "GenericName", &env.locales)
            .filter(|generic| *generic != name)
            .or_else(|| keys.localized(MAIN, "Comment", &env.locales))
            .unwrap_or_default();
        let mut keywords = keys
            .localized_raw(MAIN, "Keywords", &env.locales)
            .map(split_list)
            .unwrap_or_default();
        // Untranslated names, because many people know a program by its English name, and the name
        // of the command.
        let program = match &launch {
            Launch::Command(line) => line.program.rsplit('/').next().map(str::to_owned),
            Launch::Open(_) => None,
        };
        let generic_program = |program: &String| {
            !matches!(
                program.as_str(),
                "sh" | "bash" | "env" | "flatpak" | "snap" | "python3" | "gapplication" | "steam"
            )
        };
        let more = [
            keys.string(MAIN, "Name"),
            keys.string(MAIN, "GenericName"),
            program.filter(generic_program),
        ];
        for word in more.into_iter().flatten() {
            if word != name && word != description && !keywords.contains(&word) {
                keywords.push(word);
            }
        }
        let action = |id: &String| {
            let group = format!("Desktop Action {id}");
            Some(AppAction {
                id: id.clone(),
                name: keys.localized(&group, "Name", &env.locales)?,
                icon: keys
                    .string(&group, "Icon")
                    .and_then(|icon| icons.find(&icon)),
                launch: Launch::Command(self.command(Some(id), None, env)?),
            })
        };
        Some(App {
            id: self.id.clone(),
            name,
            description,
            keywords,
            icon: self.icon().and_then(|icon| icons.find(&icon)),
            path: Some(self.path.clone()),
            launch,
            actions: self.list("Actions").iter().filter_map(action).collect(),
        })
    }

    fn icon_names(&self) -> impl Iterator<Item = String> {
        let actions = self.list("Actions").into_iter();
        let actions =
            actions.filter_map(|id| self.keys.string(&format!("Desktop Action {id}"), "Icon"));
        self.icon().into_iter().chain(actions)
    }
}

/// Finds the icons of desktop files.
pub(crate) fn icons_of<'a>(
    env: &XdgEnv,
    files: impl IntoIterator<Item = &'a DesktopFile>,
) -> IconFinder {
    let names = files.into_iter().flat_map(DesktopFile::icon_names);
    IconFinder::new(env, names.collect())
}

/// Finds the programs that menus of the current desktop show.
pub fn scan(env: &XdgEnv) -> Vec<App> {
    let mut files = desktop_files(env);
    files.retain(|file| file.is_installed(env) && file.is_shown(env));
    let icons = icons_of(env, &files);
    files
        .iter()
        .filter_map(|file| {
            let app = file.app(env, &icons);
            if app.is_none() {
                log::debug!("{} has no usable name or command", file.path.display());
            }
            app
        })
        .collect()
}

/// The icon as the palette shows it when no theme has it.
pub(crate) fn theme_icon(name: &str) -> Icon {
    Icon::Theme(name.to_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn exec(line: &str, url: Option<&str>) -> Option<Vec<String>> {
        parse_exec(
            line,
            ExecFields {
                url,
                name: "Näme",
                icon: Some("ico"),
                file: "/a/b.desktop",
            },
        )
    }

    fn words(line: &str) -> Option<Vec<String>> {
        Some(line.split('|').map(str::to_owned).collect())
    }

    #[test]
    fn field_codes_are_stripped() {
        for (line, expected) in [
            ("firefox %u", "firefox"),
            ("app %F --flag", "app|--flag"),
            ("app --open=%f", "app|--open="),
            ("app %i -t %c %k", "app|--icon|ico|-t|Näme|/a/b.desktop"),
            ("app 100%% %d %m", "app|100%"),
            (
                r#""/opt/My App/run" "a \"b\" \$c" "" x"#,
                r#"/opt/My App/run|a "b" $c||x"#,
            ),
            (r#"sh -c "echo 50%% \\ %q""#, r"sh|-c|echo 50% \ %q"),
            (r#"app "%u" z"#, "app|z"),
            ("  app\t a  ", "app|a"),
        ] {
            assert_eq!(exec(line, None), words(expected), "{line}");
        }
        for line in ["", "%u", "app \"open", "app \\"] {
            assert_eq!(exec(line, None), None, "{line}");
        }
    }

    #[test]
    fn addresses_are_filled_in() {
        let url = Some("https://x.org/?a=%20b");
        assert_eq!(
            exec("app --url=%u %U", url),
            words("app|--url=https://x.org/?a=%20b|https://x.org/?a=%20b")
        );
    }

    #[test]
    fn locales_are_tried_in_order() {
        assert_eq!(
            locales("", "sr_RS.UTF-8@latin"),
            ["sr_RS@latin", "sr_RS", "sr@latin", "sr"]
        );
        assert_eq!(locales("de:en", "de_AT.UTF-8"), ["de", "en", "de_AT"]);
        assert!(locales("de", "C.UTF-8").is_empty());
        assert!(locales("", "").is_empty());
    }

    #[test]
    fn lists_and_escapes() {
        let keys =
            KeyFile::parse("[a]\nl=x; y\\;z;\\s;;\ns = a\\nb\\\\c\\q\n# no\nbad\n[a]\ns=2\n");
        assert_eq!(keys.list("a", "l").unwrap(), ["x", "y;z", " "]);
        assert_eq!(keys.string("a", "s").unwrap(), "a\nb\\c\\q");
        assert_eq!(keys.list("a", "none"), None);
    }

    fn fixture(root: &Path) -> XdgEnv {
        let env = XdgEnv {
            data_dirs: vec![root.join("home"), root.join("usr")],
            desktops: vec!["KDE".into()],
            locales: locales("", "de_DE.UTF-8"),
            path: vec![root.join("bin")],
            ..XdgEnv::default()
        };
        let usr = root.join("usr/applications");
        write(
            usr.join("firefox.desktop"),
            "[Desktop Entry]\nType=Application\nName=Firefox\nName[de]=Feuerfuchs\n\
             GenericName=Web Browser\nGenericName[de]=Webbrowser\nKeywords=web;www;\n\
             Keywords[de]=Netz;\nIcon=firefox\nExec=/usr/lib/firefox/firefox %u\n\
             Path=/tmp\nActions=private;gone;\n\n\
             [Desktop Action private]\nName=Private Window\nName[de]=Privates Fenster\n\
             Exec=/usr/lib/firefox/firefox --private-window %u\n",
        );
        let entry = |name: &str, more: &str| {
            let text =
                format!("[Desktop Entry]\nType=Application\nName={name}\nExec={name}\n{more}");
            write(usr.join(format!("{name}.desktop")), &text);
        };
        entry("nodisplay", "NoDisplay=true\n");
        entry("hidden", "Hidden=true\n");
        entry("gnome", "OnlyShowIn=GNOME;\n");
        entry("kde", "OnlyShowIn=GNOME;KDE;\n");
        entry("notkde", "NotShowIn=KDE;\n");
        entry("untried", "TryExec=missing\n");
        entry("tried", "TryExec=tool\nTerminal=true\n");
        entry("sub/nested", "");
        entry("removed", "");
        write(
            root.join("home/applications/removed.desktop"),
            "[Desktop Entry]\nHidden=true\n",
        );
        write(
            usr.join("org.x.Bus.desktop"),
            "[Desktop Entry]\nType=Application\nName=Bus\nDBusActivatable=true\n",
        );
        write(
            usr.join("link.desktop"),
            "[Desktop Entry]\nType=Link\nName=Link\nURL=https://x.org\n",
        );
        write(root.join("bin/tool"), "");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(root.join("bin/tool"), mode).unwrap();
        env
    }

    #[test]
    fn entries_are_read_and_filtered() {
        let dir = tempfile::tempdir().unwrap();
        let apps = scan(&fixture(dir.path()));
        let mut names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Bus", "Feuerfuchs", "kde", "sub/nested", "tried"]);
        let find = |id: &str| apps.iter().find(|app| app.id == id).unwrap();

        let firefox = find("firefox.desktop");
        assert_eq!(firefox.description, "Webbrowser");
        assert_eq!(
            firefox.keywords,
            ["Netz", "Firefox", "Web Browser", "firefox"]
        );
        assert_eq!(firefox.icon, Some(Icon::Theme("firefox".into())));
        let Launch::Command(line) = &firefox.launch else {
            panic!()
        };
        assert_eq!(line.program, "/usr/lib/firefox/firefox");
        assert!(line.args.is_empty());
        assert_eq!(line.cwd, Some("/tmp".into()));
        assert_eq!(firefox.actions.len(), 1);
        assert_eq!(firefox.actions[0].name, "Privates Fenster");
        let Launch::Command(line) = &firefox.actions[0].launch else {
            panic!()
        };
        assert_eq!(line.args, ["--private-window"]);

        assert!(matches!(&find("tried.desktop").launch, Launch::Command(l) if l.terminal));
        assert!(matches!(&find("org.x.Bus.desktop").launch,
            Launch::Command(l) if l.args == ["launch", "org.x.Bus"]));
        find("sub-nested.desktop");
    }

    #[test]
    fn the_first_desktop_named_decides() {
        let file = |keys: &str| DesktopFile {
            id: String::new(),
            path: PathBuf::new(),
            keys: KeyFile::parse(&format!("[Desktop Entry]\n{keys}")),
        };
        let env = XdgEnv {
            desktops: vec!["Budgie".into(), "GNOME".into()],
            ..XdgEnv::default()
        };
        assert!(file("OnlyShowIn=GNOME;").is_shown(&env));
        assert!(!file("NotShowIn=GNOME;").is_shown(&env));
        assert!(file("OnlyShowIn=Budgie;\nNotShowIn=GNOME;").is_shown(&env));
        assert!(!file("OnlyShowIn=KDE;").is_shown(&env));
        assert!(file("").is_shown(&env));
    }
}
