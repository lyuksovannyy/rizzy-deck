//! The rules that come with the program, in this view: the question whether they are wanted, the switch for all
//! of them, and what is done with one. As tiles they stand among the rules of the user.

use super::*;
use crate::pages::mixer::widgets::text_button;
use crate::theme::radius;
use deck_routing::{DefaultRule, default_rules};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;

/// Whether a default rule that is on keeps what this launcher starts at this device.
pub(super) fn keeps(config: &RoutingConfig, launcher: &str, device: &DeviceRef) -> bool {
    let known = &config.default_rules;
    let mut rules = default_rules().filter(|rule| known.is_on(rule));
    rules.any(|rule| {
        rule.kind() == RuleKind::Launcher
            && rule.title == launcher
            && known.target_of(rule) == *device
    })
}

impl Apps {
    /// The default rules that lead to a device, by name.
    pub(super) fn defaults_of(&self, device: &DeviceRef) -> Vec<&'static DefaultRule> {
        let known = &self.config.default_rules;
        let mut rules: Vec<_> = default_rules()
            .filter(|rule| known.target_of(rule) == *device)
            .collect();
        rules.sort_by_cached_key(|rule| rule.title.to_lowercase());
        rules
    }

    fn can_use_defaults(&self) -> bool {
        self.config.enabled && self.can_move(Direction::Playback)
    }

    /// Asks once whether the default rules are wanted, where they could do something.
    pub(super) fn render_offer(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.config.default_rules.enabled.is_some() || !self.can_use_defaults() {
            return None;
        }
        let tokens = cx.tokens();
        let text =
            "Rizzy Deck can sort games, browsers, music and calls into their channels by itself.";
        let answer = |id: &'static str, label: &'static str, on: bool| {
            text_button(id, None, label, cx).on_click(cx.listener(move |this, _, window, cx| {
                this.set_defaults(on, cx);
                // The button is gone. The devices show what has changed.
                if let Some(first) = this.listed().first() {
                    this.focus_row(first, window, cx);
                }
            }))
        };
        let panel = div()
            .id("defaults-offer")
            .role(Role::Group)
            .aria_label(text)
            .test_support()
            .m(u(4.0))
            .p(u(12.0))
            .flex()
            .gap(u(12.0))
            .map(|panel| match self.narrow {
                true => panel.flex_col(),
                false => panel.items_center(),
            })
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.raised)
            .child(
                div()
                    .min_w_0()
                    .when(!self.narrow, |words| words.flex_1())
                    .text_size(u(text::BODY))
                    .line_height(u(20.0))
                    .text_color(tokens.text)
                    .child(text),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(u(8.0))
                    .child(answer("defaults-later", "Not now", false).ghost())
                    .child(answer("defaults-on", "Turn on", true).primary()),
            );
        Some(panel.into_any_element())
    }

    fn set_defaults(&mut self, on: bool, cx: &mut Context<Self>) {
        self.configure("The default rules were not changed", cx, |config| {
            config.default_rules.enabled = Some(on);
        });
    }

    /// Switches some default rules, and none of the others.
    fn switch_defaults(
        &mut self,
        rules: impl IntoIterator<Item = &'static DefaultRule>,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        self.configure("The default rules were not changed", cx, |config| {
            config.default_rules.switch(rules, on);
        });
    }

    pub(super) fn switch_default(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        self.switch_defaults(default_rule(id), on, cx);
    }

    /// One switch for all of them, once somebody has decided.
    pub(super) fn render_defaults(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let known = &self.config.default_rules;
        let is_on = known.enabled?;
        let (count, of) = (
            default_rules().filter(|rule| known.is_on(rule)).count(),
            default_rules().count(),
        );
        let able = self.known.capabilities.as_ref();
        let subtitle: String = match count {
            _ if !is_on => "Off: only your own rules sort applications into channels".into(),
            // They are on for when that changes, and it is not said that they do something until then.
            _ if able.is_some_and(|able| !able.move_playback) => {
                format!("On, but they do nothing. {}", tile::CANNOT_MOVE)
            }
            count if count == of => {
                "Games, browsers, music and calls go to their channels by themselves".into()
            }
            count => format!("{count} of {of} on"),
        };
        let label = "Default rules";
        let row = ListRow::new("default-rules", label)
            .icon("layers")
            .label(format!("{label}. {subtitle}"))
            .subtitle(subtitle)
            .role(Role::ListItem)
            .trailing(
                Switch::new("default-rules-on")
                    .small()
                    .checked(is_on)
                    .accessibility_label(label)
                    .on_change(cx.listener(|this, on: &bool, _, cx| this.set_defaults(*on, cx))),
            );
        let row = div().id("default-rules-entry").child(row).entry_menu_of(
            cx.weak_entity(),
            None,
            |_, _, _| {},
            move |this, menu, _, _| {
                let item = |label, on, is_so| {
                    let item = PopupMenuItem::new(label).disabled(is_so);
                    does(this, item, move |this, _, cx| {
                        this.switch_defaults(default_rules(), on, cx);
                    })
                };
                let count = if is_on { count } else { 0 };
                menu.item(item("Turn on each of them", true, count == of))
                    .item(item("Turn off each of them", false, count == 0))
            },
        );
        Some(row.into_any_element())
    }

    /// The entry in the menu of a device for the default rules that lead to it.
    pub(super) fn defaults_item(
        this: &Entity<Self>,
        menu: PopupMenu,
        device: &DeviceRef,
        cx: &App,
    ) -> PopupMenu {
        let view = this.read(cx);
        let rules = view.defaults_of(device);
        if rules.is_empty() {
            return menu;
        }
        let known = &view.config.default_rules;
        let is_on = rules.iter().any(|rule| known.is_on(rule));
        let label = match is_on {
            true => "Turn off its default rules",
            false => "Turn on its default rules",
        };
        let item = does(this, PopupMenuItem::new(label), move |this, _, cx| {
            this.switch_defaults(rules.iter().copied(), !is_on, cx);
        });
        menu.item(item)
    }

    /// Makes a default rule lead to another device.
    pub(super) fn move_default(&mut self, id: &str, device: DeviceRef, cx: &mut Context<Self>) {
        self.configure("The rule was not changed", cx, |config| {
            if let Some(rule) = default_rule(id) {
                config.default_rules.send_to(rule, device);
            }
        });
    }

    /// Whether a default rule leads somewhere else than it did at first.
    pub(super) fn is_moved(&self, id: &str) -> bool {
        self.config.default_rules.moved.contains_key(id)
    }
}
