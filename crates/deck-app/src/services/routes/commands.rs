//! The commands of the routes, for shortcuts, the palette, radial menus and macros.

use super::Routes;
use crate::services::notify::{Level, Notice, Notifier};
use deck_core::command::{Command, CommandError, CommandId, CommandRegistry, Invocation, category};
use deck_routing::RoutingConfig;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Switch {
    On,
    Mute,
}

/// The commands that are registered.
pub(super) struct Commands {
    routes: Routes,
    registry: CommandRegistry,
    notifier: Notifier,
    known: HashMap<CommandId, Command>,
}

impl Commands {
    pub(super) fn new(routes: Routes, registry: &CommandRegistry, notifier: &Notifier) -> Self {
        Self {
            routes,
            registry: registry.clone(),
            notifier: notifier.clone(),
            known: HashMap::new(),
        }
    }

    /// Registers what is new or has another name, and removes what belonged to a route that is gone.
    pub(super) fn sync(&mut self, config: &RoutingConfig) {
        let mut stale = std::mem::take(&mut self.known);
        for (command, route, switch) in wanted(config) {
            let id = command.id.clone();
            if stale.remove(&id).as_ref() != Some(&command) {
                let (routes, notifier) = (self.routes.clone(), self.notifier.clone());
                let handler = move |_: &Invocation| run(&routes, &notifier, &route, switch);
                self.registry.register(command.clone(), Arc::new(handler));
            }
            self.known.insert(id, command);
        }
        for id in stale.keys() {
            self.registry.unregister(id.as_str());
        }
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        for id in self.known.keys() {
            self.registry.unregister(id.as_str());
        }
    }
}

fn wanted(config: &RoutingConfig) -> Vec<(Command, String, Switch)> {
    let both = [
        (Switch::On, "toggle", "Toggle", "route"),
        (Switch::Mute, "toggle_mute", "Mute or Unmute", "volume-x"),
    ];
    let routes = config.routes.iter();
    let commands = routes.flat_map(|route| {
        both.map(|(switch, action, verb, icon)| {
            let id = format!("mixer.route.{}.{action}", route.id);
            let command = Command::new(id, format!("{verb} {}", route.title(config)))
                .with_category(category::ROUTER)
                .with_icon(icon)
                .with_subtitle("Audio route")
                .with_keywords(["mixer", "route", "send", "switch", "audio"]);
            (command, route.id.clone(), switch)
        })
    });
    commands.collect()
}

/// Does it and says so, since the user may not see the mixer.
fn run(routes: &Routes, notifier: &Notifier, id: &str, switch: Switch) -> Result<(), CommandError> {
    let news = match switch {
        Switch::On => match routes.set_enabled(id, None).map_err(CommandError::failed)? {
            true => "on",
            false => "off",
        },
        Switch::Mute => match routes.set_muted(id, None).map_err(CommandError::failed)? {
            true => "muted",
            false => "unmuted",
        },
    };
    let title = routes.find(id).map(|route| route.title(&routes.config()));
    let title = title.unwrap_or_else(|| "The route".to_owned());
    notifier.show(Notice::new(Level::Info, format!("{title}: {news}"), "").with_tag("mixer"));
    Ok(())
}
