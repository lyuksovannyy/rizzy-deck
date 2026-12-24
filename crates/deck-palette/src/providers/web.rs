use crate::address;
use crate::browsers::{Browser, BrowserCatalog, BrowserId};
use crate::engines::SearchEngine;
use crate::item::{Accessory, Action, Icon, Item, ItemAction, Section};
use crate::matching::Field;
use crate::provider::{Provider, Sink};
use crate::query::{Config, Query, Route, route};

/// Addresses, search engines, and the search that every other text falls back to. The ids of its
/// rows are "engine:" and the engine's id.
pub struct WebProvider {
    browsers: BrowserCatalog,
}

impl WebProvider {
    /// A provider that offers the browsers in the catalog.
    pub fn new(browsers: BrowserCatalog) -> Self {
        Self { browsers }
    }

    /// The row for an address, if the text is one.
    fn address(&self, query: &Query) -> Option<Item> {
        let address = address::detect(query.text())?;
        let browsers = self.browsers.get();
        let section = if address.certain {
            Section::Url
        } else {
            // Could be a file name, so it has to compete.
            Section::Web
        };
        let primary = ItemAction::new("Open URL", open(address.url.clone(), None, false));
        let mut item = Item::new("web:address", "Open URL", section, primary)
            .with_subtitle(query.text())
            .with_icon(Icon::symbol("globe"))
            .with_actions(other_ways(query.config(), &browsers, &address.url))
            .with_score(if address.certain { 100.0 } else { 60.0 })
            .untracked();
        if let Some(engine) = query.config().default_engine() {
            item = item.with_action(search(engine, query.text()));
        }
        Some(item)
    }

    /// The row that searches with an engine, with the others in its action panel.
    fn search(
        &self,
        engine: &SearchEngine,
        query: &Query,
        section: Section,
        with_others: bool,
    ) -> Item {
        let (text, config) = (query.text(), query.config());
        let url = engine.search_url(text);
        let browsers = self.browsers.get();
        let primary = ItemAction::new(
            format!("Search {}", engine.name),
            open(url.clone(), None, false),
        );
        let title = format!("Search {} for \u{201c}{text}\u{201d}", engine.name);
        let mut item = Item::new("web:search", title, section, primary)
            .with_icon(engine.icon())
            .with_actions(other_ways(config, &browsers, &url))
            .untracked();
        if with_others {
            let others = config.engines.iter().filter(|other| other.id != engine.id);
            item = item.with_actions(others.map(|other| search(other, text)));
        }
        item
    }
}

/// Opening an address.
fn open(url: String, browser: Option<BrowserId>, private: bool) -> Action {
    Action::OpenUrl {
        url,
        browser,
        private,
    }
}

fn search(engine: &SearchEngine, text: &str) -> ItemAction {
    let url = engine.search_url(text);
    ItemAction::new(format!("Search {}", engine.name), open(url, None, false))
        .with_icon(engine.icon())
}

/// The browser that opens addresses when none is named: the one from the settings if it is still
/// installed, or else the system's.
pub(crate) fn preferred<'a>(config: &Config, browsers: &'a [Browser]) -> Option<&'a Browser> {
    let chosen = &config.settings.default_browser;
    browsers
        .iter()
        .find(|browser| browser.id.as_str() == chosen)
        .or_else(|| browsers.iter().find(|browser| browser.is_default))
}

/// The other things to do with an address: a private window, other browsers, copying it.
pub(crate) fn other_ways(config: &Config, browsers: &[Browser], url: &str) -> Vec<ItemAction> {
    let mut actions = Vec::new();
    let preferred = preferred(config, browsers);
    let is_web = url.starts_with("http://") || url.starts_with("https://");
    if is_web {
        if let Some(browser) = preferred.filter(|browser| browser.has_private_windows()) {
            actions.push(ItemAction::new(
                format!("Open in {}", browser.family.private_title()),
                open(url.to_owned(), None, true),
            ));
        }
        let others = browsers
            .iter()
            .filter(|browser| preferred.is_none_or(|preferred| preferred.id != browser.id));
        actions.extend(others.map(|browser| ItemAction {
            icon: browser.icon.clone(),
            ..ItemAction::new(
                format!("Open in {}", browser.name),
                open(url.to_owned(), Some(browser.id.clone()), false),
            )
        }));
    }
    actions.push(ItemAction::new(
        "Copy URL",
        Action::CopyText(url.to_owned()),
    ));
    actions
}

