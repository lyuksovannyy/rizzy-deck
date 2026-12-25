//! The `[palette]` section of the settings.

use crate::browsers::{Browser, BrowserId};
use crate::engines::{self, SearchEngine};
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::Platform;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_core::shortcut::Shortcut;
use serde::{Deserialize, Serialize};

/// A link the user defined, found by its name and opened by its keyword.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickLink {
    /// The name shown, which also identifies it.
    pub name: String,
    /// An address, or the path of a file or directory (`~` is the home directory). An address may
    /// hold `{query}` for text typed after the keyword, and so may a path, for a single name in it.
    pub target: String,
    /// A short name; may be empty. "keyword text" fills `{query}`.
    pub keyword: String,
    /// The icon, as [`Icon::parse`](crate::item::Icon::parse) reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The browser to open an address in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser: Option<BrowserId>,
}

/// Why a link or an alias cannot be kept.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EntryError {
    /// It has no name.
    #[error("a quick link needs a name")]
    NoName,
    /// It leads nowhere.
    #[error("a quick link needs an address, or the path of a file or folder")]
    NoTarget,
    /// The target is neither an address nor a path.
    #[error("{0:?} is neither an address nor the full path of a file or folder")]
    BadTarget(String),
    /// The keyword or alias could never be typed.
    #[error("{0:?} contains a space")]
    Space(String),
    /// Nothing to type.
    #[error("an alias needs something to type")]
    NoAlias,
}

impl QuickLink {
    /// Checks a link the user entered.
    pub fn check(&self) -> Result<(), EntryError> {
        if self.name.trim().is_empty() {
            return Err(EntryError::NoName);
        }
        let target = self.target.trim();
        if target.is_empty() {
            return Err(EntryError::NoTarget);
        }
        let example = crate::engines::fill(target, "x");
        let leads_somewhere = crate::address::detect(&example).is_some()
            || crate::providers::is_path(&crate::engines::fill_raw(target, "x"));
        if !leads_somewhere {
            return Err(EntryError::BadTarget(target.to_owned()));
        }
        if self.keyword.contains(char::is_whitespace) {
            return Err(EntryError::Space(self.keyword.clone()));
        }
        Ok(())
    }
}

impl Alias {
    /// Checks an alias the user entered. It may have spaces, unlike a keyword, which ends at one.
    pub fn check(&self) -> Result<(), EntryError> {
        match self.alias.trim() {
            "" => Err(EntryError::NoAlias),
            _ => Ok(()),
        }
    }
}

/// A short name for any row of the palette. Typing it exactly puts the row on top.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Alias {
    /// What to type.
    pub alias: String,
    /// The [id](crate::item::Item::id) of the row, such as "command:recorder.toggle".
    pub item: String,
}

/// How the palette behaves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaletteSettings {
    /// The global shortcut that shows and hides the palette.
    #[serde(with = "deck_core::shortcut::optional")]
    pub toggle_shortcut: Option<Shortcut>,
    /// The most rows shown, not counting those that work with any query.
    pub max_results: usize,
    /// The [`SearchEngine::id`] that searches without a keyword use.
    pub default_engine: String,
    /// The [`BrowserId`] to open addresses in; empty for the system's default.
    pub default_browser: String,
    /// Ask the search engine for completions while the query is a web search.
    pub suggestions: bool,
    /// Show commands.
    pub show_commands: bool,
    /// Show installed programs.
    pub show_applications: bool,
    /// Show settings.
    pub show_settings: bool,
    /// Calculate.
    pub show_calculator: bool,
    /// Offer web searches and addresses.
    pub show_web_search: bool,
    /// Offer to ask the AI.
    pub show_ai: bool,
    /// Show quick links.
    pub show_quick_links: bool,
    /// What a calculation starts with; empty for none. The same goes for the other prefixes. One
    /// that ends in a letter or digit needs a space after it.
    pub calculator_prefix: String,
    /// What a web search starts with.
    pub search_prefix: String,
    /// What a search among commands only starts with.
    pub command_prefix: String,
    /// What a question to the AI starts with.
    pub ai_prefix: String,
    /// The user's search engines. One with the id of a built-in engine replaces it.
    pub engines: Vec<SearchEngine>,
    /// The ids of built-in engines that are switched off.
    pub disabled_engines: Vec<String>,
    /// The user's links.
    pub quick_links: Vec<QuickLink>,
    /// The user's short names for rows.
    pub aliases: Vec<Alias>,
    /// The ids of providers that are switched off, such as those of extensions. The built-in ones
    /// have a `show_*` setting as well; either is enough.
    pub disabled_providers: Vec<String>,
}

/// Alt+Space, except on Linux, where KDE has its own launcher there and GNOME the window menu.
fn default_shortcut() -> Shortcut {
    let modifiers = match Platform::current() {
        Platform::Linux => Modifiers::CTRL | Modifiers::ALT,
        Platform::Windows | Platform::MacOs => Modifiers::ALT,
    };
    Shortcut::new(modifiers, Key::Space)
}

