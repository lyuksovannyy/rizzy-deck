//! What the palette shows: rows, their actions and what an action asks for.

use crate::browsers::BrowserId;
use deck_core::command::Invocation;
use deck_core::shortcut::Shortcut;
use deck_core::toml;
use deck_layout::LayoutId;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// The picture of a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Icon {
    /// An icon of the application's own set, by name, such as "calculator".
    Symbol(String),
    /// An image file (PNG or SVG).
    Image(PathBuf),
    /// The icon the system shows for this file: a macOS bundle, a Windows shortcut or program, or a
    /// `shell:AppsFolder` path. The UI asks the system for it.
    FileIcon(PathBuf),
    /// A freedesktop theme icon that was not found as a file.
    Theme(String),
    /// An emoji.
    Emoji(String),
}

impl Icon {
    /// Reads what a user or a command wrote: an absolute path is an image, something that starts
    /// with a symbol outside ASCII is an emoji, and the rest is a name.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let first = text.chars().next()?;
        Some(if Path::new(text).is_absolute() {
            Self::Image(text.into())
        } else if !first.is_ascii() && !first.is_alphanumeric() {
            Self::Emoji(text.to_owned())
        } else {
            Self::Symbol(text.to_owned())
        })
    }

    /// An icon of the application's own set.
    pub fn symbol(name: &str) -> Self {
        Self::Symbol(name.to_owned())
    }
}

/// What stands at the right end of a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Accessory {
    /// Quiet text, such as "Application".
    Text(String),
    /// A badge, such as an alias.
    Tag(String),
    /// Key caps.
    Shortcut(Shortcut),
}

/// The group a row is in. Rows of a section are always next to each other.
///
/// [`Answer`](Self::Answer), [`Url`](Self::Url) and [`Recent`](Self::Recent) come first and
/// [`Fallback`](Self::Fallback) last; only a section with an exact alias goes above them. The others are ordered by their best row, so that the best
/// match is on top; on a tie, and for an empty query, they are in the order below.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Section {
    /// The result of a calculation.
    Answer,
    /// The query is itself an address.
    Url,
    /// Often and recently used rows, while the query is empty.
    Recent,
    /// Web searches, when the query asks for one.
    Web,
    /// Completions from a search engine, or what to do first while the query is empty.
    Suggestions,
    /// Commands of the application.
    Commands,
    /// Installed programs.
    Applications,
    /// The user's quick links.
    QuickLinks,
    /// Settings of the application.
    Settings,
    /// A section of another provider, by title.
    Custom(String),
    /// What works with any query.
    Fallback,
}

impl Section {
    /// The heading.
    pub fn title(&self) -> &str {
        match self {
            Self::Answer => "Calculator",
            Self::Url => "Open",
            Self::Recent => "Recent",
            Self::Web => "Web Search",
            Self::Suggestions => "Suggestions",
            Self::Commands => "Commands",
            Self::Applications => "Applications",
            Self::QuickLinks => "Quick Links",
            Self::Settings => "Settings",
            Self::Custom(title) => title,
            Self::Fallback => "Use with\u{2026}",
        }
    }

    /// Sorts before the scores: -1 at the top, 0 by score, 1 at the bottom.
    pub(crate) fn placement(&self) -> i8 {
        match self {
            Self::Answer | Self::Url | Self::Recent => -1,
            Self::Fallback => 1,
            _ => 0,
        }
    }

    pub(crate) fn order(&self) -> u8 {
        match self {
            Self::Answer => 0,
            Self::Url => 1,
            Self::Recent => 2,
            Self::Web => 3,
            Self::Suggestions => 4,
            Self::Commands => 5,
            Self::Applications => 6,
            Self::QuickLinks => 7,
            Self::Settings => 8,
            Self::Custom(_) => 9,
            Self::Fallback => 10,
        }
    }
}

/// A screen the palette can go to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// The AI chat.
    AiChat {
        /// What to put in the input; may be empty.
        prompt: String,
        /// Whether to send it at once.
        submit: bool,
    },
    /// The settings.
    Settings {
        /// The [descriptor id](deck_core::settings::SettingDescriptor::id) to scroll to.
        focus: Option<String>,
    },
    /// Another page of the application, by the name the application gave it.
    Page(String),
}

/// A text whose keyboard layout was fixed. It can be a password, so `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct FixedText {
    /// The text. Never log it.
    pub text: String,
    /// The layout to switch to afterwards; `None` leaves the active one.
    pub layout: Option<LayoutId>,
}

/// Without the text.
impl fmt::Debug for FixedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FixedText")
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

/// What happens when a row is chosen. [`Palette::perform`](crate::Palette::perform) carries it out.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Run a command.
    Invoke(Invocation),
    /// Open an address.
    OpenUrl {
        /// The address, with its scheme.
        url: String,
        /// The browser; `None` for the one from the settings, or else the system's.
        browser: Option<BrowserId>,
        /// In a private window.
        private: bool,
    },
    /// Put text on the clipboard.
    CopyText(String),
    /// Paste a text into the window that had the keyboard before the palette, and then switch the
    /// keyboard layout if it names one.
    PasteText(FixedText),
    /// Put a text on the clipboard and switch the keyboard layout, where keys cannot be pressed.
    CopyAndSwitch(FixedText),
    /// Open a file or directory with its default program.
    OpenPath(PathBuf),
    /// Show a file in the file manager.
    RevealPath(PathBuf),
    /// Start an installed program.
    LaunchApp {
        /// [`App::id`](crate::apps::App::id).
        app: String,
        /// [`AppAction::id`](crate::apps::AppAction::id), such as "new-private-window".
        action: Option<String>,
    },
    /// Change a setting without leaving the palette.
    SetSetting {
        /// The [descriptor id](deck_core::settings::SettingDescriptor::id).
        id: String,
        /// The new value.
        value: toml::Value,
    },
    /// Replace the text of the input, such as with a search keyword.
    SetQuery(String),
    /// Go to a screen.
    PushView(View),
}

