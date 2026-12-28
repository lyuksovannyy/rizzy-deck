//! The rules that come with the program: games and their launchers, browsers, music and calls, each into the
//! channel that every new mixer has for them.
//!
//! The list is `data/default-rules.toml`. It is never saved. [`DefaultRules`] has what the user has changed,
//! so that a later version can add a rule without bringing back one that was switched off.
//!
//! In [`decide`](crate::decide) they come after the rules of the user, but before one of those that is for
//! every application.

use crate::family::{Family, Kinship, LAUNCHERS, kinship};
use crate::graph::{AppInfo, Direction, Node};
use crate::rules::{DeviceRef, MatchField, RoutingRule, RuleKind, Subject, strip_exe};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// A rule that comes with the program. It moves what an application plays.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefaultRule {
    /// Its id for ever: "game.steam".
    pub id: String,
    /// What it is called: "Steam".
    pub title: String,
    /// The id of the channel that it leads to: "game".
    pub channel: String,
    /// Also what the application starts.
    #[serde(default)]
    with_children: bool,
    /// The media role that it is about. Without one it is about an application.
    role: Option<String>,
    /// Programs that say this role whatever they play.
    #[serde(default)]
    except: Vec<String>,
    /// A program that shows websites.
    #[serde(default)]
    browser: bool,
    #[serde(default)]
    linux: Names,
    #[serde(default)]
    windows: Names,
    #[serde(default)]
    macos: Names,
}

/// What an application is called on a system. Case does not count, nor does ".exe".
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Names {
    /// What it calls itself.
    names: Vec<String>,
    /// Its executables.
    programs: Vec<String>,
    /// Ids of Flatpaks and bundles. Those of helpers begin the same: "com.google.Chrome.helper".
    apps: Vec<String>,
}

impl Names {
    fn is_empty(&self) -> bool {
        self.names.is_empty() && self.programs.is_empty() && self.apps.is_empty()
    }

    fn has_program(&self, name: &str) -> bool {
        has(&self.programs, name)
    }

    fn has_app(&self, id: &str) -> bool {
        let id = id.to_lowercase();
        self.apps.iter().any(|own| {
            let rest = id.strip_prefix(&own.to_lowercase());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    }

    fn fits(&self, app: &AppInfo) -> bool {
        has(&self.names, &app.name)
            || self.has_program(&app.binary)
            || app.app_id.as_deref().is_some_and(|id| self.has_app(id))
    }
}

fn has(list: &[String], name: &str) -> bool {
    let name = strip_exe(name).unwrap_or(name.trim());
    list.iter().any(|own| own.eq_ignore_ascii_case(name))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    /// Ids that no rule may get again, as somebody may have switched off or moved the old one.
    #[cfg_attr(not(test), allow(dead_code, reason = "a test looks at them"))]
    retired: Vec<String>,
    #[serde(rename = "rule")]
    rules: Vec<DefaultRule>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let text = include_str!("../data/default-rules.toml");
    deck_core::toml::from_str(text).unwrap_or_else(|error| {
        // A test reads the same file.
        log::error!("the default rules cannot be read: {error}");
        Catalog {
            retired: Vec::new(),
            rules: Vec::new(),
        }
    })
});

/// The rules that can do something on this system, in the order of the file.
pub fn default_rules() -> impl Iterator<Item = &'static DefaultRule> {
    CATALOG
        .rules
        .iter()
        .filter(|rule| rule.is_for_this_system())
}

/// The rule with this id, if there is one for this system.
pub fn default_rule(id: &str) -> Option<&'static DefaultRule> {
    default_rules().find(|rule| rule.id == id)
}

/// Whether a stream is of a browser. Its name does not count: programs that are made with Chromium play as
/// "Chromium", too.
pub fn is_browser(stream: &Node) -> bool {
    let app = &stream.app;
    default_rules().filter(|rule| rule.browser).any(|rule| {
        let names = rule.names();
        names.has_program(&app.binary) || app.app_id.as_deref().is_some_and(|id| names.has_app(id))
    })
}

impl DefaultRule {
    fn names(&self) -> &Names {
        if cfg!(windows) {
            &self.windows
        } else if cfg!(target_os = "macos") {
            &self.macos
        } else {
            &self.linux
        }
    }

    fn is_for_this_system(&self) -> bool {
        match self.role {
            // Only the servers of Linux know it.
            Some(_) => cfg!(target_os = "linux"),
            None => !self.names().is_empty(),
        }
    }

    /// What it is about: an application, a launcher with its games, or a media role.
    pub fn kind(&self) -> RuleKind {
        match (&self.role, self.with_children) {
            (Some(_), _) => RuleKind::Role,
            (None, true) => RuleKind::Launcher,
            (None, false) => RuleKind::App,
        }
    }

    /// The device that it leads to until the user chooses another one.
    pub fn target(&self) -> DeviceRef {
        DeviceRef::Channel(self.channel.clone())
    }

