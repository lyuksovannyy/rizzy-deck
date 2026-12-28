//! One rule as a tile in the grid below its device: what it is about, whose it is and how it does.

use super::devices::Cell;
use super::{Apps, Known, Reason, title_of};
use crate::builtin_keys;
use crate::pages::mixer::widgets::Name;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EntryMenu as _, RevealOnTab as _, Switch, does, keyed_danger, keyed_item};
use deck_routing::{
    DeviceRef, Direction, MatchField, Node, RouteMode, RoutingConfig, RoutingRule, RuleKind,
    Subject, is_routable,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The height of a tile, in design pixels.
pub(super) const HEIGHT: f32 = 72.0;

/// How a rule is doing now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RuleState {
    /// It has put something where it is.
    pub in_use: bool,
    /// Why it does nothing, although it is on.
    pub trouble: Option<Trouble>,
}

/// Why a rule never does anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Trouble {
    /// The rule at this place takes everything that it is about.
    Behind(usize),
    /// The system cannot do it.
    Impossible(&'static str),
}

/// How each rule of the list is doing. While the devices are off, or nobody knows yet, there is nothing
/// to say about any.
pub(super) fn states(known: &Known, config: &RoutingConfig) -> Vec<RuleState> {
    let rules = &config.rules;
    let Some(able) = known.capabilities.as_ref().filter(|_| config.enabled) else {
        return vec![RuleState::default(); rules.len()];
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
            (RouteMode::Move, Direction::Playback) if !able.move_playback => {
                Some("This system cannot move what applications play.")
            }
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
                in_use: false,
                trouble: Some(Trouble::Impossible(why)),
            };
        }
        let deciding: Vec<_> = (about.iter())
            .map(|stream| known.reason_of(stream, config))
            .collect();
        let in_use = match rule.mode {
            RouteMode::Move => deciding.contains(&Some(Reason::Rule(index))),
            RouteMode::Copy => !about.is_empty() && known.has_device(&rule.target, rule.direction),
        };
        // The two rules alone tell it, or what plays now shows it.
        let earlier = || {
            let mut earlier = rules[..index].iter();
            earlier.position(|first| {
                first.hides(rule) && known.has_device(&first.target, first.direction)
            })
        };
        let shown = || {
            let mut others = deciding.iter().map(|reason| match reason {
                Some(Reason::Rule(other)) => Some(*other),
                _ => None,
            });
            let first = others.next().flatten()?;
            others.all(|other| other.is_some()).then_some(first)
        };
        let behind = match in_use || rule.mode == RouteMode::Copy {
            true => None,
            false => earlier().or_else(shown),
        };
        RuleState {
            in_use,
            trouble: behind.map(Trouble::Behind),
        }
    };
    rules.iter().enumerate().map(state).collect()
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

/// Whose rule it is and how it does.
fn state_text(rule: &RoutingRule, state: &RuleState, rules: &[RoutingRule]) -> String {
    let behind = |index: usize| {
        let first = rules.get(index).map(title_of).unwrap_or_default();
        format!("Another rule comes first: {first}")
    };
    match &state.trouble {
        Some(Trouble::Behind(index)) => behind(*index),
        Some(Trouble::Impossible(why)) => (*why).to_owned(),
        None if !rule.enabled => "Your rule, off".into(),
        None if !state.in_use => "Your rule".into(),
        None => match rule.direction {
            Direction::Playback => "Your rule, plays".into(),
            Direction::Recording => "Your rule, records".into(),
        },
    }
}

impl Apps {
    /// How a rule is doing.
    pub(super) fn state_of(&self, index: usize) -> RuleState {
        self.states.get(index).cloned().unwrap_or_default()
    }

