use super::web;
use crate::item::{Action, Icon, Item, ItemAction, Section};
use crate::provider::{Memory, StreamProvider, StreamSink};
use crate::query::{Query, Route, with_prefix};
use deck_core::serde_json::{self, Value};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

const MAX_SUGGESTIONS: usize = 10;

/// Why there are no suggestions.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// The request failed.
    #[error("{0}")]
    Request(String),
    /// The server answered, with a status other than success. 429 means that it was asked too often.
    #[error("the server refused (status {0})")]
    Status(u16),
    /// The answer is not in the OpenSearch format.
    #[error("the suggestions cannot be read: {0}")]
    Format(String),
}

/// Fetches a small text over HTTP. A trait so that tests need no network.
pub trait Fetch: Send + Sync {
    /// The body of a successful answer. It must give up after a few seconds.
    fn get(&self, url: &str) -> Result<String, FetchError>;
}

/// [`Fetch`] with a TLS stack of its own (feature `http`). Honors the proxy variables of the
/// environment.
#[cfg(feature = "http")]
#[derive(Debug, Clone)]
pub struct HttpFetch {
    agent: ureq::Agent,
}

#[cfg(feature = "http")]
impl HttpFetch {
    const TIMEOUT: Duration = Duration::from_secs(3);
    const MAX_BYTES: u64 = 256 * 1024;

    /// A client for search engines, which looks like a browser: some turn away clients they do not know. Bing
    /// answers a mere "Mozilla/5.0" with nothing.
    pub fn new() -> Self {
        Self::with_user_agent(
            "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
        )
    }

    /// A client that gives this name to every server. It connects on the first request and keeps the
    /// connection.
    pub fn with_user_agent(name: &str) -> Self {
        // Deprecated only for its lack of post-quantum key exchange. The replacement, aws-lc, is a
        // large C library, which completions of a search are not worth.
        #[allow(deprecated)]
        let crypto = Arc::new(rustls::crypto::ring::default_provider());
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(crypto)
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(Self::TIMEOUT))
            .user_agent(name)
            .build();
        Self {
            agent: config.into(),
        }
    }
}

#[cfg(feature = "http")]
impl Default for HttpFetch {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "http")]
impl Fetch for HttpFetch {
    fn get(&self, url: &str) -> Result<String, FetchError> {
        let failed = |error: ureq::Error| match error {
            ureq::Error::StatusCode(status) => FetchError::Status(status),
            error => FetchError::Request(error.to_string()),
        };
        let mut response = self.agent.get(url).call().map_err(failed)?;
        let body = response.body_mut().with_config().limit(Self::MAX_BYTES);
        body.read_to_string().map_err(failed)
    }
}

/// Reads `["query", ["suggestion", ...], ...]`. An empty body means that there are none.
pub fn parse_suggestions(body: &str) -> Result<Vec<String>, FetchError> {
    if body.trim().is_empty() {
        return Ok(Vec::new());
    }
    let format = |what: String| FetchError::Format(what);
    let value: Value = serde_json::from_str(body).map_err(|error| format(error.to_string()))?;
    let list = value.get(1).and_then(Value::as_array);
    let list = list.ok_or_else(|| format("there is no list".into()))?;
    let mut texts: Vec<String> = Vec::new();
    for text in list.iter().filter_map(Value::as_str) {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() && !texts.contains(&text) {
            texts.push(text);
        }
    }
    Ok(texts)
}

/// Completions from the search engine a query names.
///
/// What is typed goes to that engine, so this only happens once the user has made clear that it is
/// a web search ("?" or a keyword), and never while they look for a program or command.
pub struct SuggestionsProvider {
    fetch: Arc<dyn Fetch>,
    memory: Mutex<Memory<Vec<String>>>,
}

impl SuggestionsProvider {
    /// A provider that asks through `fetch`.
    pub fn new(fetch: Arc<dyn Fetch>) -> Self {
        Self {
            fetch,
            memory: Mutex::new(Memory::new(64)),
        }
    }
}

impl StreamProvider for SuggestionsProvider {
    fn id(&self) -> &str {
        super::SUGGESTIONS
    }

    fn title(&self) -> &str {
        "Search Suggestions"
    }

    fn accepts(&self, query: &Query) -> bool {
        matches!(query.route(), Route::Search { .. }) && !query.text().is_empty()
    }

    fn debounce(&self) -> Duration {
        Duration::from_millis(120)
    }

    fn threads(&self) -> usize {
        2
    }

