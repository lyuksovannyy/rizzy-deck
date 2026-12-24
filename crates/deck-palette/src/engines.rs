//! Web search engines: the built-in ones, the user's, and the addresses they make.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use url::Url;

/// Everything except the characters that RFC 3986 calls unreserved. So the result is right in a
/// path, a query and a fragment alike, and a space is `%20`, which, unlike `+`, works in all three.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Percent-encodes `text` for any part of an address.
pub fn encode(text: &str) -> String {
    utf8_percent_encode(text, COMPONENT).to_string()
}

/// Whether a template has a place for the query: `{query}`, or `%s` as browsers write it.
pub fn has_placeholder(template: &str) -> bool {
    template.contains("{query}") || template.contains("%s")
}

/// Puts the percent-encoded query into a template. Only `{query}` counts when both forms occur, as
/// `%s` could then be part of an escape.
pub fn fill(template: &str, query: &str) -> String {
    fill_raw(template, &encode(query))
}

/// [`fill`] without the encoding.
pub(crate) fn fill_raw(template: &str, text: &str) -> String {
    let mark = if template.contains("{query}") {
        "{query}"
    } else {
        "%s"
    };
    template.replace(mark, text)
}

/// A search engine.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchEngine {
    /// Identifies it in the settings. A user's engine with the id of a built-in one replaces it.
    pub id: String,
    /// The name shown.
    pub name: String,
    /// What to type before a space to search with it, such as "g"; may be empty.
    pub keyword: String,
    /// The address of the results, with `{query}` (or `%s`) for the query.
    pub url: String,
    /// The address of the suggestions, with the same placeholder. It must answer in the
    /// OpenSearch format, `["query", ["suggestion", ...]]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggest: Option<String>,
    /// The icon, as [`Icon::parse`](crate::item::Icon::parse) reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// What is wrong with a user's engine.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    /// It has no id or name.
    #[error("a search engine needs an id and a name")]
    Unnamed,
    /// The keyword could never be typed.
    #[error("the keyword {0:?} contains a space")]
    Keyword(String),
    /// The address has no place for the query.
    #[error("{0:?} does not say where the query goes; put {{query}} there")]
    NoPlaceholder(String),
    /// The address is not a web address.
    #[error("{0:?} is not an http or https address")]
    BadUrl(String),
}

impl SearchEngine {
    /// An engine without suggestions.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        keyword: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            keyword: keyword.into(),
            url: url.into(),
            suggest: None,
            icon: None,
        }
    }

    /// Checks an engine the user entered. The palette leaves out engines that fail.
    pub fn check(&self) -> Result<(), EngineError> {
        if self.id.trim().is_empty() || self.name.trim().is_empty() {
            return Err(EngineError::Unnamed);
        }
        if self.keyword.contains(char::is_whitespace) {
            return Err(EngineError::Keyword(self.keyword.clone()));
        }
        for template in std::iter::once(&self.url).chain(&self.suggest) {
            if !has_placeholder(template) {
                return Err(EngineError::NoPlaceholder(template.clone()));
            }
            let is_web = Url::parse(&fill(template, "x"))
                .is_ok_and(|url| matches!(url.scheme(), "http" | "https"));
            if !is_web {
                return Err(EngineError::BadUrl(template.clone()));
            }
        }
        Ok(())
    }

    /// The address of the results for `query`.
    pub fn search_url(&self, query: &str) -> String {
        fill(&self.url, query)
    }

    /// The address of the suggestions for `query`, if the engine has any.
    pub fn suggest_url(&self, query: &str) -> Option<String> {
        self.suggest.as_deref().map(|url| fill(url, query))
    }

    /// The address of the engine's site.
    pub fn home_url(&self) -> Option<String> {
        let url = Url::parse(&fill(&self.url, "x")).ok()?;
        Some(format!("{}/", url.origin().ascii_serialization()))
    }

    /// The icon, or a magnifying glass.
    pub fn icon(&self) -> crate::item::Icon {
        self.icon
            .as_deref()
            .and_then(crate::item::Icon::parse)
            .unwrap_or_else(|| crate::item::Icon::symbol("search"))
    }
}

