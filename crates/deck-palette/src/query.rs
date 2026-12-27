//! Reading the input: prefixes, keywords and what a provider gets to see.

use crate::engines::{self, SearchEngine};
use crate::item::Accessory;
use crate::matching::{Field, Matched, TextMatcher};
use crate::providers;
use crate::settings::PaletteSettings;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The score of a row whose alias was typed exactly: above any match and any usage.
pub const ALIAS_SCORE: f64 = 1000.0;
/// The score of a row whose alias starts with the query.
const ALIAS_PREFIX_SCORE: f64 = 90.0;

/// The settings with everything derived from them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    /// The section as stored.
    pub settings: PaletteSettings,
    /// The engines in use, the user's first; see [`engines::merge`].
    pub engines: Vec<SearchEngine>,
}

impl Config {
    /// Derives the rest from the settings.
    pub fn new(settings: PaletteSettings) -> Self {
        let engines = engines::merge(&settings.engines, &settings.disabled_engines);
        Self { settings, engines }
    }

    /// An engine by id.
    pub fn engine(&self, id: &str) -> Option<&SearchEngine> {
        self.engines.iter().find(|engine| engine.id == id)
    }

    /// The default engine, or the first one if that is gone. `None` if all are switched off.
    pub fn default_engine(&self) -> Option<&SearchEngine> {
        self.engine(&self.settings.default_engine)
            .or(self.engines.first())
    }
}

/// Who the input is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Everybody.
    Root,
    /// The calculator only ("=").
    Calculator,
    /// Commands only (">").
    Commands,
    /// Web search only ("?", or the keyword of an engine and a space).
    Search {
        /// The id of the engine that was named; `None` for the default.
        engine: Option<String>,
    },
    /// The AI only ("@").
    Ai,
    /// One quick link (its keyword and a space); [`Query::text`] is what follows.
    QuickLink {
        /// The [name](crate::settings::QuickLink::name) of the link.
        name: String,
    },
}

/// Cuts a prefix off the input. One that ends like a word must also be one: "ai" is not the start of
/// "airplane".
fn strip_prefix<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return None;
    }
    let rest = input.strip_prefix(prefix)?;
    let ends = !prefix.ends_with(char::is_alphanumeric)
        || rest.is_empty()
        || rest.starts_with(char::is_whitespace);
    ends.then_some(rest)
}

/// The input that [`route`] reads as this prefix and text.
pub(crate) fn with_prefix(prefix: &str, text: &str) -> String {
    let prefix = prefix.trim();
    let space = if prefix.ends_with(char::is_alphanumeric) {
        " "
    } else {
        ""
    };
    format!("{prefix}{space}{text}")
}

/// Finds the route of an input and the text that is left. Prefixes and keywords of what is
/// [switched off](PaletteSettings::is_enabled) are ordinary text.
pub fn route<'a>(input: &'a str, config: &Config) -> (Route, &'a str) {
    let settings = &config.settings;
    let input = input.trim_start();
    let mut prefixes = [
        (
            &settings.calculator_prefix,
            providers::CALCULATOR,
            Route::Calculator,
        ),
        (
            &settings.search_prefix,
            providers::WEB,
            Route::Search { engine: None },
        ),
        (
            &settings.command_prefix,
            providers::COMMANDS,
            Route::Commands,
        ),
        (&settings.ai_prefix, providers::AI, Route::Ai),
    ];
    // The longest first, in case one starts with another.
    prefixes.sort_by_key(|(prefix, ..)| std::cmp::Reverse(prefix.len()));
    for (prefix, provider, route) in prefixes {
        if let Some(rest) = strip_prefix(input, prefix)
            && settings.is_enabled(provider)
        {
            return (route, rest.trim());
        }
    }
    if let Some((word, rest)) = input.split_once(char::is_whitespace) {
        let word = word.to_lowercase();
        let is_it = |keyword: &str| !keyword.is_empty() && keyword.to_lowercase() == word;
        let link = settings
            .quick_links
            .iter()
            .find(|link| is_it(&link.keyword) && engines::has_placeholder(&link.target));
        if let Some(link) = link.filter(|_| settings.is_enabled(providers::QUICK_LINKS)) {
            let name = link.name.clone();
            return (Route::QuickLink { name }, rest.trim());
        }
        let engine = config.engines.iter().find(|e| is_it(&e.keyword));
        if let Some(engine) = engine.filter(|_| settings.is_enabled(providers::WEB)) {
            let engine = Some(engine.id.clone());
            return (Route::Search { engine }, rest.trim());
        }
    }
    (Route::Root, input.trim())
}