/// An entry of a row's action panel.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemAction {
    /// What it does, such as "Copy Link".
    pub title: String,
    /// Its picture.
    pub icon: Option<Icon>,
    /// Keys that trigger it while the row is selected. The primary action has Enter anyway.
    pub shortcut: Option<Shortcut>,
    /// What it asks for.
    pub action: Action,
}

impl ItemAction {
    /// An action without icon and shortcut.
    pub fn new(title: impl Into<String>, action: Action) -> Self {
        Self {
            title: title.into(),
            icon: None,
            shortcut: None,
            action,
        }
    }

    /// Sets the icon.
    #[must_use]
    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Sets the shortcut.
    #[must_use]
    pub fn with_shortcut(mut self, shortcut: Shortcut) -> Self {
        self.shortcut = Some(shortcut);
        self
    }
}

/// A row.
#[derive(Clone, PartialEq)]
pub struct Item {
    /// Identifies the row between queries, as "provider:name". Usage counts and aliases go by it.
    pub id: String,
    /// The main text.
    pub title: String,
    /// Quieter text after it; may be empty.
    pub subtitle: String,
    /// A second line, such as how old something is; may be empty.
    pub detail: String,
    /// What Tab puts into the input, if the row completes what was typed.
    pub completion: Option<String>,
    /// The picture.
    pub icon: Option<Icon>,
    /// What stands at the right end, from left to right.
    pub accessories: Vec<Accessory>,
    /// The group it is in.
    pub section: Section,
    /// How well it fits: 0 to about 115 from [matching](crate::matching), more for an exact alias.
    /// The palette adds the usage of the row to it.
    pub score: f64,
    /// The byte ranges of the title that matched, for highlighting.
    pub title_matches: Vec<Range<usize>>,
    /// What Enter does.
    pub primary: ItemAction,
    /// The rest of the action panel.
    pub secondary: Vec<ItemAction>,
    /// Whether using the row is remembered. Off for rows made of the query, which the usage file
    /// would otherwise turn into a search history.
    pub tracked: bool,
    /// The id of another row that a use counts for: a search made of the query counts for the row of
    /// its engine, without what was searched.
    pub usage_id: Option<String>,
}

/// A row that is not [tracked](Item::tracked) is made of what the user typed, so of it there is only
/// the id.
impl fmt::Debug for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut item = f.debug_struct("Item");
        item.field("id", &self.id);
        // The title of a section of another provider may be made of it, too.
        if self.tracked || !matches!(self.section, Section::Custom(_)) {
            item.field("section", &self.section);
        }
        if self.tracked {
            item.field("title", &self.title)
                .field("subtitle", &self.subtitle)
                .field("score", &self.score)
                .field("primary", &self.primary)
                .field("secondary", &self.secondary);
        }
        item.finish_non_exhaustive()
    }
}

impl Item {
    /// A row with a title and a primary action, tracked, with score 0.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        section: Section,
        primary: ItemAction,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: String::new(),
            detail: String::new(),
            completion: None,
            icon: None,
            accessories: Vec::new(),
            section,
            score: 0.0,
            title_matches: Vec::new(),
            primary,
            secondary: Vec::new(),
            tracked: true,
            usage_id: None,
        }
    }

    /// Sets the subtitle.
    #[must_use]
    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// Sets the second line.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    /// Lets Tab replace the input by this.
    #[must_use]
    pub fn completing(mut self, input: impl Into<Option<String>>) -> Self {
        self.completion = input.into();
        self
    }

    /// Sets the icon.
    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<Option<Icon>>) -> Self {
        self.icon = icon.into();
        self
    }

    /// Adds an accessory.
    #[must_use]
    pub fn with_accessory(mut self, accessory: Accessory) -> Self {
        self.accessories.push(accessory);
        self
    }

    /// Sets the score.
    #[must_use]
    pub fn with_score(mut self, score: f64) -> Self {
        self.score = score;
        self
    }

    /// Takes the score and highlights of a match.
    #[must_use]
    pub fn with_match(mut self, matched: crate::matching::Matched) -> Self {
        self.score = matched.score;
        self.title_matches = matched.title_matches;
        self
    }

    /// Adds a secondary action.
    #[must_use]
    pub fn with_action(mut self, action: ItemAction) -> Self {
        self.secondary.push(action);
        self
    }

    /// Adds secondary actions.
    #[must_use]
    pub fn with_actions(mut self, actions: impl IntoIterator<Item = ItemAction>) -> Self {
        self.secondary.extend(actions);
        self
    }

    /// Makes using the row leave no trace.
    #[must_use]
    pub fn untracked(mut self) -> Self {
        self.tracked = false;
        self
    }

    /// Makes using the row count for the row `id`.
    #[must_use]
    pub fn counts_for(mut self, id: impl Into<String>) -> Self {
        self.usage_id = Some(id.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_told_apart() {
        assert_eq!(Icon::parse("mic"), Some(Icon::symbol("mic")));
        assert_eq!(Icon::parse(" 🎙️ "), Some(Icon::Emoji("🎙️".into())));
        assert_eq!(Icon::parse(""), None);
        let path = std::env::temp_dir().join("a.png");
        assert_eq!(
            Icon::parse(&path.to_string_lossy()),
            Some(Icon::Image(path))
        );
    }
}