    /// Whether it is about a stream, whether or not it is on.
    pub fn matches<'a>(&self, stream: impl Into<Subject<'a>>) -> bool {
        self.nearness(stream.into()).is_some()
    }

    /// The same, and for a launcher how far away it is. The application itself is at
    /// [`Kinship::Parent`] 0.
    pub(crate) fn nearness(&self, Subject { node, family }: Subject) -> Option<Kinship> {
        if node.stream_direction() != Some(Direction::Playback) {
            return None;
        }
        let own = match &self.role {
            Some(role) => {
                let app = &node.app;
                let is_other = has(&self.except, &app.binary) || has(&self.except, &app.name);
                !is_other && node.media_role.eq_ignore_ascii_case(role)
            }
            None => self.names().fits(&node.app),
        };
        if own {
            return Some(Kinship::Parent(0));
        }
        self.launches(&node.app, family)
    }

    fn launches(&self, app: &AppInfo, family: Option<&Family>) -> Option<Kinship> {
        let names = self.names();
        let is_it = |text: &str| {
            has(&names.names, text)
                || names.has_program(text)
                || text.eq_ignore_ascii_case(&self.title)
        };
        let is_launcher = self.kind() == RuleKind::Launcher;
        is_launcher.then(|| kinship(app, family, is_it)).flatten()
    }

    /// A rule of the user's that is about the same, as far as one can be: it has only one name.
    pub fn as_rule(&self, target: DeviceRef) -> RoutingRule {
        if let Some(role) = &self.role {
            return RoutingRule::playback(role, target).with_field(MatchField::Role);
        }
        let names = self.names();
        if self.with_children {
            // Those are found by more than one name; see `kinship`.
            let is_known = LAUNCHERS.iter().any(|known| known.name == self.title);
            let is_title = has(&names.names, &self.title) || names.has_program(&self.title);
            let other = names.programs.first().or(names.apps.first());
            let name = other.filter(|_| !is_title && !is_known);
            return RoutingRule::playback(name.unwrap_or(&self.title), target).with_children();
        }
        if has(&names.names, &self.title) {
            return RoutingRule::playback(&self.title, target);
        }
        match (names.programs.first(), names.names.first()) {
            // Others may have the name, also if the program is called like that, or it would be in the list.
            (Some(program), None) => {
                RoutingRule::playback(program, target).with_field(MatchField::Binary)
            }
            (_, Some(name)) => RoutingRule::playback(name, target),
            (None, None) => RoutingRule::playback(&self.title, target),
        }
    }
}

/// What the user has decided about the [`default_rules`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultRules {
    /// Whether they do anything. `None` if nobody has decided that yet: they are off then, and the user is to
    /// be asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The ids of those that are off all the same, also ones that this version does not know.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub off: BTreeSet<String>,
    /// Those that lead somewhere else, by their ids.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub moved: BTreeMap<String, DeviceRef>,
}

impl DefaultRules {
    /// Whether any of them can do something.
    pub fn are_on(&self) -> bool {
        self.enabled == Some(true)
    }

    /// Whether this one does something.
    pub fn is_on(&self, rule: &DefaultRule) -> bool {
        self.are_on() && !self.off.contains(&rule.id)
    }

    /// Where this one leads to.
    pub fn target_of(&self, rule: &DefaultRule) -> DeviceRef {
        let moved = self.moved.get(&rule.id).cloned();
        moved.unwrap_or_else(|| rule.target())
    }

    /// Switches some of them, and none of the others: if all are off as a whole, only these are on after they
    /// were switched on.
    pub fn switch<'a>(&mut self, rules: impl IntoIterator<Item = &'a DefaultRule>, on: bool) {
        if on && !self.are_on() {
            self.enabled = Some(true);
            // Those of other systems as well: the settings may be used there.
            self.off
                .extend(CATALOG.rules.iter().map(|rule| rule.id.clone()));
        }
        if !self.are_on() {
            return;
        }
        for rule in rules {
            match on {
                true => drop(self.off.remove(&rule.id)),
                false => drop(self.off.insert(rule.id.clone())),
            }
        }
    }

    /// Makes one of them lead somewhere else.
    pub fn send_to(&mut self, rule: &DefaultRule, device: DeviceRef) {
        match device == rule.target() {
            true => self.moved.remove(&rule.id),
            false => self.moved.insert(rule.id.clone(), device),
        };
    }

    /// The rules in effect.
    pub(crate) fn active(&self) -> Vec<ActiveDefault> {
        let rules = default_rules().filter(|rule| self.is_on(rule));
        rules
            .map(|rule| ActiveDefault {
                rule,
                target: self.target_of(rule),
            })
            .collect()
    }
}

/// A default rule in effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveDefault {
    /// The rule.
    pub rule: &'static DefaultRule,
    /// Where it leads to now.
    pub target: DeviceRef,
}

#[cfg(test)]
mod tests;