impl Default for PaletteSettings {
    fn default() -> Self {
        Self {
            toggle_shortcut: Some(default_shortcut()),
            max_results: 40,
            default_engine: "google".into(),
            default_browser: String::new(),
            suggestions: true,
            show_commands: true,
            show_applications: true,
            show_settings: true,
            show_calculator: true,
            show_web_search: true,
            show_ai: true,
            show_quick_links: true,
            calculator_prefix: "=".into(),
            search_prefix: "?".into(),
            command_prefix: ">".into(),
            ai_prefix: "@".into(),
            engines: Vec::new(),
            disabled_engines: Vec::new(),
            quick_links: Vec::new(),
            aliases: Vec::new(),
            disabled_providers: Vec::new(),
        }
    }
}

impl PaletteSettings {
    /// Whether a provider is switched on.
    pub fn is_enabled(&self, provider: &str) -> bool {
        use crate::providers as p;
        let builtin = match provider {
            p::COMMANDS => self.show_commands,
            p::APPLICATIONS => self.show_applications,
            p::SETTINGS => self.show_settings,
            p::CALCULATOR => self.show_calculator,
            p::WEB => self.show_web_search,
            p::SUGGESTIONS => self.show_web_search && self.suggestions,
            p::AI => self.show_ai,
            p::QUICK_LINKS => self.show_quick_links,
            _ => true,
        };
        builtin && !self.disabled_providers.iter().any(|id| id == provider)
    }
}

/// Registers the section in `store` with the engines and browsers there are now, so that the
/// settings page offers them and [`SettingsStore::set_value`] takes them.
/// [`Palette`](crate::Palette) calls it whenever they change. Do not register the section any other
/// way: it would offer the built-in engines only.
pub fn register(store: &SettingsStore, engines: &[SearchEngine], browsers: &[Browser]) {
    let engines = engines
        .iter()
        .map(|engine| (engine.id.clone(), engine.name.clone()));
    let browsers = browsers
        .iter()
        .map(|browser| (browser.id.to_string(), browser.name.clone()));
    store.register_with::<PaletteSettings>(descriptors(engines.collect(), browsers.collect()));
}

impl Section for PaletteSettings {
    const NAME: &'static str = "palette";

    fn descriptors() -> Vec<SettingDescriptor> {
        let builtin = engines::builtin().into_iter();
        let engines = builtin.map(|engine| (engine.id, engine.name)).collect();
        descriptors(engines, Vec::new())
    }
}