impl Provider for WebProvider {
    fn id(&self) -> &str {
        super::WEB
    }

    fn title(&self) -> &str {
        "Web Search"
    }

    fn accepts(&self, query: &Query) -> bool {
        // Even an empty query, for the engines among the recent rows.
        matches!(query.route(), Route::Root | Route::Search { .. })
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        let config = query.config();
        let text = query.text();
        if let Route::Search { engine } = query.route() {
            let chosen = match engine {
                Some(id) => config.engine(id),
                None => config.default_engine(),
            };
            let Some(chosen) = chosen else { return };
            if text.is_empty() {
                if let Some(home) = chosen.home_url() {
                    let open = open(home, None, false);
                    let title = format!("Search {}\u{2026}", chosen.name);
                    let primary = ItemAction::new(format!("Open {}", chosen.name), open);
                    sink.push(
                        Item::new("web:home", title, Section::Web, primary)
                            .with_icon(chosen.icon())
                            .with_score(100.0)
                            .untracked()
                            .counts_for(engine_id(chosen)),
                    );
                }
            } else {
                // Always above the suggestions.
                let named = engine.is_some();
                let mut row = self
                    .search(chosen, query, Section::Web, named)
                    .with_score(200.0);
                if named {
                    row = row.counts_for(engine_id(chosen));
                }
                sink.push(row);
            }
            if engine.is_none() {
                // "?" also is the way to see which engines there are.
                let others = config.engines.iter().filter(|e| e.id != chosen.id);
                for (i, other) in others.enumerate() {
                    let score = 50.0 - i as f64 * 0.1;
                    let mut row = if text.is_empty() {
                        engine_row(other, config)
                    } else {
                        self.search(other, query, Section::Fallback, false)
                    };
                    row.id = format!("web:search:{}", other.id);
                    row.section = Section::Fallback;
                    let row = row.with_score(score).untracked();
                    sink.push(row.counts_for(engine_id(other)));
                }
            }
            return;
        }

        sink.extend(self.address(query));
        for engine in &config.engines {
            let id = engine_id(engine);
            let fields = [Field::new(&engine.keyword, 0.9)];
            if let Some(mut matched) = query.match_item(&id, &engine.name, &fields) {
                if matched.score < crate::query::ALIAS_SCORE {
                    matched.score *= 0.85;
                }
                let mut row = engine_row(engine, config).with_match(matched);
                row.accessories.extend(query.alias_tags(&id));
                sink.push(row);
            }
        }
        if let Some(engine) = config.default_engine().filter(|_| !text.is_empty()) {
            sink.push(
                self.search(engine, query, Section::Fallback, true)
                    .with_score(100.0),
            );
        }
    }
}

/// The id of an engine's row, which its searches count for.
pub(crate) fn engine_id(engine: &SearchEngine) -> String {
    format!("engine:{}", engine.id)
}

/// The row that starts a search with an engine.
fn engine_row(engine: &SearchEngine, config: &Config) -> Item {
    let home = engine
        .home_url()
        .map(|url| ItemAction::new(format!("Open {}", engine.name), open(url, None, false)));
    let make_default = (config.settings.default_engine != engine.id).then(|| {
        ItemAction::new(
            "Make Default Search Engine",
            Action::SetSetting {
                id: "palette.default_engine".into(),
                value: engine.id.clone().into(),
            },
        )
    });
    // Without a keyword, or with one that a quick link or another engine took, there is nothing to
    // type, so its page has to do.
    let has_keyword = !engine.keyword.is_empty()
        && matches!(
            route(&format!("{} x", engine.keyword), config).0,
            Route::Search { engine: Some(id) } if id == engine.id
        );
    let search = has_keyword.then(|| {
        ItemAction::new(
            format!("Search {}", engine.name),
            Action::SetQuery(format!("{} ", engine.keyword)),
        )
    });
    let mut actions = [search, home, make_default].into_iter().flatten();
    let copy = || ItemAction::new("Copy URL", Action::CopyText(engine.url.clone()));
    let primary = actions.next().unwrap_or_else(copy);
    let mut item = Item::new(engine_id(engine), &engine.name, Section::Web, primary)
        .with_subtitle("Web Search")
        .with_icon(engine.icon())
        .with_actions(actions);
    if has_keyword {
        item = item.with_accessory(Accessory::Tag(engine.keyword.clone()));
    }
    item
}