/// Tells a query that a newer one replaced it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Generations(pub(crate) Arc<AtomicU64>);

/// An input on its way to the providers.
#[derive(Debug)]
pub struct Query {
    input: String,
    text: String,
    route: Route,
    matcher: TextMatcher,
    config: Arc<Config>,
    generation: u64,
    current: Generations,
}

impl Query {
    /// Reads `input`. The palette does this; it is public for testing providers.
    pub fn parse(input: &str, config: Arc<Config>) -> Self {
        Self::with_generation(input, config, 0, Generations::default())
    }

    pub(crate) fn with_generation(
        input: &str,
        config: Arc<Config>,
        generation: u64,
        current: Generations,
    ) -> Self {
        let (route, text) = route(input, &config);
        Self {
            input: input.to_owned(),
            text: text.to_owned(),
            route,
            matcher: TextMatcher::new(text),
            config,
            generation,
            current,
        }
    }

    /// The input as typed.
    pub fn input(&self) -> &str {
        &self.input
    }

    /// The input without its prefix or keyword, trimmed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The input that says `text` instead, to the calculator if this one is for the calculator alone.
    pub fn edited(&self, text: &str) -> String {
        match self.route {
            Route::Calculator => with_prefix(&self.config.settings.calculator_prefix, text),
            _ => text.to_owned(),
        }
    }

    /// Who it is for.
    pub fn route(&self) -> &Route {
        &self.route
    }

    /// The settings it was read with.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The number of the query; each is higher than the one before.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether a newer query replaced this one, so that nobody waits for the results.
    pub fn is_cancelled(&self) -> bool {
        self.current.0.load(Ordering::Acquire) != self.generation
    }