/// The built-in engines, the most general first.
pub fn builtin() -> Vec<SearchEngine> {
    let engine = |id: &str, name: &str, keyword: &str, url: &str, suggest: Option<&str>| {
        let mut engine = SearchEngine::new(id, name, keyword, url);
        engine.suggest = suggest.map(str::to_owned);
        engine.icon = Some(id.to_owned());
        engine
    };
    vec![
        engine(
            "google",
            "Google",
            "g",
            "https://www.google.com/search?q={query}",
            Some(
                "https://suggestqueries.google.com/complete/search?client=firefox&ie=utf-8&oe=utf-8&q={query}",
            ),
        ),
        engine(
            "duckduckgo",
            "DuckDuckGo",
            "ddg",
            "https://duckduckgo.com/?q={query}",
            Some("https://duckduckgo.com/ac/?q={query}&type=list"),
        ),
        engine(
            "bing",
            "Bing",
            "b",
            "https://www.bing.com/search?q={query}",
            Some("https://api.bing.com/osjson.aspx?query={query}"),
        ),
        engine(
            "brave",
            "Brave Search",
            "br",
            "https://search.brave.com/search?q={query}",
            Some("https://search.brave.com/api/suggest?q={query}"),
        ),
        engine(
            "kagi",
            "Kagi",
            "k",
            "https://kagi.com/search?q={query}",
            Some("https://kagi.com/api/autosuggest?q={query}"),
        ),
        engine(
            "startpage",
            "Startpage",
            "sp",
            "https://www.startpage.com/sp/search?query={query}",
            Some("https://www.startpage.com/osuggestions?q={query}"),
        ),
        engine(
            "youtube",
            "YouTube",
            "yt",
            "https://www.youtube.com/results?search_query={query}",
            Some(
                "https://suggestqueries.google.com/complete/search?client=firefox&ds=yt&ie=utf-8&oe=utf-8&q={query}",
            ),
        ),
        engine(
            "github",
            "GitHub",
            "gh",
            "https://github.com/search?q={query}&type=repositories",
            None,
        ),
        engine(
            "wikipedia",
            "Wikipedia",
            "w",
            "https://en.wikipedia.org/w/index.php?search={query}",
            Some("https://en.wikipedia.org/w/api.php?action=opensearch&format=json&search={query}"),
        ),
        engine(
            "stackoverflow",
            "Stack Overflow",
            "so",
            "https://stackoverflow.com/search?q={query}",
            None,
        ),
        engine(
            "crates",
            "crates.io",
            "crates",
            "https://crates.io/search?q={query}",
            None,
        ),
        engine(
            "docsrs",
            "docs.rs",
            "docs",
            "https://docs.rs/releases/search?query={query}",
            None,
        ),
        engine(
            "mdn",
            "MDN Web Docs",
            "mdn",
            "https://developer.mozilla.org/en-US/search?q={query}",
            None,
        ),
        engine(
            "npm",
            "npm",
            "npm",
            "https://www.npmjs.com/search?q={query}",
            None,
        ),
        engine(
            "reddit",
            "Reddit",
            "r",
            "https://www.reddit.com/search/?q={query}",
            None,
        ),
        engine(
            "maps",
            "Google Maps",
            "maps",
            "https://www.google.com/maps/search/?api=1&query={query}",
            None,
        ),
        engine(
            "translate",
            "Google Translate",
            "tr",
            "https://translate.google.com/?sl=auto&text={query}&op=translate",
            None,
        ),
    ]
}

/// The built-in engines and the user's, the user's first so that their keywords win. Built-in ones
/// that the user replaced or switched off are left out, and so are broken ones, with a warning.
pub fn merge(user: &[SearchEngine], disabled: &[String]) -> Vec<SearchEngine> {
    let mut engines: Vec<SearchEngine> = Vec::new();
    for engine in user.iter().cloned().chain(builtin()) {
        if engines.iter().any(|known| known.id == engine.id) || disabled.contains(&engine.id) {
            continue;
        }
        match engine.check() {
            Ok(()) => engines.push(engine),
            Err(error) => log::warn!("search engine {:?} is left out: {error}", engine.id),
        }
    }
    engines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(id: &str) -> SearchEngine {
        builtin().into_iter().find(|e| e.id == id).unwrap()
    }

    #[test]
    fn the_builtin_engines_are_sound() {
        let engines = builtin();
        assert_eq!(engines.len(), 17);
        let unique = |key: fn(&SearchEngine) -> &str| {
            let mut keys: Vec<_> = engines.iter().map(key).collect();
            keys.sort_unstable();
            keys.dedup();
            keys.len()
        };
        assert_eq!(unique(|e| &e.id), 17);
        assert_eq!(unique(|e| &e.keyword), 17);
        for engine in &engines {
            assert_eq!(engine.check(), Ok(()), "{}", engine.id);
        }
    }

    #[test]
    fn queries_are_encoded() {
        assert_eq!(
            find("google").search_url("c++ & c# 100% /?é"),
            "https://www.google.com/search?q=c%2B%2B%20%26%20c%23%20100%25%20%2F%3F%C3%A9"
        );
        assert_eq!(encode("a-b_c.d~e"), "a-b_c.d~e");
        // The query is not searched for placeholders.
        assert_eq!(
            fill("https://x/{query}", "{query}%s"),
            "https://x/%7Bquery%7D%25s"
        );
        assert_eq!(fill("https://x/%s", "a b"), "https://x/a%20b");
        assert_eq!(
            fill("https://x/%5Bs%5D%s/{query}", "a"),
            "https://x/%5Bs%5D%s/a"
        );
    }

    #[test]
    fn the_home_page_is_the_origin() {
        assert_eq!(
            find("crates").home_url().as_deref(),
            Some("https://crates.io/")
        );
    }

    #[test]
    fn broken_engines_are_found() {
        let engine = |keyword, url| SearchEngine::new("x", "X", keyword, url).check();
        assert_eq!(engine("x", "https://x.org/?q=%s"), Ok(()));
        assert!(matches!(
            engine("x y", "https://x.org/%s"),
            Err(EngineError::Keyword(_))
        ));
        assert!(matches!(
            engine("x", "https://x.org/"),
            Err(EngineError::NoPlaceholder(_))
        ));
        assert!(matches!(
            engine("x", "file:///{query}"),
            Err(EngineError::BadUrl(_))
        ));
        assert_eq!(SearchEngine::default().check(), Err(EngineError::Unnamed));
    }

    #[test]
    fn the_users_engines_win() {
        let mine = SearchEngine::new("google", "My Google", "g", "https://g.example/{query}");
        let broken = SearchEngine::new("broken", "Broken", "x", "nothing");
        let engines = merge(&[mine.clone(), broken], &["bing".into()]);
        assert_eq!(engines[0], mine);
        assert_eq!(engines.len(), 16);
        assert!(!engines.iter().any(|e| e.id == "bing" || e.id == "broken"));
    }
}
