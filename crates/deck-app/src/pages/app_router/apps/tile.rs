//! One rule as a tile in the grid below its device: what it is about, whose it is and how it does.

use super::devices::Cell;
use super::{Apps, Known, Reason, rule_in, title_in};
use crate::builtin_keys;
use crate::pages::mixer::widgets::Name;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EntryMenu as _, RevealOnTab as _, Switch, does, keyed_danger, keyed_item};
use deck_routing::{
    DefaultRule, DeviceRef, Direction, MatchField, Node, RouteMode, RoutingConfig, RoutingRule,
    RuleKind, RuleOwner, Subject, default_rule, default_rules, is_routable,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeMap;

/// The height of a tile, in design pixels.
pub(super) const HEIGHT: f32 = 72.0;

/// How a rule is doing now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RuleState {
    /// It has put something where it is.
    pub in_use: bool,
    /// Why it does nothing, although it is on.
    pub trouble: Option<Trouble>,
    /// Another rule that decides for everything that it is about and that plays now. It is no trouble: something
    /// else may play later.
    pub waits_for: Option<RuleOwner>,
}

pub(super) const CANNOT_MOVE: &str = "This system cannot move what applications play.";

/// Why a rule never does anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Trouble {
    /// This rule takes everything that it is about.
    Behind(RuleOwner),
    /// The system cannot do it.
    Impossible(&'static str),
}

/// How the rules are doing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct States {
    /// Those of the user, in the order of the list.
    own: Vec<RuleState>,
    /// The others, by their ids. One that is not here is off.
    defaults: BTreeMap<&'static str, RuleState>,
}

impl States {
    fn of(&self, owner: RuleOwner) -> RuleState {
        let state = match owner {
            RuleOwner::User(index) => self.own.get(index),
            RuleOwner::Default(id) => self.defaults.get(id),
        };
        state.cloned().unwrap_or_default()
    }
}

/// How each rule is doing. While the devices are off, or nobody knows yet, there is nothing to say about any.
pub(super) fn states(known: &Known, config: &RoutingConfig) -> States {
    let rules = &config.rules;
    let Some(able) = known.capabilities.as_ref().filter(|_| config.enabled) else {
        return States::default();
    };
    let own = std::process::id();
    let streams = known.graph.nodes.values();
    let streams: Vec<&Node> = streams.filter(|node| is_routable(node, own)).collect();
    let state = |(index, rule): (usize, &RoutingRule)| {
        if !rule.enabled {
            return RuleState::default();
        }
        let is_about = |stream: &&&Node| rule.matches(Subject::new(stream, &known.families));
        let about: Vec<&Node> = streams.iter().filter(is_about).copied().collect();
        let impossible = match (rule.mode, rule.direction) {
            (RouteMode::Copy, _) if !able.port_links => {
                Some("This system cannot send a sound to several devices.")
            }
            (RouteMode::Move, Direction::Playback) if !able.move_playback => Some(CANNOT_MOVE),
            (RouteMode::Move, Direction::Recording) if !able.move_recording => {
                Some("This system cannot change what applications record.")
            }
            _ => match rule.kind() {
                // Only the servers of Linux know it.
                RuleKind::Role if !cfg!(target_os = "linux") => {
                    Some("This system does not tell what kind of sound plays.")
                }
                RuleKind::Title if cfg!(target_os = "macos") => {
                    Some("macOS does not tell the title of what plays.")
                }
                _ => None,
            },
        };
        if let Some(why) = impossible {
            return RuleState {
                trouble: Some(Trouble::Impossible(why)),
                ..RuleState::default()
            };
        }
        let deciding: Vec<_> = (about.iter())
            .map(|stream| known.reason_of(stream, config))
            .collect();
        let in_use = match rule.mode {
            RouteMode::Move => deciding.contains(&Some(Reason::Rule(RuleOwner::User(index)))),
            RouteMode::Copy => !about.is_empty() && known.has_device(&rule.target, rule.direction),
        };
        // The two rules alone tell that it never does anything. What plays now does not.
        let earlier = || {
            let mut earlier = rules[..index].iter();
            let found = earlier.position(|first| {
                first.hides(rule) && known.has_device(&first.target, first.direction)
            });
            found.map(RuleOwner::User)
        };
        let shown = || {
            let mut others = deciding.iter().map(|reason| match reason {
                Some(Reason::Rule(other)) => Some(*other),
                _ => None,
            });
            let first = others.next().flatten()?;
            // One for everything gets what is left, which may play later.
            let is_told = !rule.is_for_all() && others.all(|other| other.is_some());
            is_told.then_some(first)
        };
        let (behind, waits_for) = match in_use || rule.mode == RouteMode::Copy {
            true => (None, None),
            false => (earlier(), shown()),
        };
        RuleState {
            in_use,
            trouble: behind.map(Trouble::Behind),
            waits_for: waits_for.filter(|_| behind.is_none()),
        }
    };
    let default = |default: &'static DefaultRule| {
        let id = default.id.as_str();
        let about = (streams.iter())
            .filter(|stream| default.matches(Subject::new(stream, &known.families)))
            .map(|stream| known.reason_of(stream, config));
        let deciding: Vec<_> = about.collect();
        let in_use = deciding.contains(&Some(Reason::Rule(RuleOwner::Default(id))));
        let own = default.as_rule(config.default_rules.target_of(default));
        // One for every application comes behind.
        let earlier = || {
            let first = rules.iter().position(|first| {
                !first.is_for_all()
                    && first.hides(&own)
                    && known.has_device(&first.target, first.direction)
            });
            first.map(RuleOwner::User)
        };
        // That another default comes first is how they were made.
        let shown = || match deciding.first()? {
            Some(Reason::Rule(first @ RuleOwner::User(_))) => {
                let is_same = |reason: &Option<Reason>| *reason == Some(Reason::Rule(*first));
                deciding.iter().all(is_same).then_some(*first)
            }
            _ => None,
        };
        let trouble = match able.move_playback {
            false => Some(Trouble::Impossible(CANNOT_MOVE)),
            true if in_use => None,
            true => earlier().map(Trouble::Behind),
        };
        let waits_for = match in_use || trouble.is_some() {
            true => None,
            false => shown(),
        };
        let state = RuleState {
            in_use,
            trouble,
            waits_for,
        };
        (id, state)
    };
    States {
        own: rules.iter().enumerate().map(state).collect(),
        defaults: default_rules()
            .filter(|rule| config.default_rules.is_on(rule))
            .map(default)
            .collect(),
    }
}