    /// A rule. `is_current` is the one that the keyboard goes to.
    pub(super) fn render_tile(
        &self,
        device: &DeviceRef,
        index: usize,
        is_current: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(rule) = self.config.rules.get(index) else {
            return div().into_any_element();
        };
        let tokens = cx.tokens();
        let state = self.state_of(index);
        let title = title_of(rule);
        let (kind, how) = (
            kind_text(rule),
            state_text(rule, &state, &self.config.rules),
        );
        let is_on = rule.enabled && self.config.enabled;
        let how_color = match (&state.trouble, state.in_use) {
            (Some(_), _) => tokens.warning,
            (None, true) => tokens.accent_text,
            (None, false) => tokens.text_tertiary,
        };
        let handle = self.sections.get(device).map(|section| &section.tiles);
        let (enabled, changed) = (rule.enabled, rule.clone());
        let switch = Switch::new("enabled")
            .small()
            // Space does it.
            .tab_stop(false)
            .checked(enabled)
            .accessibility_label(format!("Use the rule for {title}"))
            .on_click(cx.listener(move |this, on: &bool, window, cx| {
                this.set_rule_enabled(index, *on, cx);
                this.focus_rule(index, window, cx);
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
            .id(("rule", index))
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
                    this.edit(index, window, cx);
                }
            }))
            .reveal_on_tab();
        div()
            .id(("rule-entry", index))
            .child(tile)
            .entry_menu_of(
                cx.weak_entity(),
                None,
                move |this, window, cx| {
                    this.select(&of, Cell::Rule(index), cx);
                    if let Some(section) = this.sections.get(&of) {
                        section.tiles.focus(window, cx);
                    }
                },
                move |this, menu, window, cx| {
                    Self::rule_menu(this, menu, index, &changed, window, cx)
                },
            )
            .into_any_element()
    }

    /// What can be done with a rule.
    fn rule_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        index: usize,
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
        let remove = keyed_danger("Remove", builtin_keys::REMOVE_RULE.shown(cx));
        menu.item(does(this, switch, move |this, _, cx| {
            this.set_rule_enabled(index, !enabled, cx);
        }))
        .item(does(this, edit, move |this, window, cx| {
            this.edit(index, window, cx);
        }))
        .submenu("Move to", window, cx, move |menu, _, cx| {
            Self::rule_targets(&moved, menu, index, cx)
        })
        .item(does(
            this,
            PopupMenuItem::new("Check this rule first").disabled(index == 0),
            move |this, window, cx| this.put_first(index, window, cx),
        ))
        .item(does(
            this,
            PopupMenuItem::new("Duplicate\u{2026}"),
            move |this, window, cx| this.duplicate(index, window, cx),
        ))
        .separator()
        .item(does(this, remove, move |this, window, cx| {
            this.remove_rule(index, &removed, window, cx);
        }))
    }

    /// The devices that a rule can lead to.
    fn rule_targets(this: &Entity<Self>, menu: PopupMenu, index: usize, cx: &App) -> PopupMenu {
        let Some(rule) = this.read(cx).config.rules.get(index) else {
            return menu;
        };
        Self::target_menu(
            this,
            menu,
            rule.direction,
            Some(&rule.target),
            cx,
            move |this, device, window, cx| {
                this.change_rule(index, cx, |rule| rule.target = device);
                this.show_rule(index, window, cx);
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

    pub(super) fn set_rule_enabled(&mut self, index: usize, on: bool, cx: &mut Context<Self>) {
        self.change_rule(index, cx, |rule| rule.enabled = on);
    }

    /// Puts a rule before all others, as the first one that fits decides.
    fn put_first(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.configure("The rule was not moved", cx, |config| {
            if index < config.rules.len() {
                let rule = config.rules.remove(index);
                config.rules.insert(0, rule);
            }
        });
        self.show_rule(0, window, cx);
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
            trouble: None,
        };
        let rules = [rule("*"), records.clone()];
        assert_eq!(
            state_text(&rules[0], &state(true), &rules),
            "Your rule, plays"
        );
        assert_eq!(
            state_text(&records, &state(true), &rules),
            "Your rule, records"
        );
        assert_eq!(state_text(&records, &state(false), &rules), "Your rule");
        let behind = RuleState {
            in_use: false,
            trouble: Some(Trouble::Behind(0)),
        };
        assert_eq!(
            state_text(&records, &behind, &rules),
            "Another rule comes first: Every application"
        );
    }
}