    fn query(&self, query: &Query, sink: &StreamSink) {
        let config = query.config();
        let engine = match query.route() {
            Route::Search { engine: Some(id) } => config.engine(id),
            _ => config.default_engine(),
        };
        let Some(engine) = engine else { return };
        let Some(url) = engine.suggest_url(query.text()) else {
            return;
        };
        let known = self.memory.lock().get(&url);
        let texts = match known {
            Some(texts) => texts,
            None => match self
                .fetch
                .get(&url)
                .and_then(|body| parse_suggestions(&body))
            {
                Ok(texts) => {
                    self.memory.lock().put(url, texts.clone());
                    texts
                }
                Err(error) => {
                    // Without the address, which holds what was typed.
                    log::debug!("no suggestions from {}: {error}", engine.name);
                    return;
                }
            },
        };
        let own = query.text().to_lowercase();
        let named = matches!(query.route(), Route::Search { engine: Some(_) });
        let edited = |text: &str| match named {
            true => format!("{} {text}", engine.keyword),
            false => with_prefix(&config.settings.search_prefix, text),
        };
        let rows = texts
            .iter()
            .filter(|text| text.to_lowercase() != own)
            .take(MAX_SUGGESTIONS)
            .enumerate()
            .map(|(i, text)| {
                let url = engine.search_url(text);
                let open = Action::OpenUrl {
                    url: url.clone(),
                    browser: None,
                    private: false,
                };
                let primary = ItemAction::new(format!("Search {}", engine.name), open);
                let mut row = Item::new(
                    format!("suggestion:{text}"),
                    text,
                    Section::Suggestions,
                    primary,
                )
                .with_icon(Icon::symbol("search"))
                .with_action(ItemAction::new(
                    "Edit Search",
                    Action::SetQuery(edited(text)),
                ))
                .with_action(ItemAction::new("Copy URL", Action::CopyText(url)))
                .with_score(100.0 - i as f64)
                .untracked();
                if named {
                    row = row.counts_for(web::engine_id(engine));
                }
                row
            });
        // A newer query replaced this one: nothing to do.
        let _ = sink.push(rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::Config;
    use crate::settings::PaletteSettings;

    struct Fake(Mutex<Vec<String>>);

    impl Fetch for Fake {
        fn get(&self, url: &str) -> Result<String, FetchError> {
            self.0.lock().push(url.to_owned());
            Ok(r#"["rust la",["Rust La","rust language","rust  lang","rust lang"],[],{}]"#.into())
        }
    }

    #[cfg(feature = "http")]
    #[test]
    fn a_client_has_the_name_it_was_given() {
        let name = |client: HttpFetch| format!("{:?}", client.agent.config().user_agent());
        assert!(name(HttpFetch::with_user_agent("some-deck")).contains("\"some-deck\""));
        assert!(name(HttpFetch::new()).contains("Firefox"));
    }

    #[test]
    fn answers_are_read() {
        assert_eq!(
            parse_suggestions(r#"["a",["b","c","b",1]]"#).unwrap(),
            ["b", "c"]
        );
        assert!(parse_suggestions("").unwrap().is_empty());
        for body in ["<html>", "{}", "[]", r#"["a","b"]"#] {
            assert!(
                matches!(parse_suggestions(body), Err(FetchError::Format(_))),
                "{body}"
            );
        }
    }

    #[test]
    fn suggestions_become_rows_and_are_remembered() {
        let fake = Arc::new(Fake(Mutex::default()));
        let provider = SuggestionsProvider::new(fake.clone());
        let config = Arc::new(Config::new(PaletteSettings::default()));
        let (sink, rx, _target) = StreamSink::channel();
        let query = Query::parse("yt rust la", config.clone());
        assert!(provider.accepts(&query));
        provider.query(&query, &sink);
        provider.query(&query, &sink);
        assert_eq!(fake.0.lock().len(), 1);
        assert!(fake.0.lock()[0].ends_with("&q=rust%20la"));
        let rows = rx.try_recv().unwrap();
        assert_eq!(rx.try_recv().unwrap(), rows);
        let titles: Vec<_> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["rust language", "rust lang"]);
        assert_eq!(
            rows[0].secondary[0].action,
            Action::SetQuery("yt rust language".into())
        );
        assert!(rows.iter().all(|row| !row.tracked));
        assert_eq!(rows[0].usage_id.as_deref(), Some("engine:youtube"));

        // Nothing leaves the machine without a prefix or keyword.
        assert!(!provider.accepts(&Query::parse("rust la", config.clone())));
        assert!(!provider.accepts(&Query::parse("yt ", config.clone())));
        // An engine without suggestions.
        provider.query(&Query::parse("gh x", config), &sink);
        assert_eq!(fake.0.lock().len(), 1);
    }
}