/// The descriptors with these engines and browsers, as (id, name), to choose from.
fn descriptors(
    engines: Vec<(String, String)>,
    browsers: Vec<(String, String)>,
) -> Vec<SettingDescriptor> {
    let new = |key: &str, title: &str, kind| {
        SettingDescriptor::new(PaletteSettings::NAME, key, title, kind)
    };
    let toggle = |key: &str, title: &str, description: &str| {
        new(key, title, SettingKind::Toggle).with_description(description)
    };
    let prefix = |key: &str, title: &str, description: &str| {
        new(key, title, SettingKind::Text)
            .with_description(description)
            .with_keywords(["prefix"])
    };
    let system = (String::new(), "System default".to_owned());
    let browsers = std::iter::once(system).chain(browsers);
    vec![
        new("toggle_shortcut", "Palette shortcut", SettingKind::Shortcut)
            .with_description("Shows and hides the command palette from anywhere.")
            .with_keywords(["hotkey", "launcher"]),
        new(
            "max_results",
            "Palette results",
            SettingKind::number(5.0, 200.0, 5.0),
        )
        .with_description("The most rows the palette shows.")
        .with_keywords(["limit", "maximum", "rows"]),
        new(
            "default_engine",
            "Search engine",
            SettingKind::choice(engines),
        )
        .with_description("Used for web searches without a keyword.")
        .with_keywords(["google", "web", "default"]),
        new("default_browser", "Browser", SettingKind::choice(browsers))
            .with_description("Where the palette opens web pages.")
            .with_keywords(["web", "default"]),
        toggle(
            "suggestions",
            "Search suggestions",
            "While you type a web search, send it to the search engine for completions.",
        )
        .with_keywords(["privacy", "autocomplete"]),
        toggle(
            "show_commands",
            "Commands in palette",
            "Find what rizzy-deck can do.",
        ),
        toggle(
            "show_applications",
            "Applications in palette",
            "Find and start installed programs.",
        )
        .with_keywords(["launcher", "apps"]),
        toggle(
            "show_settings",
            "Settings in palette",
            "Find settings, and switch them on or off in place.",
        ),
        toggle(
            "show_calculator",
            "Calculator in palette",
            "Show the result of a calculation as you type it.",
        )
        .with_keywords(["math"]),
        toggle(
            "show_web_search",
            "Web search in palette",
            "Offer to search the web and to open addresses.",
        ),
        toggle(
            "show_ai",
            "AI in palette",
            "Offer to ask the AI what you typed.",
        ),
        toggle(
            "show_quick_links",
            "Quick links in palette",
            "Find your quick links.",
        ),
        prefix(
            "calculator_prefix",
            "Calculator prefix",
            "Start with this to calculate.",
        ),
        prefix(
            "search_prefix",
            "Web search prefix",
            "Start with this to search the web.",
        ),
        prefix(
            "command_prefix",
            "Command prefix",
            "Start with this to find commands only.",
        ),
        prefix("ai_prefix", "AI prefix", "Start with this to ask the AI."),
        // Its editor also has `disabled_engines`, which are ids.
        new("engines", "Search engines", SettingKind::Entries)
            .with_description("Type a keyword and a space to search with one of these.")
            .with_keywords(["web", "keyword", "google", "custom", "hidden"]),
        new("quick_links", "Quick links", SettingKind::Entries)
            .with_description("Pages, files and folders to open by name or keyword.")
            .with_keywords(["bookmarks", "shortcuts"]),
        new("aliases", "Aliases", SettingKind::Entries)
            .with_description("Short names for anything the palette finds.")
            .with_keywords(["shortcuts", "names"]),
        new(
            "disabled_providers",
            "Hidden palette providers",
            SettingKind::List,
        )
        .with_description("Other sources of results that are switched off."),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_has_a_descriptor_and_survives_toml() {
        let store = SettingsStore::in_memory();
        register(&store, &engines::builtin(), &[]);
        let settings = PaletteSettings {
            toggle_shortcut: None,
            max_results: 10,
            engines: vec![SearchEngine::new("x", "X", "x", "https://x.org/{query}")],
            quick_links: vec![QuickLink {
                name: "Notes".into(),
                target: "~/notes".into(),
                browser: Some("firefox".into()),
                ..QuickLink::default()
            }],
            aliases: vec![Alias {
                alias: "rec".into(),
                item: "command:recorder.toggle".into(),
            }],
            ..PaletteSettings::default()
        };
        store.set(&settings).unwrap();
        assert_eq!(store.get::<PaletteSettings>(), settings);
        let table = deck_core::toml::Table::try_from(&settings).unwrap();
        let described: Vec<_> = PaletteSettings::descriptors()
            .into_iter()
            .map(|d| d.key)
            .collect();
        for key in table.keys().filter(|key| *key != "disabled_engines") {
            assert!(described.contains(key), "{key}");
            let id = format!("palette.{key}");
            let value = store.get_value(&id).unwrap();
            store.set_value(&id, value).unwrap();
        }
    }

    #[test]
    fn links_are_checked_before_they_are_kept() {
        let check = |name: &str, target: &str, keyword: &str| {
            QuickLink {
                name: name.into(),
                target: target.into(),
                keyword: keyword.into(),
                ..QuickLink::default()
            }
            .check()
        };
        for target in [
            "https://docs.rs",
            "docs.rs/{query}",
            "~/notes",
            "~/notes/{query}.md",
            "steam://run/1",
        ] {
            assert_eq!(check("Docs", target, "d"), Ok(()), "{target}");
        }
        assert_eq!(check(" ", "docs.rs", ""), Err(EntryError::NoName));
        assert_eq!(check("Docs", "", ""), Err(EntryError::NoTarget));
        for target in ["some words", "notes"] {
            let error = check("Docs", target, "").unwrap_err();
            assert_eq!(error, EntryError::BadTarget(target.into()));
        }
        let error = check("Docs", "docs.rs", "a b").unwrap_err();
        assert_eq!(error, EntryError::Space("a b".into()));
    }

    #[test]
    fn stores_do_not_share_their_choices() {
        std::thread::scope(|scope| {
            for thread in 0..4 {
                scope.spawn(move || {
                    let store = SettingsStore::in_memory();
                    let engine = format!("engine{thread}");
                    let engines = [SearchEngine::new(&engine, "X", "x", "https://x.org/%s")];
                    for _ in 0..200 {
                        register(&store, &engines, &[]);
                        let set = store.set_value("palette.default_engine", engine.as_str());
                        assert!(set.is_ok(), "{set:?}");
                    }
                });
            }
        });
    }

    #[test]
    fn the_default_shortcut_can_be_global() {
        let shortcut = PaletteSettings::default().toggle_shortcut.unwrap();
        assert_eq!(shortcut.is_valid_global(), Ok(()));
        let expected = if cfg!(target_os = "linux") {
            "Ctrl+Alt+Space"
        } else {
            "Alt+Space"
        };
        assert_eq!(shortcut.to_string(), expected);
    }
}
