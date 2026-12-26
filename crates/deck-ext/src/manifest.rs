//! The extension manifest: `manifest.json` in the extension's directory.
//!
//! ```json
//! {
//!   "manifest_version": 1,
//!   "id": "color-tools",
//!   "name": "Color Tools",
//!   "version": "1.0.0",
//!   "author": "rizzy-deck",
//!   "description": "Convert colors.",
//!   "entry": "App.tsx",
//!   "capabilities": { "palette": true, "clipboard": true },
//!   "commands": [{ "id": "open", "title": "Open Color Tools", "action": { "type": "page", "page": "main" } }],
//!   "palette": { "prefixes": ["#", "rgb("] },
//!   "pages": [{ "id": "main", "title": "Color Tools" }],
//!   "settings": [{ "key": "uppercase", "title": "Uppercase hex", "type": "toggle", "default": false }]
//! }
//! ```
//!
//! Unknown fields are errors, so a typo is not silently ignored. [`Manifest::parse`] checks
//! everything that can be checked without the directory; [`Manifest::load`] also checks that the
//! files it names are there and inside it.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use deck_core::command::{Command, CommandId};
use deck_core::fs::FsError;
use deck_core::shortcut::Shortcut;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capability::Capabilities;
use crate::error::{ExtError, ManifestError};
use crate::settings::SettingSpec;

/// The manifest's file name.
pub const MANIFEST_FILE: &str = "manifest.json";
/// The version of the format this build reads.
pub const MANIFEST_VERSION: u32 = 1;
/// What the ids of all extension commands start with.
pub const COMMAND_PREFIX: &str = "ext";

const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_TEXT: usize = 400;
const MAX_ENTRIES: usize = 64;

/// A parsed and checked manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The version of this format, [`MANIFEST_VERSION`].
    pub manifest_version: u32,
    /// The extension's id, also its directory's name: `a-z`, `0-9` and "-".
    pub id: String,
    /// The name people see.
    pub name: String,
    /// The version, such as "1.2.0".
    pub version: String,
    /// Who made it.
    #[serde(default)]
    pub author: String,
    /// What it does, in a sentence or two.
    #[serde(default)]
    pub description: String,
    /// An image file in the directory ("icon.svg") or the name of one of the app's icons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The code, in one file: a TSX, TS, JSX or JS module, or the `bundle.js` that `nsh build`
    /// makes. Other files of a build are not loaded, see [`EntryKind::Bundle`].
    pub entry: String,
    /// What it may reach.
    #[serde(default)]
    pub capabilities: Capabilities,
    /// The commands it adds.
    #[serde(default)]
    pub commands: Vec<CommandSpec>,
    /// What it adds to the palette.
    #[serde(default)]
    pub palette: PaletteSpec,
    /// Its pages in the main window.
    #[serde(default)]
    pub pages: Vec<ViewSpec>,
    /// Its inline views, pushed in the palette.
    #[serde(default)]
    pub panels: Vec<ViewSpec>,
    /// Its settings.
    #[serde(default)]
    pub settings: Vec<SettingSpec>,
}

/// A command the extension adds, registered as `ext.<extension>.<id>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSpec {
    /// Its id within the extension.
    pub id: String,
    /// What it does.
    pub title: String,
    /// A second line.
    #[serde(default)]
    pub subtitle: String,
    /// Extra words to find it by.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// An icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The global shortcut it starts with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<Shortcut>,
    /// What running it does. By default the extension gets a `deck.command` event.
    #[serde(default)]
    pub action: CommandAction,
}

/// What a contributed command does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommandAction {
    /// Sends the extension a `deck.command` event with the command's id and arguments.
    #[default]
    Event,
    /// Shows a page of the extension; the command's arguments are the page's parameters.
    Page {
        /// The page's id.
        page: String,
    },
    /// Pushes a panel of the extension in the palette.
    Panel {
        /// The panel's id.
        panel: String,
    },
}

/// What the extension adds to the palette.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PaletteSpec {
    /// Rows that are always there, found by their title and keywords.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<PaletteItem>,
    /// With the `palette` capability: the extension is asked only about queries that start with
    /// one of these (ignoring case). Without any, about every query.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prefixes: Vec<String>,
}

