use super::web;
use crate::browsers::BrowserCatalog;
use crate::engines;
use crate::item::{Accessory, Action, Icon, Item, ItemAction, Section};
use crate::matching::Field;
use crate::open::check_url;
use crate::provider::{Provider, Sink};
use crate::query::{Query, Route};
use crate::settings::QuickLink;
use std::path::PathBuf;

/// The user's links to pages, files and directories. The ids of its rows are "link:" and the name.
pub struct QuickLinksProvider {
    browsers: BrowserCatalog,
}

impl QuickLinksProvider {
    /// A provider that shows the links in the settings.
    pub fn new(browsers: BrowserCatalog) -> Self {
        Self { browsers }
    }

    fn row(&self, link: &QuickLink, query: &Query, argument: Option<&str>) -> Item {
        let takes_text = engines::has_placeholder(&link.target);
        let title = match argument {
            Some(argument) if !argument.is_empty() => {
                format!("{} \u{201c}{argument}\u{201d}", link.name)
            }
            _ => link.name.clone(),
        };
        let id = format!("link:{}", link.name);
        let item = if argument.is_none() && takes_text && !link.keyword.is_empty() {
            // It needs a text first.
            let input = format!("{} ", link.keyword);
            let primary = ItemAction::new("Type Text", Action::SetQuery(input));
            Item::new(&id, title, Section::QuickLinks, primary)
        } else if let Some(path) = as_path(&link.target) {
            let text = path.to_string_lossy().into_owned();
            Item::new(
                &id,
                title,
                Section::QuickLinks,
                ItemAction::new("Open", Action::OpenPath(path.clone())),
            )
            .with_action(ItemAction::new(
                "Show in File Manager",
                Action::RevealPath(path),
            ))
            .with_action(ItemAction::new("Copy Path", Action::CopyText(text)))
        } else {
            let url = if takes_text {
                engines::fill(&link.target, argument.unwrap_or_default())
            } else {
                link.target.trim().to_owned()
            };
            // "example.com" without a scheme is fine.
            let url = match check_url(&url) {
                Ok(()) if url.contains("://") => url,
                _ => crate::address::detect(&url).map_or(url, |address| address.url),
            };
            let open = Action::OpenUrl {
                url: url.clone(),
                browser: link.browser.clone(),
                private: false,
            };
            let browsers = self.browsers.get();
            Item::new(
                &id,
                title,
                Section::QuickLinks,
                ItemAction::new("Open Link", open),
            )
            .with_actions(web::other_ways(query.config(), &browsers, &url))
        };
        let icon = link.icon.as_deref().and_then(Icon::parse);
        let mut item = item
            .with_subtitle(&link.target)
            .with_icon(icon.unwrap_or_else(|| Icon::symbol("link")));
        if !link.keyword.is_empty() {
            item = item.with_accessory(Accessory::Tag(link.keyword.clone()));
        }
        item.accessories.extend(query.alias_tags(&id));
        item
    }
}

/// A target that is a file or directory rather than an address.
fn as_path(target: &str) -> Option<PathBuf> {
    let target = target.trim();
    if let Some(rest) = target.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with(['/', '\\']))
    {
        let rest = rest.trim_start_matches(['/', '\\']);
        return Some(std::env::home_dir()?.join(rest));
    }
    if let Some(url) = target.strip_prefix("file://") {
        return url::Url::parse(&format!("file://{url}"))
            .ok()?
            .to_file_path()
            .ok();
    }
    let path = PathBuf::from(target);
    path.is_absolute().then_some(path)
}

impl Provider for QuickLinksProvider {
    fn id(&self) -> &str {
        super::QUICK_LINKS
    }

    fn title(&self) -> &str {
        "Quick Links"
    }

    fn accepts(&self, query: &Query) -> bool {
        matches!(query.route(), Route::Root | Route::QuickLink { .. })
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        let links = &query.config().settings.quick_links;
        if let Route::QuickLink { name } = query.route() {
            if let Some(link) = links.iter().find(|link| link.name == *name) {
                let row = self.row(link, query, Some(query.text()));
                sink.push(row.with_score(100.0));
            }
            return;
        }
        for link in links {
            if link.name.trim().is_empty() || link.target.trim().is_empty() {
                continue;
            }
            let id = format!("link:{}", link.name);
            let fields = [
                Field::new(&link.keyword, 1.0),
                Field::new(&link.target, 0.6),
            ];
            let Some(mut matched) = query.match_item(&id, &link.name, &fields) else {
                continue;
            };
            // The keyword is an alias as well.
            if !link.keyword.is_empty() && link.keyword.eq_ignore_ascii_case(query.text()) {
                matched.score = crate::query::ALIAS_SCORE;
            }
            sink.push(self.row(link, query, None).with_match(matched));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_told_from_addresses() {
        assert_eq!(as_path("https://x.org/a"), None);
        assert_eq!(as_path("x.org"), None);
        assert_eq!(as_path("~x"), None);
        let home = std::env::home_dir().unwrap();
        assert_eq!(as_path("~"), Some(home.join("")));
        assert_eq!(as_path("~/a b"), Some(home.join("a b")));
        #[cfg(unix)]
        {
            assert_eq!(as_path("/etc"), Some("/etc".into()));
            assert_eq!(as_path("file:///a%20b"), Some("/a b".into()));
        }
    }
}