/// What a rule compares, and what else is special about it.
fn kind_text(rule: &RoutingRule) -> String {
    let kind = match (rule.kind(), rule.field) {
        (RuleKind::Everything, _) => "Any name",
        (RuleKind::Launcher, _) => "and what it starts",
        (_, MatchField::App) => "Application",
        (_, MatchField::Name) => "Name of an application",
        (_, MatchField::Binary) => "Program of an application",
        (_, MatchField::Role) => "Media role",
        (_, MatchField::Media) => "Title",
    };
    let records = (rule.direction == Direction::Recording).then_some("Records");
    let copies = (rule.mode == RouteMode::Copy).then_some("Copy");
    let all: Vec<_> = [Some(kind), records, copies]
        .into_iter()
        .flatten()
        .collect();
    all.join(" \u{b7} ")
}

/// The same for a rule that comes with the program.
fn default_kind_text(rule: &DefaultRule) -> &'static str {
    match rule.kind() {
        RuleKind::Launcher if rule.channel == "game" => "and its games",
        RuleKind::Launcher => "and what it starts",
        RuleKind::Role => "Media role",
        _ => "Application",
    }
}

/// Whose rule it is and how it does.
fn state_text(
    owner: RuleOwner,
    rule: &RoutingRule,
    state: &RuleState,
    config: &RoutingConfig,
) -> String {
    let whose = match owner {
        RuleOwner::User(_) => "Your rule",
        RuleOwner::Default(_) => "Default",
    };
    let how = match &state.trouble {
        Some(Trouble::Behind(first)) => {
            let first = title_in(config, *first).unwrap_or_default();
            return match owner {
                RuleOwner::User(_) => format!("Another rule comes first: {first}"),
                RuleOwner::Default(_) => format!("Your rule comes first: {first}"),
            };
        }
        Some(Trouble::Impossible(why)) => return (*why).to_owned(),
        None if !rule.enabled => "off",
        None if !state.in_use => {
            let first = state.waits_for.and_then(|first| title_in(config, first));
            return match first {
                Some(first) => format!("{whose}, now {first} comes first"),
                None => whose.to_owned(),
            };
        }
        None => match rule.direction {
            Direction::Playback => "plays",
            Direction::Recording => "records",
        },
    };
    format!("{whose}, {how}")
}

/// The element of a rule: "rule" with its place in the list, or "rule-game.steam".
fn element_id(part: &'static str, owner: RuleOwner) -> ElementId {
    match owner {
        RuleOwner::User(index) => (part, index).into(),
        RuleOwner::Default(id) => SharedString::from(format!("{part}-{id}")).into(),
    }
}

impl Apps {
    /// How a rule is doing.
    pub(super) fn state_of(&self, owner: RuleOwner) -> RuleState {
        self.states.of(owner)
    }