/// A row that is always in the palette.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaletteItem {
    /// Its id within the extension.
    pub id: String,
    /// The row's text.
    pub title: String,
    /// The text after it.
    #[serde(default)]
    pub subtitle: String,
    /// Extra words to find it by.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// An icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// What choosing it does.
    pub action: RowAction,
}

/// What choosing a palette row does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RowAction {
    /// Sends the extension a `deck.palette.select` event with the row's id and this data.
    Event {
        /// Anything the extension wants back.
        #[serde(default)]
        data: Value,
    },
    /// Shows a page of the extension.
    Page {
        /// The page's id.
        page: String,
        /// The parameters the page starts with.
        #[serde(default)]
        params: Value,
    },
    /// Pushes a panel of the extension in the palette.
    Panel {
        /// The panel's id.
        panel: String,
        /// The parameters the panel starts with.
        #[serde(default)]
        params: Value,
    },
    /// Invokes a command: one of the extension's own or one the capabilities name.
    Command {
        /// The full id, such as "soundboard.stop-all" or "ext.color-tools.open".
        command: String,
        /// Its arguments.
        #[serde(default)]
        args: Value,
    },
    /// Copies a text. Needs the `clipboard` capability.
    Copy {
        /// The text.
        text: String,
    },
    /// Opens a URL whose scheme the capabilities name.
    OpenUrl {
        /// The URL.
        url: String,
    },
}

/// A page or a panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewSpec {
    /// Its id within the extension.
    pub id: String,
    /// The title the app shows for it.
    pub title: String,
    /// An icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The height a panel asks for, in points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
}

/// What an entry is, by its file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// An ES module that runs as it is, such as the `bundle.js` of `nsh build`.
    ///
    /// Only this file is read: no chunks (do not build with `--split`) and no `assets/`, so
    /// images and fonts the code imports are not found. `nsh build` does not know `deck/ui`
    /// either; bundled code calls the app with `host.call("deck", ...)`, see [`crate::api`].
    Bundle,
    /// TSX, TS or JSX, compiled when it is loaded. One module: it imports only `nsh`, `nsh/*` and
    /// `deck/ui`.
    Source,
}

