use crate::item::{Accessory, Action, Icon, Item, ItemAction, Section};
use crate::matching::Field;
use crate::provider::{Provider, Sink};
use crate::query::{Query, Route};
use deck_core::command::{Command, CommandId, CommandRegistry, Invocation, RegistryChange};
use deck_core::flume::Receiver;
use deck_core::shortcut::Shortcut;
use parking_lot::Mutex;
use std::sync::Arc;

/// Tells the shortcut that is in effect for a command, as the user may have changed it.
pub type ShortcutOf = Arc<dyn Fn(&CommandId) -> Option<Shortcut> + Send + Sync>;

/// Everything in the [`CommandRegistry`] that can run on its own: a row has no
/// [arguments](Command::needs_args) to give. The ids of its rows are "command:" and the command's id.
pub struct CommandsProvider {
    registry: CommandRegistry,
    shortcut_of: Option<ShortcutOf>,
    /// The commands as last listed, and the changes since.
    known: Mutex<(Arc<Vec<Command>>, Receiver<RegistryChange>)>,
}

impl CommandsProvider {
    /// A provider that shows the default shortcut of each command, or what `shortcut_of` says.
    pub fn new(registry: CommandRegistry, shortcut_of: Option<ShortcutOf>) -> Self {
        // Subscribed first, so that no change is lost in between.
        let changes = registry.subscribe();
        let commands = Arc::new(runnable(&registry));
        Self {
            registry,
            shortcut_of,
            known: Mutex::new((commands, changes)),
        }
    }

    fn commands(&self) -> Arc<Vec<Command>> {
        let mut known = self.known.lock();
        if known.1.drain().count() > 0 {
            known.0 = Arc::new(runnable(&self.registry));
        }
        known.0.clone()
    }
}

fn runnable(registry: &CommandRegistry) -> Vec<Command> {
    let mut commands = registry.list();
    commands.retain(|command| !command.needs_args);
    commands
}

impl Provider for CommandsProvider {
    fn id(&self) -> &str {
        super::COMMANDS
    }

    fn title(&self) -> &str {
        "Commands"
    }

    fn accepts(&self, query: &Query) -> bool {
        matches!(query.route(), Route::Root | Route::Commands)
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        for command in self.commands().iter() {
            let id = format!("command:{}", command.id);
            let mut fields = vec![
                Field::new(&command.subtitle, 0.6),
                Field::new(&command.category, 0.6),
            ];
            fields.extend(command.keywords.iter().map(|word| Field::new(word, 0.8)));
            let Some(matched) = query.match_item(&id, &command.title, &fields) else {
                continue;
            };
            let run = Action::Invoke(Invocation::new(command.id.clone()));
            let mut item = Item::new(
                &id,
                &command.title,
                Section::Commands,
                ItemAction::new("Run Command", run),
            )
            .with_subtitle(&command.subtitle)
            .with_icon(
                command
                    .icon
                    .as_deref()
                    .and_then(Icon::parse)
                    .unwrap_or_else(|| Icon::symbol("command")),
            )
            .with_action(ItemAction::new(
                "Copy Command ID",
                Action::CopyText(command.id.to_string()),
            ))
            .with_match(matched);
            item.accessories = query.alias_tags(&id);
            if !command.category.is_empty() {
                item.accessories
                    .push(Accessory::Text(command.category.clone()));
            }
            let shortcut = match &self.shortcut_of {
                Some(shortcut_of) => shortcut_of(&command.id),
                None => command.default_shortcut,
            };
            item.accessories.extend(shortcut.map(Accessory::Shortcut));
            sink.push(item);
        }
    }
}