    /// A rule. `is_current` is the one that the keyboard goes to.
    pub(super) fn render_tile(
        &self,
        device: &DeviceRef,
        owner: RuleOwner,
        is_current: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(rule) = rule_in(&self.config, owner) else {
            return div().into_any_element();
        };
        let tokens = cx.tokens();
        let state = self.state_of(owner);
        let title = title_in(&self.config, owner).unwrap_or_default();
        let kind = match owner {
            RuleOwner::User(_) => kind_text(&rule),
            RuleOwner::Default(id) => default_rule(id).map_or("", default_kind_text).to_owned(),
        };
        let how = state_text(owner, &rule, &state, &self.config);
        let is_on = rule.enabled && self.config.enabled;
        let how_color = match (&state.trouble, state.in_use) {
            // That is what a rule of the user's is for.
            (Some(Trouble::Behind(_)), _) if matches!(owner, RuleOwner::Default(_)) => {
                tokens.text_tertiary
            }
            (Some(_), _) => tokens.warning,
            (None, true) => tokens.accent_text,
            (None, false) => tokens.text_tertiary,
        };
        let handle = self.sections.get(device).map(|section| &section.tiles);
        let enabled = rule.enabled;
        let switch = Switch::new("enabled")
            .small()
            // Space does it.
            .tab_stop(false)
            .checked(enabled)
            .accessibility_label(format!("Use the rule for {title}"))
            .on_click(cx.listener(move |this, on: &bool, window, cx| {
                this.set_rule_enabled(owner, *on, cx);
                this.focus_rule(owner, window, cx);
            }));
        let small = |id: &'static str, text: String, color: Hsla| {
            div()
                .flex()
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(color)
                .child(Name::new(id, text))
        };
        let of = device.clone();
        let tile = div()
            .id(element_id("rule", owner))
            .role(Role::ListItem)
            .aria_label(format!("{title}, {kind}. {how}"))
            .test_support()
            .when_some(handle.filter(|_| is_current), |tile, handle| {
                tile.track_focus(&handle.clone().tab_index(0).tab_stop(true))
            })
            .h(u(HEIGHT))
            .px(u(11.0))
            .py(u(9.0))
            .flex()
            .flex_col()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.separator)
            .bg(tokens.raised)
            .hover(|style| style.bg(tokens.hovered))
            .active(|style| style.bg(tokens.pressed))
            .focus_visible(|style| style.border_color(tokens.accent))
            .child(
                div()
                    .h(u(20.0))
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .text_size(u(text::BODY))
                    .line_height(u(20.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(match is_on {
                        true => tokens.text,
                        false => tokens.text_tertiary,
                    })
                    .child(div().flex_1().min_w_0().flex().child(Name::new("title", title)))
                    .child(
                        // The rule is not edited with a click on this.
                        div()
                            .flex_none()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(switch),
                    ),
            )
            .child(small(
                "kind",
                kind,
                match is_on {
                    true => tokens.text_secondary,
                    false => tokens.text_tertiary,
                },
            ))
            .child(small("how", how, how_color))
            .on_key_down(cx.listener({
                let of = of.clone();
                move |this, event: &KeyDownEvent, window, cx| {
                    this.on_tile_key(&of, event, window, cx);
                }
            }))
            .on_click(cx.listener(move |this, event, window, cx| {
                // The key has switched the rule already.
                let is_space = matches!(event, ClickEvent::Keyboard(key) if key.button == KeyboardButton::Space);
                if !is_space {
                    this.edit(owner, window, cx);
                }
            }))
            .reveal_on_tab();
        div()
            .id(element_id("rule-entry", owner))
            .child(tile)
            .entry_menu_of(
                cx.weak_entity(),
                None,
                move |this, window, cx| {
                    this.select(&of, Cell::Rule(owner), cx);
                    if let Some(section) = this.sections.get(&of) {
                        section.tiles.focus(window, cx);
                    }
                },
                move |this, menu, window, cx| Self::rule_menu(this, menu, owner, &rule, window, cx),
            )
            .into_any_element()
    }

    /// What can be done with a rule.
    fn rule_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        owner: RuleOwner,
        rule: &RoutingRule,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let (enabled, removed, moved) = (rule.enabled, rule.clone(), this.clone());
        let switch = match enabled {
            true => "Turn off",
            false => "Turn on",
        };
        let switch = keyed_item(switch, builtin_keys::TOGGLE_RULE.shown(cx));
        let edit = keyed_item("Edit\u{2026}", builtin_keys::EDIT_RULE.shown(cx));
        let menu = menu
            .item(does(this, switch, move |this, _, cx| {
                this.set_rule_enabled(owner, !enabled, cx);
            }))
            .item(does(this, edit, move |this, window, cx| {
                this.edit(owner, window, cx);
            }))
            .submenu("Move to", window, cx, move |menu, _, cx| {
                Self::rule_targets(&moved, menu, owner, cx)
            });
        let menu = match owner {
            RuleOwner::User(index) => menu.item(does(
                this,
                PopupMenuItem::new("Check this rule first").disabled(index == 0),
                move |this, window, cx| this.put_first(index, window, cx),
            )),
            RuleOwner::Default(_) => menu,
        };
        let menu = menu.item(does(
            this,
            PopupMenuItem::new("Duplicate\u{2026}"),
            move |this, window, cx| this.duplicate(owner, window, cx),
        ));
        let index = match owner {
            RuleOwner::User(index) => index,
            // It cannot be removed, only switched off.
            RuleOwner::Default(id) if this.read(cx).is_moved(id) => {
                let item = PopupMenuItem::new("Reset to default");
                return menu.item(does(this, item, move |this, window, cx| {
                    if let Some(rule) = default_rule(id) {
                        this.move_default(id, rule.target(), cx);
                    }
                    this.show_rule(owner, window, cx);
                }));
            }
            RuleOwner::Default(_) => return menu,
        };
        let remove = keyed_danger("Remove", builtin_keys::REMOVE_RULE.shown(cx));
        menu.separator()
            .item(does(this, remove, move |this, window, cx| {
                this.remove_rule(index, &removed, window, cx);
            }))
    }

    /// The devices that a rule can lead to.
    fn rule_targets(this: &Entity<Self>, menu: PopupMenu, owner: RuleOwner, cx: &App) -> PopupMenu {
        let Some(rule) = rule_in(&this.read(cx).config, owner) else {
            return menu;
        };
        Self::target_menu(
            this,
            menu,
            rule.direction,
            Some(&rule.target),
            cx,
            move |this, device, window, cx| {
                match owner {
                    RuleOwner::User(index) => {
                        this.change_rule(index, cx, |rule| rule.target = device);
                    }
                    RuleOwner::Default(id) => this.move_default(id, device, cx),
                }
                this.show_rule(owner, window, cx);
            },
        )
    }

    fn change_rule(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut RoutingRule),
    ) {
        self.configure("The rule was not changed", cx, |config| {
            if let Some(rule) = config.rules.get_mut(index) {
                change(rule);
            }
        });
    }

    pub(super) fn set_rule_enabled(&mut self, owner: RuleOwner, on: bool, cx: &mut Context<Self>) {
        match owner {
            RuleOwner::User(index) => self.change_rule(index, cx, |rule| rule.enabled = on),
            RuleOwner::Default(id) => self.switch_default(id, on, cx),
        }
    }

    /// Puts a rule before all others, as the first one that fits decides.
    fn put_first(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.configure("The rule was not moved", cx, |config| {
            if index < config.rules.len() {
                let rule = config.rules.remove(index);
                config.rules.insert(0, rule);
            }
        });
        self.show_rule(RuleOwner::User(0), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_tile_says_what_a_rule_is_about() {
        let rule = |pattern: &str| RoutingRule::playback(pattern, DeviceRef::Stream);
        assert_eq!(kind_text(&rule("Spotify")), "Application");
        assert_eq!(
            kind_text(&rule("Steam").with_children()),
            "and what it starts"
        );
        assert_eq!(kind_text(&rule("*").copying()), "Any name \u{b7} Copy");
        let of = |field| kind_text(&rule("Music").with_field(field));
        assert_eq!(of(MatchField::Role), "Media role");
        assert_eq!(of(MatchField::Media), "Title");
        let records = RoutingRule::recording("Discord", DeviceRef::Microphone);
        assert_eq!(kind_text(&records), "Application \u{b7} Records");

        let state = |in_use| RuleState {
            in_use,
            ..RuleState::default()
        };
        let config = RoutingConfig {
            rules: vec![rule("*"), records.clone()],
            ..RoutingConfig::default()
        };
        let state_text = |owner, state: &RuleState| {
            state_text(owner, &rule_in(&config, owner).unwrap(), state, &config)
        };
        let (every, discord) = (RuleOwner::User(0), RuleOwner::User(1));
        assert_eq!(state_text(every, &state(true)), "Your rule, plays");
        assert_eq!(state_text(discord, &state(true)), "Your rule, records");
        assert_eq!(state_text(discord, &state(false)), "Your rule");
        let steam = RuleOwner::Default("game.steam");
        assert_eq!(state_text(steam, &state(false)), "Default, off");
        assert_eq!(
            default_rule("game.steam").map(default_kind_text),
            Some("and its games")
        );
        let waits = RuleState {
            waits_for: Some(every),
            ..RuleState::default()
        };
        assert_eq!(
            state_text(discord, &waits),
            "Your rule, now Every application comes first"
        );
        let behind = RuleState {
            trouble: Some(Trouble::Behind(every)),
            ..RuleState::default()
        };
        assert_eq!(
            state_text(discord, &behind),
            "Another rule comes first: Every application"
        );
    }
}