impl Manifest {
    /// Parses and checks a manifest's text.
    pub fn parse(json: &str) -> Result<Self, ManifestError> {
        // The version first: another version's fields would only confuse the error.
        let value: Value =
            serde_json::from_str(json).map_err(|e| ManifestError::Json(e.to_string()))?;
        if let Some(found) = value.get("manifest_version").and_then(Value::as_u64)
            && found != u64::from(MANIFEST_VERSION)
        {
            return Err(ManifestError::Version {
                found: u32::try_from(found).unwrap_or(u32::MAX),
                supported: MANIFEST_VERSION,
            });
        }
        // From the text again, for errors with a line and a column.
        let manifest: Self =
            serde_json::from_str(json).map_err(|e| ManifestError::Json(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Reads and checks the manifest of the extension in `dir`, with the files it names.
    pub fn load(dir: &Path) -> Result<Self, ExtError> {
        let path = dir.join(MANIFEST_FILE);
        let read = |source| {
            ExtError::File(FsError::Read {
                path: path.clone(),
                source,
            })
        };
        let size = std::fs::metadata(&path).map_err(read)?.len();
        if size > MAX_MANIFEST_BYTES {
            return Err(ExtError::TooLarge {
                path,
                limit: format!("{} KiB", MAX_MANIFEST_BYTES / 1024),
            });
        }
        let manifest = Self::parse(&std::fs::read_to_string(&path).map_err(read)?)?;
        manifest.entry_path(dir)?;
        if let Some(icon) = manifest.icon_file() {
            resolve(dir, "icon", icon)?;
        }
        Ok(manifest)
    }

    /// The entry's file, checked to be inside `dir` with symbolic links followed.
    pub fn entry_path(&self, dir: &Path) -> Result<PathBuf, ManifestError> {
        resolve(dir, "entry", &self.entry)
    }

    /// The icon, when it is a file of the extension rather than an icon name.
    pub fn icon_file(&self) -> Option<&str> {
        self.icon.as_deref().filter(|icon| icon.contains('.'))
    }

    /// What the entry is.
    pub fn entry_kind(&self) -> Result<EntryKind, ManifestError> {
        match Path::new(&self.entry).extension().and_then(|e| e.to_str()) {
            Some("js" | "mjs") => Ok(EntryKind::Bundle),
            Some("tsx" | "ts" | "jsx") => Ok(EntryKind::Source),
            // Bytecode is not validated by the VM: a crafted file corrupts memory.
            Some("nshc") => Err(ManifestError::field(
                "entry",
                "bytecode (.nshc) is not accepted; use the bundle.js that `nsh build` writes",
            )),
            _ => Err(ManifestError::field(
                "entry",
                format!(
                    "\"{}\" is not a .js, .mjs, .ts, .tsx or .jsx file",
                    self.entry
                ),
            )),
        }
    }

    /// The prefix of this extension's commands, `ext.<id>`.
    pub fn command_prefix(&self) -> String {
        format!("{COMMAND_PREFIX}.{}", self.id)
    }

    /// The contributed commands as the registry has them.
    pub fn deck_commands(&self) -> impl Iterator<Item = (Command, &CommandSpec)> {
        self.commands.iter().map(|spec| {
            let mut command = Command::new(
                format!("{}.{}", self.command_prefix(), spec.id),
                &spec.title,
            )
            .with_subtitle(&spec.subtitle)
            .with_category(&self.name)
            .with_keywords(spec.keywords.iter().cloned());
            command.icon.clone_from(&spec.icon);
            command.default_shortcut = spec.shortcut;
            (command, spec)
        })
    }

    /// Whether the command may be invoked: it is the extension's own or declared.
    pub fn may_invoke(&self, command: &str) -> bool {
        let id = CommandId::new(command);
        let own = self
            .commands
            .iter()
            .any(|c| id.as_str() == format!("{}.{}", self.command_prefix(), c.id));
        own || self.capabilities.allows_command(command)
    }

    /// The page with this id.
    pub fn page(&self, id: &str) -> Option<&ViewSpec> {
        self.pages.iter().find(|page| page.id == id)
    }

    /// The panel with this id.
    pub fn panel(&self, id: &str) -> Option<&ViewSpec> {
        self.panels.iter().find(|panel| panel.id == id)
    }

    /// Checks that a palette row's action does only what the extension may do.
    pub fn check_action(&self, action: &RowAction) -> Result<(), String> {
        let ok = |allowed: bool, message: &dyn Fn() -> String| {
            if allowed { Ok(()) } else { Err(message()) }
        };
        match action {
            RowAction::Event { .. } => Ok(()),
            RowAction::Page { page, .. } => ok(self.page(page).is_some(), &|| {
                format!("there is no page \"{page}\"")
            }),
            RowAction::Panel { panel, .. } => ok(self.panel(panel).is_some(), &|| {
                format!("there is no panel \"{panel}\"")
            }),
            RowAction::Command { command, .. } => ok(self.may_invoke(command), &|| {
                format!("the command \"{command}\" is not in capabilities.commands")
            }),
            RowAction::Copy { .. } => ok(self.capabilities.clipboard, &|| {
                "copying needs the clipboard capability".to_owned()
            }),
            RowAction::OpenUrl { url } => ok(self.capabilities.allows_url(url), &|| {
                "the URL's scheme is not in capabilities.open_url".to_owned()
            }),
        }
    }

    fn validate(&self) -> Result<(), ManifestError> {
        check_id("id", &self.id)?;
        // Devices on Windows, whatever their extension: no directory can have the name.
        if is_reserved_on_windows(&self.id) {
            return Err(ManifestError::field(
                "id",
                format!("\"{}\" is a reserved file name on Windows", self.id),
            ));
        }
        check_title("name", &self.name)?;
        check_version(&self.version)?;
        check_text("author", &self.author)?;
        check_text("description", &self.description)?;
        check_relative("entry", &self.entry)?;
        self.entry_kind()?;
        if let Some(icon) = &self.icon {
            check_icon("icon", icon, true)?;
        }
        self.capabilities.validate()?;

        for (field, len) in [
            ("commands", self.commands.len()),
            ("palette.items", self.palette.items.len()),
            ("palette.prefixes", self.palette.prefixes.len()),
            ("pages", self.pages.len()),
            ("panels", self.panels.len()),
            ("settings", self.settings.len()),
        ] {
            if len > MAX_ENTRIES {
                return Err(ManifestError::field(
                    field,
                    format!("{len} entries; at most {MAX_ENTRIES} are accepted"),
                ));
            }
        }

        for (field, views) in [("pages", &self.pages), ("panels", &self.panels)] {
            unique(field, "id", views.iter().map(|v| v.id.as_str()))?;
            for (i, view) in views.iter().enumerate() {
                check_id(&format!("{field}[{i}].id"), &view.id)?;
                check_title(&format!("{field}[{i}].title"), &view.title)?;
                if let Some(icon) = &view.icon {
                    check_icon(&format!("{field}[{i}].icon"), icon, false)?;
                }
                if view
                    .height
                    .is_some_and(|h| !h.is_finite() || !(48.0..=2000.0).contains(&h))
                {
                    return Err(ManifestError::field(
                        format!("{field}[{i}].height"),
                        "is not between 48 and 2000",
                    ));
                }
            }
        }

        unique(
            "commands",
            "id",
            self.commands.iter().map(|c| c.id.as_str()),
        )?;
        for (i, command) in self.commands.iter().enumerate() {
            let field = |name: &str| format!("commands[{i}].{name}");
            check_id(&field("id"), &command.id)?;
            check_title(&field("title"), &command.title)?;
            check_text(&field("subtitle"), &command.subtitle)?;
            if let Some(icon) = &command.icon {
                check_icon(&field("icon"), icon, false)?;
            }
            if let Some(shortcut) = command.shortcut {
                shortcut
                    .is_valid_global()
                    .map_err(|e| ManifestError::field(field("shortcut"), e.to_string()))?;
            }
            let missing = match &command.action {
                CommandAction::Page { page } if self.page(page).is_none() => Some(("page", page)),
                CommandAction::Panel { panel } if self.panel(panel).is_none() => {
                    Some(("panel", panel))
                }
                _ => None,
            };
            if let Some((kind, id)) = missing {
                return Err(ManifestError::field(
                    field("action"),
                    format!("there is no {kind} \"{id}\""),
                ));
            }
        }

        unique(
            "palette.items",
            "id",
            self.palette.items.iter().map(|item| item.id.as_str()),
        )?;
        for (i, item) in self.palette.items.iter().enumerate() {
            let field = |name: &str| format!("palette.items[{i}].{name}");
            check_id(&field("id"), &item.id)?;
            check_title(&field("title"), &item.title)?;
            check_text(&field("subtitle"), &item.subtitle)?;
            if let Some(icon) = &item.icon {
                check_icon(&field("icon"), icon, false)?;
            }
            self.check_action(&item.action)
                .map_err(|e| ManifestError::field(field("action"), e))?;
        }
        if !self.palette.prefixes.is_empty() && !self.capabilities.palette {
            return Err(ManifestError::field(
                "palette.prefixes",
                "are used only with the palette capability",
            ));
        }
        if self.palette.prefixes.iter().any(|p| p.trim().is_empty()) {
            return Err(ManifestError::field("palette.prefixes", "one is empty"));
        }

        unique(
            "settings",
            "key",
            self.settings.iter().map(|s| s.key.as_str()),
        )?;
        for (i, setting) in self.settings.iter().enumerate() {
            setting.validate(&format!("settings[{i}]"))?;
        }
        Ok(())
    }
}

/// The file `relative` names in `dir`: a file that exists and, with links followed, is inside.
fn resolve(dir: &Path, field: &str, relative: &str) -> Result<PathBuf, ManifestError> {
    check_relative(field, relative)?;
    let error = |e: std::io::Error| ManifestError::field(field, format!("\"{relative}\": {e}"));
    let root = dir.canonicalize().map_err(error)?;
    let file = root.join(relative).canonicalize().map_err(error)?;
    if !file.starts_with(&root) {
        return Err(ManifestError::field(
            field,
            format!("\"{relative}\" is outside the extension's directory"),
        ));
    }
    if !file.is_file() {
        return Err(ManifestError::field(
            field,
            format!("\"{relative}\" is not a file"),
        ));
    }
    Ok(file)
}

/// Whether `id` can name an extension, a command or a view.
pub(crate) fn is_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        && !id.starts_with('-')
        && !id.ends_with('-')
}

fn check_id(field: &str, id: &str) -> Result<(), ManifestError> {
    if is_id(id) {
        Ok(())
    } else {
        Err(ManifestError::field(
            field,
            format!("\"{id}\" is not 1 to 64 of a-z, 0-9 and \"-\" (not first or last)"),
        ))
    }
}

fn is_reserved_on_windows(id: &str) -> bool {
    matches!(id, "con" | "prn" | "aux" | "nul")
        || (id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && id.as_bytes()[3].is_ascii_digit())
}

fn check_title(field: &str, text: &str) -> Result<(), ManifestError> {
    if text.trim().is_empty() {
        return Err(ManifestError::field(field, "is empty"));
    }
    check_text(field, text)
}

fn check_text(field: &str, text: &str) -> Result<(), ManifestError> {
    if text.chars().count() > MAX_TEXT {
        return Err(ManifestError::field(
            field,
            format!("is longer than {MAX_TEXT} characters"),
        ));
    }
    if text.chars().any(char::is_control) {
        return Err(ManifestError::field(field, "has control characters"));
    }
    Ok(())
}

/// `MAJOR.MINOR.PATCH`, with an optional `-pre.release` part.
fn check_version(version: &str) -> Result<(), ManifestError> {
    let (numbers, pre) = version
        .split_once('-')
        .map_or((version, None), |(n, p)| (n, Some(p)));
    let parts: Vec<_> = numbers.split('.').collect();
    let valid = parts.len() == 3
        && parts.iter().all(|p| {
            (1..=9).contains(&p.len())
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        })
        && pre.is_none_or(|p| {
            !p.is_empty()
                && p.len() <= 64
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        });
    if valid {
        Ok(())
    } else {
        Err(ManifestError::field(
            "version",
            format!("\"{version}\" is not of the form 1.2.3 or 1.2.3-beta.1"),
        ))
    }
}

/// A path below the extension's directory, written with "/" on every OS.
fn check_relative(field: &str, path: &str) -> Result<(), ManifestError> {
    let plain = !path.is_empty()
        && !path.contains(['\\', ':', '\0'])
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
    if plain {
        Ok(())
    } else {
        Err(ManifestError::field(
            field,
            format!("\"{path}\" is not a path inside the extension's directory"),
        ))
    }
}

fn check_icon(field: &str, icon: &str, file: bool) -> Result<(), ManifestError> {
    if !icon.contains('.') {
        return check_id(field, icon);
    }
    if !file {
        return Err(ManifestError::field(
            field,
            "is not the name of one of the app's icons",
        ));
    }
    check_relative(field, icon)?;
    match Path::new(icon).extension().and_then(|e| e.to_str()) {
        Some("svg" | "png") => Ok(()),
        _ => Err(ManifestError::field(field, "is not an .svg or .png file")),
    }
}

fn unique<'a>(
    field: &str,
    key: &str,
    ids: impl Iterator<Item = &'a str>,
) -> Result<(), ManifestError> {
    let mut seen = BTreeSet::new();
    for (i, id) in ids.enumerate() {
        if !seen.insert(id) {
            return Err(ManifestError::field(
                format!("{field}[{i}].{key}"),
                format!("\"{id}\" is used twice"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// A small valid manifest, with the fields of `extra` over it.
    pub(crate) fn manifest_json(extra: Value) -> Value {
        let mut base = json!({
            "manifest_version": 1,
            "id": "demo",
            "name": "Demo",
            "version": "1.0.0",
            "entry": "App.tsx",
        });
        for (key, value) in extra.as_object().unwrap() {
            base[key] = value.clone();
        }
        base
    }

    pub(crate) fn manifest(extra: Value) -> Manifest {
        Manifest::parse(&manifest_json(extra).to_string()).unwrap()
    }

    fn error(extra: Value) -> String {
        Manifest::parse(&manifest_json(extra).to_string())
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn a_minimal_manifest_asks_for_nothing() {
        let m = manifest(json!({}));
        assert_eq!(m.capabilities, Capabilities::default());
        assert!(m.commands.is_empty() && m.pages.is_empty() && m.settings.is_empty());
        assert_eq!(m.entry_kind(), Ok(EntryKind::Source));
        let again: Manifest = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(m, again);
    }

    #[test]
    fn errors_name_the_field() {
        for (extra, expected) in [
            (json!({"id": "Demo"}), "id: \"Demo\""),
            (json!({"id": "../up"}), "id: "),
            (json!({"id": "a.b"}), "id: "),
            (json!({"id": "-a"}), "id: "),
            (json!({"id": "con"}), "id: \"con\" is a reserved"),
            (json!({"id": "lpt1"}), "id: \"lpt1\" is a reserved"),
            (json!({"name": "  "}), "name: is empty"),
            (json!({"name": "a\nb"}), "name: has control"),
            (json!({"version": "1.0"}), "version: \"1.0\""),
            (json!({"version": "01.0.0"}), "version: "),
            (json!({"version": "1.0.0-"}), "version: "),
            (json!({"entry": "../App.tsx"}), "entry: "),
            (json!({"entry": "/App.tsx"}), "entry: "),
            (json!({"entry": "a\\App.tsx"}), "entry: "),
            (json!({"entry": "App.py"}), "entry: \"App.py\""),
            (json!({"entry": "bundle.nshc"}), "entry: bytecode"),
            (json!({"icon": "icon.exe"}), "icon: "),
            (
                json!({"pages": [{"id": "a", "title": "A"}, {"id": "a", "title": "B"}]}),
                "pages[1].id: \"a\" is used twice",
            ),
            (
                json!({"panels": [{"id": "a", "title": "A", "height": 3}]}),
                "panels[0].height",
            ),
            (
                json!({"commands": [{"id": "x", "title": "X", "action": {"type": "page", "page": "no"}}]}),
                "commands[0].action: there is no page \"no\"",
            ),
            (
                json!({"commands": [{"id": "x", "title": "X", "shortcut": "A"}]}),
                "commands[0].shortcut",
            ),
            (
                json!({"palette": {"prefixes": ["#"]}}),
                "palette.prefixes: are used only",
            ),
            (
                json!({"palette": {"items": [{"id": "x", "title": "X",
                    "action": {"type": "copy", "text": "t"}}]}}),
                "palette.items[0].action: copying needs",
            ),
            (
                json!({"palette": {"items": [{"id": "x", "title": "X",
                    "action": {"type": "command", "command": "recorder.toggle"}}]}}),
                "palette.items[0].action: the command \"recorder.toggle\"",
            ),
        ] {
            let message = error(extra);
            assert!(message.starts_with(expected), "{message}");
        }
    }

    #[test]
    fn unknown_fields_and_versions_are_errors() {
        assert!(error(json!({"comands": []})).contains("comands"));
        assert_eq!(
            Manifest::parse(r#"{"manifest_version": 7, "whatever": 1}"#),
            Err(ManifestError::Version {
                found: 7,
                supported: 1
            })
        );
        let typo = json!({"key": "a", "title": "A", "type": "toggle", "defualt": true});
        assert!(error(json!({ "settings": [typo] })).contains("defualt"));
        // `min` is a field of another type.
        let foreign = json!({"key": "a", "title": "A", "type": "text", "min": 1});
        assert!(error(json!({ "settings": [foreign] })).contains("min"));
        let message = Manifest::parse("{\n  \"id\": \n}").unwrap_err().to_string();
        assert!(message.contains("line 3"), "{message}");
    }

    #[test]
    fn commands_are_named_below_the_extension() {
        let m = manifest(json!({
            "capabilities": {"commands": ["soundboard.*"]},
            "commands": [{"id": "go", "title": "Go", "subtitle": "Now"}]
        }));
        let (command, spec) = m.deck_commands().next().unwrap();
        assert_eq!(command.id.as_str(), "ext.demo.go");
        assert!(command.id.is_well_formed());
        assert_eq!(command.category, "Demo");
        assert_eq!(spec.action, CommandAction::Event);
        assert!(m.may_invoke("ext.demo.go"));
        assert!(m.may_invoke("soundboard.stop"));
        assert!(!m.may_invoke("ext.demo.other"));
        assert!(!m.may_invoke("ext.other.go"));
    }

    #[test]
    fn files_must_be_inside_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("demo");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join(MANIFEST_FILE),
            manifest_json(json!({})).to_string(),
        )
        .unwrap();
        let missing = Manifest::load(&root).unwrap_err().to_string();
        assert!(missing.contains("entry: \"App.tsx\""), "{missing}");

        std::fs::write(root.join("App.tsx"), "").unwrap();
        assert_eq!(Manifest::load(&root).unwrap().id, "demo");

        #[cfg(unix)]
        {
            std::fs::write(dir.path().join("secret.tsx"), "").unwrap();
            std::fs::remove_file(root.join("App.tsx")).unwrap();
            std::os::unix::fs::symlink(dir.path().join("secret.tsx"), root.join("App.tsx"))
                .unwrap();
            let outside = Manifest::load(&root).unwrap_err().to_string();
            assert!(outside.contains("outside"), "{outside}");
        }
    }
}