    /// Matches the text against a title and other fields.
    pub fn matches(&self, title: &str, fields: &[Field<'_>]) -> Option<Matched> {
        self.matcher.matches(title, fields)
    }

    /// Like [`Self::matches`] for the row `id`, which its aliases find as well.
    pub fn match_item(&self, id: &str, title: &str, fields: &[Field<'_>]) -> Option<Matched> {
        let mut matched = self.matches(title, fields);
        if self.text.is_empty() {
            return matched;
        }
        let text = self.text.to_lowercase();
        for alias in self.aliases(id) {
            let alias = alias.to_lowercase();
            let score = if alias == text {
                ALIAS_SCORE
            } else if alias.starts_with(&text) {
                ALIAS_PREFIX_SCORE
            } else {
                continue;
            };
            let matched = matched.get_or_insert_default();
            matched.score = matched.score.max(score);
        }
        matched
    }

    /// The aliases of a row.
    pub fn aliases(&self, id: &str) -> impl Iterator<Item = &str> {
        let aliases = self.config.settings.aliases.iter();
        aliases
            .filter(move |alias| alias.item == id)
            .map(|alias| alias.alias.trim())
            .filter(|alias| !alias.is_empty())
    }

    /// The aliases of a row as badges.
    pub fn alias_tags(&self, id: &str) -> Vec<Accessory> {
        self.aliases(id)
            .map(|alias| Accessory::Tag(alias.to_owned()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Alias, QuickLink};

    fn search(engine: &str) -> Route {
        Route::Search {
            engine: Some(engine.into()),
        }
    }

    #[test]
    fn prefixes_and_keywords_route() {
        let config = Config::new(PaletteSettings::default());
        for (input, expected, text) in [
            ("rec", Route::Root, "rec"),
            ("  start  recording ", Route::Root, "start  recording"),
            ("=1 + 2", Route::Calculator, "1 + 2"),
            ("? rust", Route::Search { engine: None }, "rust"),
            (">mute", Route::Commands, "mute"),
            ("@ why", Route::Ai, "why"),
            ("g rust", search("google"), "rust"),
            ("G rust", search("google"), "rust"),
            ("yt lofi beats", search("youtube"), "lofi beats"),
            ("gh gpui", search("github"), "gpui"),
            ("gh ", search("github"), ""),
            ("gh", Route::Root, "gh"),
            ("ghost x", Route::Root, "ghost x"),
        ] {
            assert_eq!(route(input, &config), (expected, text), "{input:?}");
        }
    }

    #[test]
    fn routing_is_configurable() {
        let mut settings = PaletteSettings {
            calculator_prefix: String::new(),
            search_prefix: "!".into(),
            command_prefix: "!!".into(),
            disabled_engines: vec!["github".into()],
            engines: vec![SearchEngine::new("my", "My", "g", "https://my.org/{query}")],
            quick_links: vec![
                QuickLink {
                    name: "Issue".into(),
                    keyword: "is".into(),
                    target: "https://x.org/{query}".into(),
                    ..QuickLink::default()
                },
                QuickLink {
                    name: "Home".into(),
                    keyword: "home".into(),
                    target: "https://x.org/".into(),
                    ..QuickLink::default()
                },
            ],
            ..PaletteSettings::default()
        };
        let config = Config::new(settings.clone());
        let to = |input| route(input, &config).0;
        assert_eq!(to("=1"), Route::Root);
        assert_eq!(to("!a"), Route::Search { engine: None });
        assert_eq!(to("!!a"), Route::Commands);
        assert_eq!(to("gh gpui"), Route::Root);
        assert_eq!(to("g x"), search("my"));
        assert_eq!(
            to("is 42"),
            Route::QuickLink {
                name: "Issue".into()
            }
        );
        // Without a placeholder there is nothing to fill.
        assert_eq!(to("home 42"), Route::Root);
        settings.show_web_search = false;
        assert_eq!(route("g x", &Config::new(settings)).0, Route::Root);
    }

    #[test]
    fn hidden_providers_leave_their_prefixes_alone() {
        let ids = ["calculator", "web", "commands", "ai", "quick_links"];
        let config = Config::new(PaletteSettings {
            quick_links: vec![QuickLink {
                name: "Issue".into(),
                keyword: "is".into(),
                target: "https://x.org/{query}".into(),
                ..QuickLink::default()
            }],
            disabled_providers: ids.map(str::to_owned).into(),
            ..PaletteSettings::default()
        });
        for input in ["=1", "?x", "g x", ">x", "@x", "is x"] {
            assert_eq!(route(input, &config), (Route::Root, input));
        }
    }

    #[test]
    fn a_prefix_that_is_a_word_ends_like_one() {
        let config = Config::new(PaletteSettings {
            ai_prefix: "ai ".into(),
            search_prefix: "web:".into(),
            ..PaletteSettings::default()
        });
        for (input, expected, text) in [
            ("airplane", Route::Root, "airplane"),
            ("ai", Route::Ai, ""),
            ("ai why", Route::Ai, "why"),
            ("web:x", Route::Search { engine: None }, "x"),
        ] {
            assert_eq!(route(input, &config), (expected, text), "{input:?}");
        }
        for prefix in ["ai ", "web:", "="] {
            let input = with_prefix(prefix, "x");
            assert_eq!(strip_prefix(&input, prefix).map(str::trim), Some("x"));
        }
    }

    #[test]
    fn a_missing_default_engine_falls_back() {
        let config = Config::new(PaletteSettings {
            default_engine: "gone".into(),
            ..PaletteSettings::default()
        });
        assert_eq!(config.default_engine().unwrap().id, "google");
    }

    #[test]
    fn aliases_find_rows() {
        let config = Arc::new(Config::new(PaletteSettings {
            aliases: vec![Alias {
                alias: "Rec".into(),
                item: "command:x".into(),
            }],
            ..PaletteSettings::default()
        }));
        let score = |input, id| {
            Query::parse(input, config.clone())
                .match_item(id, "Capture", &[])
                .map(|m| m.score)
        };
        assert_eq!(score("rec", "command:x"), Some(ALIAS_SCORE));
        assert_eq!(score("re", "command:x"), Some(ALIAS_PREFIX_SCORE));
        assert_eq!(score("rec", "command:y"), None);
        assert_eq!(score("", "command:x"), Some(0.0));
    }
}
