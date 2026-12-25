use crate::apps::{App, AppCatalog};
use crate::item::{Accessory, Action, Icon, Item, ItemAction, Section};
use crate::matching::Field;
use crate::provider::{Provider, Sink};
use crate::query::Query;

/// Installed programs. The ids of its rows are "app:" and [`App::id`].
pub struct ApplicationsProvider {
    apps: AppCatalog,
}

impl ApplicationsProvider {
    /// A provider that shows what is in the catalog.
    pub fn new(apps: AppCatalog) -> Self {
        Self { apps }
    }
}

impl Provider for ApplicationsProvider {
    fn id(&self) -> &str {
        super::APPLICATIONS
    }

    fn title(&self) -> &str {
        "Applications"
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        for app in self.apps.get().iter() {
            let id = format!("app:{}", app.id);
            let mut fields = vec![Field::new(&app.description, 0.7)];
            fields.extend(app.keywords.iter().map(|word| Field::new(word, 0.85)));
            if let Some(matched) = query.match_item(&id, &app.name, &fields) {
                let mut item = row(app, &id).with_match(matched);
                item.accessories = query.alias_tags(&id);
                item.accessories.push(Accessory::Text("Application".into()));
                sink.push(item);
            }
        }
    }
}

fn row(app: &App, id: &str) -> Item {
    let launch = |action: Option<&str>| Action::LaunchApp {
        app: app.id.clone(),
        action: action.map(str::to_owned),
    };
    let mut item = Item::new(
        id,
        &app.name,
        Section::Applications,
        ItemAction::new("Open Application", launch(None)),
    )
    .with_subtitle(&app.description)
    .with_icon(app.icon.clone().unwrap_or_else(|| Icon::symbol("app")))
    .with_actions(app.actions.iter().map(|action| ItemAction {
        icon: action.icon.clone(),
        ..ItemAction::new(&action.name, launch(Some(&action.id)))
    }));
    if let Some(path) = &app.path {
        item = item
            .with_action(ItemAction::new(
                "Show in File Manager",
                Action::RevealPath(path.clone()),
            ))
            .with_action(ItemAction::new(
                "Copy Path",
                Action::CopyText(path.to_string_lossy().into_owned()),
            ));
    }
    item.with_action(ItemAction::new(
        "Copy Name",
        Action::CopyText(app.name.clone()),
    ))
}
