//! The devices that applications see, each with its rules below it.

use super::rule_editor::RuleEditor;
use super::*;
use crate::pages::mixer::widgets::{note, problem_row, text_button};
use crate::theme::radius;
use crate::ui::{ICON_GAP, ROW_INSET, RevealOnTab as _, confirm, icon};
use deck_audio::{ChannelId, MixId};
use deck_routing::{DEFAULT_NAMESPACE, VirtualCable};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;

/// The least width of a rule in the grid, in design pixels.
const MIN_TILE: f32 = 200.0;
/// The space between two of them.
const GAP: f32 = 8.0;
/// What is between the edge of the page and the rows, on each side.
const PADDING: f32 = 8.0;
/// Where the rules begin: below the icon of their device, or on a narrow page below what is before it.
const INDENT: f32 = ROW_INSET + 14.0 + ICON_GAP;

fn indent(narrow: bool) -> f32 {
    match narrow {
        true => ROW_INSET,
        false => INDENT,
    }
}

/// How wide a grid is on a page of this width.
pub(super) fn grid_width(page: f32, narrow: bool) -> f32 {
    page - 2.0 * PADDING - indent(narrow) - ROW_INSET
}

/// How many rules are beside each other in a grid of this width.
pub(super) fn columns(width: f32) -> usize {
    ((width + GAP) / (MIN_TILE + GAP)).floor().max(1.0) as usize
}

/// A device with its rules.
pub(super) struct Section {
    /// Whether its rules are shown.
    pub open: bool,
    /// Its row.
    pub row: FocusHandle,
    /// The rule that the arrow keys have led to.
    pub tiles: FocusHandle,
    cursor: Cursor,
}

/// Where the keyboard is among the rules of a device.
enum Cursor {
    First,
    /// A rule of the user's with its place in the list. It is found again when that has changed.
    Rule(usize, RoutingRule),
    /// One that comes with the program.
    Default(&'static str),
    Add,
}

/// What is in a grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cell {
    /// A rule.
    Rule(RuleOwner),
    /// The button for another one.
    Add,
}

/// Where an arrow key leads to in a grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    To(usize),
    Above,
    Below,
}

fn step(key: &str, at: usize, count: usize, columns: usize) -> Option<Step> {
    let last = count.checked_sub(1)?;
    Some(match key {
        "left" => Step::To(at.saturating_sub(1)),
        "right" => Step::To((at + 1).min(last)),
        "up" if at < columns => Step::Above,
        "up" => Step::To(at - columns),
        "down" if at / columns == last / columns => Step::Below,
        // The last line may be shorter.
        "down" => Step::To((at + columns).min(last)),
        "home" => Step::To(0),
        "end" => Step::To(last),
        _ => return None,
    })
}

/// "8 rules, 1 off", by which of them are on. What is at the default of the system is only left alone.
fn count_text(device: &DeviceRef, rules: &[bool]) -> String {
    let off = rules.iter().filter(|is_on| !**is_on).count();
    let count = match (device, rules.len()) {
        (_, 0) => return "No rules".into(),
        (DeviceRef::Default, 1) => "1 application left alone".into(),
        (DeviceRef::Default, count) => format!("{count} applications left alone"),
        (_, 1) => "1 rule".into(),
        (_, count) => format!("{count} rules"),
    };
    match off {
        0 => count,
        off if off == rules.len() => format!("{count}, off"),
        off => format!("{count}, {off} off"),
    }
}

/// The element of the row of a device.
fn row_id(device: &DeviceRef) -> String {
    match device {
        DeviceRef::Channel(id) => format!("device-{id}"),
        device => format!("device-{device}"),
    }
}

/// What the choice of a device for one that cannot be made is called.
const INSTALLED: &str = "Installed device";

/// What the button at the end of the row of a device does.
enum DeviceAct {
    /// Removes the output with its channel, if that is known.
    Remove(Option<ChannelId>),
    /// Makes the output with this id.
    Create(String),
    /// Turns it on or off.
    Switch(Switched),
}

/// A device that is there or not.
#[derive(Clone, Copy)]
enum Switched {
    Stream,
    Microphone,
}

impl Apps {
    /// The devices with a row: those of the deck, and what else rules lead to. While there are no devices of the
    /// deck, only what has rules.
    pub(super) fn listed(&self) -> Vec<DeviceRef> {
        let mut all: Vec<DeviceRef> = (self.config.channels.iter())
            .map(|channel| DeviceRef::Channel(channel.id.clone()))
            .chain([DeviceRef::Stream, DeviceRef::Microphone])
            .collect();
        let home = self.editor.as_ref().map(RuleEditor::home);
        if !self.config.enabled {
            let is_used = |device: &DeviceRef| {
                home == Some(device)
                    || self.config.rules.iter().any(|rule| rule.target == *device)
                    || (self.config.default_rules.moved.values()).any(|target| target == device)
            };
            all.retain(is_used);
        }
        let rules = self.config.rules.iter().map(|rule| &rule.target);
        // The channels of the defaults are above, or gone; where the user has sent one is told.
        let targets = rules.chain(self.config.default_rules.moved.values());
        let mut others: Vec<DeviceRef> = Vec::new();
        for target in targets.chain(home) {
            if !all.contains(target) && !others.contains(target) {
                others.push(target.clone());
            }
        }
        others.sort_by_key(|device| *device != DeviceRef::Default);
        all.extend(others);
        all
    }

    /// What is known of a device in this view. It stays for as long as the window.
    pub(super) fn section(&mut self, device: &DeviceRef, cx: &App) -> &mut Section {
        self.sections
            .entry(device.clone())
            .or_insert_with(|| Section {
                open: false,
                row: cx.focus_handle(),
                tiles: cx.focus_handle(),
                cursor: Cursor::First,
            })
    }

    fn is_open(&self, device: &DeviceRef) -> bool {
        self.sections
            .get(device)
            .is_some_and(|section| section.open)
    }

    /// The rules that lead to a device: those that do something now, then those of the user in their order,
    /// then the defaults by name.
    pub(super) fn rules_of(&self, device: &DeviceRef) -> Vec<RuleOwner> {
        let rules = self.config.rules.iter().enumerate();
        let of_device = rules.filter(|(_, rule)| rule.target == *device);
        let mut found: Vec<_> = of_device.map(|(at, _)| RuleOwner::User(at)).collect();
        let defaults = self.defaults_of(device).into_iter();
        found.extend(defaults.map(|rule| RuleOwner::Default(&rule.id)));
        found.sort_by_key(|owner| !self.state_of(*owner).in_use);
        found
    }

    /// The cells of a grid, without the rule that is being edited, and how many of them stand above that.
    fn cells(&self, device: &DeviceRef) -> (Vec<Cell>, Option<usize>) {
        let rules = self.rules_of(device);
        let editor = self
            .editor
            .as_ref()
            .filter(|editor| editor.home() == device);
        let edited = editor.map(|editor| {
            let owner = editor.owner();
            owner.and_then(|owner| rules.iter().position(|known| *known == owner))
        });
        let mut cells: Vec<Cell> = rules.into_iter().map(Cell::Rule).collect();
        match edited {
            None => {
                cells.push(Cell::Add);
                (cells, None)
            }
            // Where the button was.
            Some(None) => {
                let count = cells.len();
                (cells, Some(count))
            }
            // The lines above it stay full.
            Some(Some(at)) => {
                cells.remove(at);
                cells.push(Cell::Add);
                (cells, Some(at / self.columns * self.columns))
            }
        }
    }

    /// The cell that the keyboard goes to, by its place in the grid.
    fn cursor(&self, device: &DeviceRef, cells: &[Cell]) -> usize {
        let Some(section) = self.sections.get(device) else {
            return 0;
        };
        let cell = match &section.cursor {
            Cursor::First => return 0,
            Cursor::Add => Cell::Add,
            Cursor::Default(id) => Cell::Rule(RuleOwner::Default(id)),
            Cursor::Rule(at, rule) => {
                let rules = &self.config.rules;
                let is_here = rules.get(*at) == Some(rule);
                let moved = || rules.iter().position(|known| known == rule);
                let at = if is_here { *at } else { moved().unwrap_or(*at) };
                Cell::Rule(RuleOwner::User(at))
            }
        };
        cells.iter().position(|known| *known == cell).unwrap_or(0)
    }

    /// Notes where the keyboard goes in the rules of a device.
    pub(super) fn select(&mut self, device: &DeviceRef, cell: Cell, cx: &mut Context<Self>) {
        let cursor = match cell {
            Cell::Add => Cursor::Add,
            Cell::Rule(RuleOwner::Default(id)) => Cursor::Default(id),
            Cell::Rule(RuleOwner::User(index)) => match self.config.rules.get(index) {
                Some(rule) => Cursor::Rule(index, rule.clone()),
                None => Cursor::First,
            },
        };
        self.section(device, cx).cursor = cursor;
        cx.notify();
    }

    /// Gives the keyboard to a cell and scrolls to it.
    pub(super) fn focus_cell(
        &mut self,
        device: &DeviceRef,
        cell: Cell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(device, cell, cx);
        let section = self.section(device, cx);
        section.open = true;
        let tiles = section.tiles.clone();
        // A menu that is closing would take it back.
        cx.defer_in(window, move |_, window, cx| tiles.focus(window, cx));
        self.wanted = Some(match cell {
            Cell::Rule(owner) => Place::Rule(owner),
            Cell::Add => Place::Add(device.clone()),
        });
        cx.notify();
    }

    /// Gives the keyboard to a rule in the grid that is open.
    pub(super) fn focus_rule(
        &mut self,
        owner: RuleOwner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(rule) = rule_in(&self.config, owner) {
            self.focus_cell(&rule.target, Cell::Rule(owner), window, cx);
        }
    }

    /// Opens the device of a rule and leads to the rule.
    pub fn show_rule(&mut self, owner: RuleOwner, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_rule(owner, window, cx);
    }

    pub(super) fn focus_row(
        &mut self,
        device: &DeviceRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.section(device, cx).row.clone().focus(window, cx);
        self.wanted = Some(Place::Device(device.clone()));
        cx.notify();
    }

    fn set_open(&mut self, device: &DeviceRef, open: bool, cx: &mut Context<Self>) {
        let editor = self.editor.as_ref();
        let is_edited = editor.is_some_and(|e| e.home() == device && e.is_changed());
        if !open && is_edited {
            // What was typed would be gone, or out of sight.
            self.wanted = Some(Place::Editor);
            return cx.notify();
        }
        self.section(device, cx).open = open;
        if open {
            // The first of them show that there is something.
            let (cells, _) = self.cells(device);
            let at = self.cursor(device, &cells);
            self.wanted = cells.get(at).map(|cell| match cell {
                Cell::Rule(owner) => Place::Rule(*owner),
                Cell::Add => Place::Add(device.clone()),
            });
        } else if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.home() == device)
        {
            self.editor = None;
        }
        cx.notify();
    }

    /// Leads to the last or the first of what a device shows.
    fn enter(
        &mut self,
        device: &DeviceRef,
        from_below: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (cells, _) = self.cells(device);
        let cell = match from_below {
            true => cells.last(),
            false => cells.first(),
        };
        match cell.filter(|_| self.is_open(device)) {
            Some(cell) => self.focus_cell(device, *cell, window, cx),
            None => self.focus_row(device, window, cx),
        }
    }

    /// Leads to the device below or above.
    fn leave(
        &mut self,
        device: &DeviceRef,
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let listed = self.listed();
        let Some(at) = listed.iter().position(|known| known == device) else {
            return;
        };
        let next = match down {
            true => listed.get(at + 1),
            false => at.checked_sub(1).and_then(|at| listed.get(at)),
        };
        match next {
            Some(next) if down => self.focus_row(next, window, cx),
            Some(next) => self.enter(next, true, window, cx),
            None => {}
        }
    }

    /// Keys on the row of a device. Enter and Space are a click.
    fn on_row_key(
        &mut self,
        device: &DeviceRef,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_keyboard =
            (self.sections.get(device)).is_some_and(|section| section.row.is_focused(window));
        if !has_keyboard || event.keystroke.modifiers.modified() {
            return;
        }
        let is_open = self.is_open(device);
        match event.keystroke.key.as_str() {
            "right" if is_open => self.enter(device, false, window, cx),
            "right" => self.set_open(device, true, cx),
            "left" => self.set_open(device, false, cx),
            "down" if is_open => self.enter(device, false, window, cx),
            "down" => self.leave(device, true, window, cx),
            "up" => self.leave(device, false, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Keys in a grid.
    pub(super) fn on_tile_key(
        &mut self,
        device: &DeviceRef,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_keyboard =
            (self.sections.get(device)).is_some_and(|section| section.tiles.is_focused(window));
        if !has_keyboard {
            return;
        }
        let (cells, _) = self.cells(device);
        let at = self.cursor(device, &cells);
        let Some(cell) = cells.get(at).copied() else {
            return;
        };
        let stroke = &event.keystroke;
        let rule = match cell {
            Cell::Rule(owner) => rule_in(&self.config, owner).map(|rule| (owner, rule)),
            Cell::Add => None,
        };
        if let Some((owner, rule)) = rule {
            // Once, however long it is held.
            let is_first = !event.is_held;
            if builtin_keys::EDIT_RULE.pressed(stroke) {
                if is_first {
                    self.edit(owner, window, cx);
                }
                return cx.stop_propagation();
            }
            if builtin_keys::TOGGLE_RULE.pressed(stroke) {
                if is_first {
                    self.set_rule_enabled(owner, !rule.enabled, cx);
                    // It may stand somewhere else now.
                    self.focus_rule(owner, window, cx);
                }
                return cx.stop_propagation();
            }
            if builtin_keys::REMOVE_RULE.pressed(stroke) {
                match owner {
                    RuleOwner::User(index) if is_first => {
                        self.remove_rule(index, &rule, window, cx);
                    }
                    // It stays in sight, and can be switched on again.
                    RuleOwner::Default(_) if is_first && rule.enabled => {
                        self.set_rule_enabled(owner, false, cx);
                        self.focus_rule(owner, window, cx);
                    }
                    _ => {}
                }
                return cx.stop_propagation();
            }
        }
        if stroke.modifiers.modified() {
            return;
        }
        if stroke.key == "escape" {
            self.focus_row(device, window, cx);
            return cx.stop_propagation();
        }
        match step(&stroke.key, at, cells.len(), self.columns) {
            Some(Step::To(to)) => self.focus_cell(device, cells[to], window, cx),
            Some(Step::Above) => self.focus_row(device, window, cx),
            Some(Step::Below) => self.leave(device, true, window, cx),
            None => return,
        }
        cx.stop_propagation();
    }

    /// Removes the rule at a place, if it is still this one, and offers the way back.
    pub(super) fn remove_rule(
        &mut self,
        at: usize,
        rule: &RoutingRule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let device = rule.target.clone();
        let (cells, _) = self.cells(&device);
        let place = cells
            .iter()
            .position(|cell| *cell == Cell::Rule(RuleOwner::User(at)));
        let had_keyboard = (self.sections.get(&device))
            .is_some_and(|section| section.tiles.contains_focused(window, cx));
        let mut gone = None;
        self.configure("The rule was not removed", cx, |config| {
            if config.rules.get(at) == Some(rule) {
                gone = Some((at, config.rules.remove(at)));
            }
        });
        let Some(gone) = gone else { return };
        self.removed = Some(Removed::new(gone, cx, |this, cx| {
            this.removed = None;
            cx.notify();
        }));
        // The keyboard goes to the one that takes its place, or to a device that is still there.
        let (cells, _) = self.cells(&device);
        let next = place.and_then(|place| cells.get(place.min(cells.len().checked_sub(1)?)));
        if let Some(next) = next {
            self.select(&device, *next, cx);
        }
        let listed = self.listed();
        if !listed.contains(&device)
            && had_keyboard
            && let Some(last) = listed.last()
        {
            self.focus_row(last, window, cx);
        }
        cx.notify();
    }

    /// The rules of a device, or the button for the first one. Each line is an entry of the list, so that it
    /// can be scrolled to.
    fn render_grid(
        &self,
        device: &DeviceRef,
        rows: &mut Vec<AnyElement>,
        places: &mut Vec<(Place, usize)>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let (cells, editor) = self.cells(device);
        let current = self.cursor(device, &cells);
        let line = || div().pl(u(indent(self.narrow))).pr(u(ROW_INSET)).pb(u(GAP));
        let (above, below) = cells.split_at(editor.unwrap_or(0).min(cells.len()));
        let mut at = 0;
        let mut render_lines =
            |cells: &[Cell], rows: &mut Vec<AnyElement>, places: &mut Vec<(Place, usize)>| {
                for cells in cells.chunks(self.columns) {
                    let mut tiles: Vec<Div> = Vec::new();
                    for cell in cells {
                        let is_current = at == current;
                        at += 1;
                        let (place, tile) = match cell {
                            Cell::Rule(owner) => (
                                Place::Rule(*owner),
                                self.render_tile(device, *owner, is_current, cx),
                            ),
                            Cell::Add => (
                                Place::Add(device.clone()),
                                self.render_add(device, is_current, cells.len() == 1, cx),
                            ),
                        };
                        places.push((place, rows.len()));
                        tiles.push(div().flex_1().min_w_0().child(tile));
                    }
                    tiles.resize_with(self.columns, || div().flex_1());
                    rows.push(line().flex().gap(u(GAP)).children(tiles).into_any_element());
                }
            };
        render_lines(above, rows, places);
        if editor.is_some() {
            places.push((Place::Editor, rows.len()));
            rows.push(
                line()
                    .children(self.render_editor(window, cx))
                    .into_any_element(),
            );
        }
        render_lines(below, rows, places);
    }

    /// The button at the end of a grid.
    fn render_add(
        &self,
        device: &DeviceRef,
        is_current: bool,
        is_alone: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let title = builtin_keys::ADD_RULE.title;
        let name = name_in(&self.config, &self.known.graph, device);
        let handle = self.sections.get(device).map(|section| &section.tiles);
        let (of, keys) = (device.clone(), device.clone());
        div()
            .id(SharedString::from(format!("add-rule-{device}")))
            .role(Role::Button)
            .aria_label(format!("{title} for {name}"))
            .test_support()
            .when_some(handle.filter(|_| is_current), |tile, handle| {
                tile.track_focus(&handle.clone().tab_index(0).tab_stop(true))
            })
            // As high as what is beside it.
            .h(u(match is_alone {
                true => 36.0,
                false => tile::HEIGHT,
            }))
            .flex()
            .items_center()
            .justify_center()
            .gap(u(6.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_dashed()
            .border_color(tokens.outline)
            .text_size(u(text::BODY))
            .text_color(tokens.text_secondary)
            .hover(|style| style.bg(tokens.hovered))
            .active(|style| style.bg(tokens.pressed))
            .focus_visible(|style| style.border_color(tokens.accent))
            .child(icon("plus", 14.0, tokens.text_secondary))
            .child(title)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.on_tile_key(&keys, event, window, cx);
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.add_to(&of, window, cx);
            }))
            .reveal_on_tab()
            .into_any_element()
    }

    /// The row of a device with what every one has: its rules, and the keys and the click that show them.
    /// `note` is what else there is to say, and `menu` what else can be done.
    #[allow(clippy::too_many_arguments, reason = "one for each part of a row")]
    fn render_row(
        &self,
        device: &DeviceRef,
        title: SharedString,
        picture: (&'static str, Option<Hsla>),
        notes: Vec<String>,
        trailing: Option<AnyElement>,
        menu: impl Fn(&Entity<Self>, PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu
        + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_open = self.is_open(device);
        let rules = self.rules_of(device).into_iter();
        let rules: Vec<bool> = rules
            .filter_map(|owner| Some(rule_in(&self.config, owner)?.enabled))
            .collect();
        let subtitle: Vec<_> = std::iter::once(count_text(device, &rules))
            .chain(notes)
            .collect();
        let id = row_id(device);
        let entry = SharedString::from(format!("{id}-entry"));
        let (clicked, pressed, of) = (device.clone(), device.clone(), device.clone());
        let row = ListRow::new(SharedString::from(id), title)
            .icon(picture.0)
            .icon_color(picture.1)
            .role(Role::ListItem)
            .expanded(is_open)
            .track_focus(self.sections.get(device).map(|section| &section.row))
            .on_click(cx.listener(move |this, _, _, cx| {
                let is_open = this.is_open(&clicked);
                this.set_open(&clicked, !is_open, cx);
            }));
        let row = self.with_note(row, subtitle.join(" \u{b7} "));
        let row = match trailing {
            // A click on these is not one on the row.
            Some(trailing) => row.trailing(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(trailing),
            ),
            None => row,
        };
        div()
            .id(entry)
            .child(row)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.on_row_key(&pressed, event, window, cx);
            }))
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, popup, window, cx| {
                    let is_open = this.read(cx).is_open(&of);
                    let (shown, added) = (of.clone(), of.clone());
                    let show = PopupMenuItem::new(match is_open {
                        true => "Hide rules",
                        false => "Show rules",
                    });
                    let popup = popup
                        .item(does(this, show, move |this, _, cx| {
                            this.set_open(&shown, !is_open, cx);
                        }))
                        .item(does(
                            this,
                            PopupMenuItem::new("Add rule\u{2026}"),
                            move |this, window, cx| this.add_to(&added, window, cx),
                        ));
                    let popup = Self::defaults_item(this, popup, &of, cx);
                    menu(this, popup, window, cx)
                },
            )
            .into_any_element()
    }

    /// The row of something that rules lead to and that is not the deck's, or of any device while the deck has
    /// none.
    fn render_other(&self, device: &DeviceRef, cx: &Context<Self>) -> AnyElement {
        let icon = match device {
            DeviceRef::Default => "monitor",
            DeviceRef::Microphone => "mic",
            DeviceRef::Stream => "radio",
            DeviceRef::App(_) => "app-window",
            DeviceRef::Channel(_) | DeviceRef::Desktop | DeviceRef::Device(_) => "speaker",
        };
        let name = name_in(&self.config, &self.known.graph, device);
        let off = (!self.config.enabled).then(|| {
            div()
                .text_size(u(text::SMALL))
                .text_color(cx.tokens().text_tertiary)
                .child("Off")
                .into_any_element()
        });
        self.render_row(
            device,
            name,
            (icon, None),
            Vec::new(),
            off,
            |_, menu, _, _| menu,
            cx,
        )
    }

    /// A row for a device that applications see.
    fn render_device(
        &self,
        reference: &DeviceRef,
        device: &DeckDevice,
        title: String,
        purpose: &'static str,
        wanted: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let can_create = self.capabilities_create(device);
        let node = self.known.nodes.get(device).filter(|_| wanted);
        let problem = (self.problems.iter())
            .find(|problem| wanted && about(problem, &self.config).as_ref() == Some(device));
        let subtitle = match node {
            // The problem stands below, where it has room.
            _ if problem.is_some() => String::new(),
            Some(node) if !can_create && self.is_converted(node) => {
                format!(
                    "Converts the sound, see Virtual cables. Uses {}",
                    node.label()
                )
            }
            Some(node) if !can_create => format!("Uses {}", node.label()),
            Some(_) => purpose.to_owned(),
            None if wanted && !can_create => "No device chosen".to_owned(),
            None => String::new(),
        };
        let (status, dot) = match (node, problem, wanted) {
            (_, _, false) => ("Off", tokens.text_tertiary),
            (_, Some(_), _) => ("Not connected", tokens.danger),
            (Some(_), None, _) => ("Ready", tokens.accent),
            (None, None, _) if !self.is_known => ("", tokens.text_tertiary),
            (None, None, _) => ("Not there yet", tokens.text_tertiary),
        };
        let status_color = match problem {
            Some(_) => tokens.danger,
            None => tokens.text_tertiary,
        };
        let act = self.act_of(device, wanted);
        let trailing = match &act {
            DeviceAct::Remove(channel) => {
                let channel = *channel;
                let text = SharedString::from(title.clone());
                IconToggle::new("remove", "x", format!("Remove {title}"))
                    .disabled(channel.is_none())
                    .on_click(cx.listener(move |_, _, window, cx| {
                        if let Some(channel) = channel {
                            Self::ask_to_remove(channel, &text, window, cx);
                        }
                    }))
                    .into_any_element()
            }
            DeviceAct::Create(id) => {
                let id = id.clone();
                text_button("create", None, "Create", cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.create_output(&id, cx)))
                    .into_any_element()
            }
            DeviceAct::Switch(which) => {
                let which = *which;
                Switch::new("exists")
                    .small()
                    .checked(wanted)
                    .accessibility_label(title.clone())
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        this.set_device(which, *on, cx);
                    }))
                    .into_any_element()
            }
        };
        let row_icon = match device {
            DeckDevice::Channel(_) => "speaker",
            DeckDevice::Stream => "radio",
            DeckDevice::MicrophoneFeed | DeckDevice::Microphone => "mic",
            DeckDevice::Desktop => "monitor",
            DeckDevice::App(_) => "app-window",
            DeckDevice::Silence
            | DeckDevice::Route(_)
            | DeckDevice::RouteEffects(_)
            | DeckDevice::RouteMicrophone(_) => "route",
        };
        let device_picker = (wanted && !can_create).then(|| self.device_picker(device, cx));
        let (of, title) = (device.clone(), SharedString::from(title));
        let trailing = div()
            .flex()
            .items_center()
            .gap(u(8.0))
            .child(
                div()
                    .flex_none()
                    .text_size(u(text::SMALL))
                    .text_color(status_color)
                    .child(status),
            )
            .children(device_picker)
            .child(trailing);
        let notes = Some(subtitle).filter(|note| !note.is_empty());
        let row = self.render_row(
            reference,
            title.clone(),
            (row_icon, Some(dot)),
            notes.into_iter().collect(),
            Some(trailing.into_any_element()),
            move |this, menu, window, cx| {
                let menu = menu.separator();
                Self::device_menu(this, menu, (&of, &title), wanted, window, cx)
            },
            cx,
        );
        let Some(problem) = problem else {
            return row;
        };
        let (problem, fix) = explain(problem, &self.config);
        div()
            .child(row)
            .child(
                note(format!("{problem} {fix}"), cx)
                    .text_color(tokens.text_secondary)
                    .pl(u(ROW_INSET + 16.0 + ICON_GAP))
                    .pr(u(ROW_INSET))
                    .pb(u(8.0)),
            )
            .into_any_element()
    }

    fn capabilities_create(&self, device: &DeckDevice) -> bool {
        let Some(capabilities) = &self.known.capabilities else {
            return true;
        };
        match device {
            DeckDevice::Microphone
            | DeckDevice::MicrophoneFeed
            | DeckDevice::RouteMicrophone(_) => capabilities.virtual_sources,
            DeckDevice::Stream | DeckDevice::Desktop | DeckDevice::App(_) => {
                capabilities.virtual_sinks && !capabilities.private_sinks
            }
            DeckDevice::Channel(_)
            | DeckDevice::Silence
            | DeckDevice::Route(_)
            | DeckDevice::RouteEffects(_) => capabilities.virtual_sinks,
        }
    }

    /// Chooses an installed device where the system cannot make one.
    fn device_picker(&self, device: &DeckDevice, cx: &Context<Self>) -> AnyElement {
        let shown = self.installed(device).unwrap_or_else(|| "Automatic".into());
        let this = cx.weak_entity();
        let device = device.clone();
        picker(
            "device",
            INSTALLED,
            shown,
            Some(self.picker_width()),
            cx.tokens().text,
            1,
            cx,
        )
        .dropdown_menu(move |menu, _, cx| match this.upgrade() {
            Some(this) => Self::installed_menu(&this, menu, &device, cx),
            None => menu,
        })
        .into_any_element()
    }

    /// The installed device that was chosen for one of the deck's.
    fn installed(&self, device: &DeckDevice) -> Option<String> {
        let config = &self.config;
        match device {
            DeckDevice::Channel(id) => {
                let channel = config.channels.iter().find(|channel| channel.id == *id);
                channel.and_then(|channel| channel.device.clone())
            }
            DeckDevice::Stream => config.stream_endpoint.clone(),
            _ => config.microphone_sink.clone(),
        }
    }

    fn installed_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        device: &DeckDevice,
        cx: &App,
    ) -> PopupMenu {
        let view = this.read(cx);
        let (graph, current) = (&view.known.graph, view.installed(device));
        let cables = view.config.cables(graph);
        let choose = |name: SharedString, choice: Option<String>| {
            let device = device.clone();
            let source = choice
                .as_ref()
                .and_then(|name| other_side(graph, &cables, name));
            let item = PopupMenuItem::new(name).checked(choice == current);
            does(this, item, move |this, _, cx| {
                let (choice, source) = (choice.clone(), source.clone());
                this.configure("The device was not changed", cx, |config| {
                    use_device(config, &device, choice, source);
                });
            })
        };
        let menu = menu
            .max_h(px(400.0))
            .scrollable(true)
            .item(choose("Automatic".into(), None))
            .separator();
        graph.devices(Direction::Playback).fold(menu, |menu, node| {
            let name = node.label().to_owned();
            menu.item(choose(name.clone().into(), Some(name)))
        })
    }

    /// What can be done with a device of the deck, for its row and its menu.
    fn act_of(&self, device: &DeckDevice, wanted: bool) -> DeviceAct {
        match device {
            DeckDevice::Channel(id) if wanted => {
                let audio = &self.services.audio;
                let channel = audio.config().ok().and_then(|config| {
                    let mut channels = config.channels.into_iter();
                    channels.find(|channel| audio.app_channel(channel.id).as_deref() == Some(id))
                });
                DeviceAct::Remove(channel.map(|channel| channel.id))
            }
            DeckDevice::Channel(id) => DeviceAct::Create(id.clone()),
            DeckDevice::Stream => DeviceAct::Switch(Switched::Stream),
            _ => DeviceAct::Switch(Switched::Microphone),
        }
    }

    fn create_output(&mut self, id: &str, cx: &mut Context<Self>) {
        self.configure("The output was not created", cx, |config| {
            for channel in config.channels.iter_mut().filter(|c| c.id == id) {
                channel.enabled = true;
            }
        });
    }

    fn set_device(&mut self, which: Switched, on: bool, cx: &mut Context<Self>) {
        self.configure("The device was not changed", cx, |config| match which {
            Switched::Stream => config.stream_device = on,
            Switched::Microphone => config.microphone_device = on,
        });
    }

    fn ask_to_remove(channel: ChannelId, title: &str, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        confirm(
            format!("Remove {title}?"),
            "The output disappears for other applications, and its channel with its levels and \
             effects goes with it.",
            "Remove",
            window,
            cx,
            move |_, cx| {
                // Fails only while the window is being closed.
                let _ = this.update(cx, |this, cx| {
                    let result = this.services.audio.remove_channel(channel);
                    report("The output was not removed", result, &this.services);
                    this.refresh(cx);
                });
            },
        );
    }

    /// The menu of the row of a device.
    fn device_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        (device, title): (&DeckDevice, &SharedString),
        wanted: bool,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let view = this.read(cx);
        let act = view.act_of(device, wanted);
        let can_choose = wanted && !view.capabilities_create(device);
        let menu = match can_choose {
            true => {
                let (this, device) = (this.clone(), device.clone());
                menu.submenu(INSTALLED, window, cx, move |menu, _, cx| {
                    Self::installed_menu(&this, menu, &device, cx)
                })
                .separator()
            }
            false => menu,
        };
        menu.item(match act {
            DeviceAct::Remove(channel) => {
                let title = title.clone();
                let item = PopupMenuItem::new("Remove\u{2026}")
                    .danger()
                    .disabled(channel.is_none());
                does(this, item, move |_, window, cx| {
                    if let Some(channel) = channel {
                        Self::ask_to_remove(channel, &title, window, cx);
                    }
                })
            }
            DeviceAct::Create(id) => {
                does(this, PopupMenuItem::new("Create"), move |this, _, cx| {
                    this.create_output(&id, cx)
                })
            }
            DeviceAct::Switch(which) => {
                let label = match wanted {
                    true => "Turn off",
                    false => "Turn on",
                };
                does(this, PopupMenuItem::new(label), move |this, _, cx| {
                    this.set_device(which, !wanted, cx);
                })
            }
        })
    }

    /// Says when nothing plays into the deck's microphone, and offers to change that.
    fn render_feed(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let mixer = self.services.audio.mixer().ok()?;
        let wanted = self.known.feed.clone()?;
        if mixer.config().microphone.device == wanted {
            return None;
        }
        Some(
            div()
                .pl(u(40.0))
                .pr(u(12.0))
                .pb(u(8.0))
                .flex()
                .items_center()
                .gap(u(12.0))
                .child(
                    note(
                        "The microphone is silent, because the microphone mix plays into another \
                         device.",
                        cx,
                    )
                    .flex_1()
                    .min_w_0(),
                )
                .child(
                    text_button("connect-microphone", None, "Connect", cx).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let result = mixer.select_output(MixId::Microphone, wanted.clone());
                            report("The microphone was not connected", result, &this.services);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
        )
    }

    /// Whether the device has a row that is on, which tells its problems.
    fn has_row(&self, device: &DeckDevice) -> bool {
        match device {
            DeckDevice::Channel(id) => {
                let mut channels = self.config.channels.iter();
                channels.any(|channel| channel.enabled && channel.id == *id)
            }
            DeckDevice::Stream => self.config.stream_device,
            DeckDevice::Microphone | DeckDevice::MicrophoneFeed => self.config.microphone_device,
            // It comes and goes by itself.
            DeckDevice::Desktop | DeckDevice::App(_) => false,
            // The view of the routes has those.
            DeckDevice::Silence
            | DeckDevice::Route(_)
            | DeckDevice::RouteEffects(_)
            | DeckDevice::RouteMicrophone(_) => false,
        }
    }

    /// One switch for "everything through the mixer": the channel is the default output then.
    fn render_catch_all(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let channel = catch_all(&self.config)?;
        let on = is_catch_all(&self.config);
        let subtitle = match on {
            true => format!("What has no channel of its own plays into {}", channel.name),
            false => "Off: only applications with a channel are in the mixer".into(),
        };
        let target = DeviceRef::Channel(channel.id.clone());
        let label = "Send all applications through the mixer";
        let row = ListRow::new("send-all", label)
            .icon("sliders-vertical")
            .subtitle(subtitle)
            .role(Role::ListItem)
            .trailing(
                Switch::new("send-all-on")
                    .small()
                    .checked(on)
                    .accessibility_label(label)
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        let sink = on.then(|| target.clone());
                        this.configure("The default output was not changed", cx, |config| {
                            config.default_sink = sink;
                        });
                    })),
            );
        Some(row.into_any_element())
    }

    fn render_listed(&self, device: &DeviceRef, cx: &Context<Self>) -> AnyElement {
        if !self.config.enabled {
            return self.render_other(device, cx);
        }
        let prefix = self.config.device_prefix.trim();
        match device {
            DeviceRef::Channel(id) => {
                let channel = self
                    .config
                    .channels
                    .iter()
                    .find(|channel| channel.id == *id);
                let Some(channel) = channel else {
                    return self.render_other(device, cx);
                };
                self.render_device(
                    device,
                    &DeckDevice::Channel(id.clone()),
                    format!("{prefix}: {}", channel.name),
                    "",
                    channel.enabled,
                    cx,
                )
            }
            DeviceRef::Stream => self.render_device(
                device,
                &DeckDevice::Stream,
                format!("{prefix} Stream"),
                "An output with the stream mix, for OBS to record",
                self.config.stream_device,
                cx,
            ),
            DeviceRef::Microphone => self.render_device(
                device,
                &DeckDevice::Microphone,
                format!("{prefix} Microphone"),
                "Choose it as the microphone in a call or a game",
                self.config.microphone_device,
                cx,
            ),
            _ => self.render_other(device, cx),
        }
    }

    /// The rows of the devices with their rules, and where in them something is.
    pub(super) fn render_devices(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> (Vec<AnyElement>, Vec<(Place, usize)>) {
        let mut places = Vec::new();
        let enabled = self.config.enabled;
        let mut rows = vec![SectionHeader::new("Devices that applications see").into_any_element()];
        rows.push(
            ListRow::new("devices-enabled", "Virtual audio devices")
                .icon("cable")
                .subtitle(match enabled {
                    true => "They exist while Rizzy Deck runs",
                    false => "Off: applications play straight to your outputs",
                })
                .role(Role::ListItem)
                .trailing(
                    Switch::new("enabled")
                        .small()
                        .checked(enabled)
                        .accessibility_label("Virtual audio devices")
                        .on_change(cx.listener(|this, on: &bool, _, cx| {
                            let on = *on;
                            this.configure("The devices were not changed", cx, |config| {
                                config.enabled = on;
                            });
                        })),
                )
                .into_any_element(),
        );
        // What no row below tells.
        rows.extend(
            (self.problems.iter())
                .filter(|problem| {
                    !enabled || !about(problem, &self.config).is_some_and(|d| self.has_row(&d))
                })
                .map(|problem| {
                    let (text, fix) = explain(problem, &self.config);
                    let told = Diagnostic::warning(ServiceId::Routing, problem.key.clone(), text);
                    let row = problem_row(&told.with_fix(fix), cx);
                    row.px(u(ROW_INSET)).into_any_element()
                }),
        );
        if enabled {
            rows.extend(self.render_catch_all(cx));
            rows.extend(self.render_defaults(cx));
        }
        for device in self.listed() {
            places.push((Place::Device(device.clone()), rows.len()));
            rows.push(self.render_listed(&device, cx));
            if device == DeviceRef::Microphone && enabled && self.config.microphone_device {
                rows.extend(self.render_feed(cx));
            }
            if self.is_open(&device) {
                self.render_grid(&device, &mut rows, &mut places, window, cx);
            }
        }
        if !enabled {
            return (rows, places);
        }
        rows.extend(self.render_cables(cx));
        if let Some(capabilities) = &self.known.capabilities {
            rows.extend(capabilities.notes.iter().map(|text| {
                note(text.clone(), cx)
                    .px(u(12.0))
                    .py(u(4.0))
                    .into_any_element()
            }));
        }
        (rows, places)
    }
}

/// The channel that gets what has none: the one that is the default output, "System", or the first.
fn catch_all(config: &RoutingConfig) -> Option<&deck_routing::ChannelConfig> {
    let find = |id: &str| {
        let mut channels = config.channels.iter();
        channels.find(|channel| channel.enabled && channel.id == id)
    };
    let chosen = match &config.default_sink {
        Some(DeviceRef::Channel(id)) => find(id),
        _ => None,
    };
    chosen
        .or_else(|| find("system"))
        .or_else(|| config.channels.iter().find(|channel| channel.enabled))
}

/// Whether every application plays into the mixer unless it is told otherwise.
fn is_catch_all(config: &RoutingConfig) -> bool {
    matches!(&config.default_sink, Some(DeviceRef::Channel(_)))
}

/// Whether a problem belongs to a route and not to an application or a device in this view.
pub(crate) fn is_of_route(problem: &Diagnostic, config: &RoutingConfig) -> bool {
    let action = problem.key.strip_prefix("failed:").unwrap_or_default();
    let device = about(problem, config);
    action.contains("audio route")
        || matches!(
            device,
            Some(
                DeckDevice::Silence
                    | DeckDevice::Route(_)
                    | DeckDevice::RouteEffects(_)
                    | DeckDevice::RouteMicrophone(_)
            )
        )
}

/// The device of the deck that a problem is about, if it is one.
fn about(problem: &Diagnostic, config: &RoutingConfig) -> Option<DeckDevice> {
    let action = problem.key.strip_prefix("failed:")?;
    let own = match action {
        "connect the virtual microphone" => Some(DeckDevice::Microphone),
        _ => None,
    };
    own.or_else(|| {
        let specs = config.device_specs(DEFAULT_NAMESPACE).into_iter();
        let channels = (config.channels.iter()).map(|c| DeckDevice::Channel(c.id.clone()));
        let by_name = specs
            .filter(|(_, spec)| action.strip_suffix(spec.description.as_str()).is_some())
            .map(|(device, _)| device);
        let by_reference = channels
            .chain([DeckDevice::Stream, DeckDevice::Microphone])
            .filter(|device| {
                let reference = device.reference();
                reference.is_some_and(|name| action.starts_with(&format!("use {name} (")))
            });
        by_name.chain(by_reference).next()
    })
    .map(|device| match device {
        // One device to the user.
        DeckDevice::MicrophoneFeed => DeckDevice::Microphone,
        device => device,
    })
}

/// A problem of the routing and what to do, in words of the page. The log has those of the router,
/// with the numbers of nodes and ports.
fn explain(problem: &Diagnostic, config: &RoutingConfig) -> (String, String) {
    const AGAIN: &str = "Turn Virtual audio devices off and on again.";
    let fix = problem.fix.clone();
    let Some(action) = problem.key.strip_prefix("failed:") else {
        // It is no step of the router that failed, and says itself what it is about.
        return (problem.problem.clone(), fix.unwrap_or_default());
    };
    let text = match (action, about(problem, config)) {
        ("connect the virtual microphone", _) => "The virtual microphone is not connected.".into(),
        (action, Some(device)) if action.starts_with("use ") => {
            let name = device.reference();
            let name = name.map_or_else(SharedString::default, |device| {
                name_in(config, &Graph::default(), &device)
            });
            return (
                format!("The device chosen for {name} is not there."),
                fix.unwrap_or_else(|| "Connect it, or choose another one.".into()),
            );
        }
        (action, Some(_)) if action.starts_with("create ") => {
            "The system did not create this device.".into()
        }
        (action, Some(_)) if action.starts_with("remove ") => {
            "The system did not remove this device.".into()
        }
        (action, _) if action.starts_with("move ") => {
            return (
                "An application could not be moved to its device.".into(),
                fix.unwrap_or_else(|| "Choose the device again in the list above.".into()),
            );
        }
        ("set up the audio devices", _) => "The virtual audio devices are not complete.".into(),
        _ => "The audio system refused a change of the devices.".into(),
    };
    (text, fix.unwrap_or_else(|| AGAIN.into()))
}

/// The name of the side of a cable that applications record from.
fn other_side(graph: &Graph, cables: &[VirtualCable], sink: &str) -> Option<String> {
    let sink = graph.device(Direction::Playback, sink)?.id;
    let cable = cables.iter().find(|cable| cable.sink == Some(sink))?;
    Some(graph.node(cable.source?)?.label().to_owned())
}

/// Puts an installed device in the place of a virtual one.
fn use_device(
    config: &mut RoutingConfig,
    device: &DeckDevice,
    choice: Option<String>,
    source: Option<String>,
) {
    match device {
        DeckDevice::Channel(id) => {
            for channel in config
                .channels
                .iter_mut()
                .filter(|channel| channel.id == *id)
            {
                channel.device = choice.clone();
            }
        }
        DeckDevice::Stream => config.stream_endpoint = choice,
        DeckDevice::MicrophoneFeed | DeckDevice::Microphone => {
            config.microphone_sink = choice;
            config.microphone_source = source;
        }
        DeckDevice::Desktop
        | DeckDevice::App(_)
        | DeckDevice::Silence
        | DeckDevice::Route(_)
        | DeckDevice::RouteEffects(_)
        | DeckDevice::RouteMicrophone(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn as_many_rules_as_fit_are_beside_each_other() {
        assert_eq!(columns(199.0), 1);
        assert_eq!(columns(407.0), 1);
        assert_eq!(columns(408.0), 2);
        assert_eq!(columns(616.0), 3);
        assert_eq!(columns(grid_width(350.0, true)), 1);
    }

    #[test]
    fn arrows_lead_through_a_grid_and_out_of_it() {
        // Three beside each other: 0 1 2, 3 4.
        let step = |key, at| step(key, at, 5, 3);
        assert_eq!(step("right", 2), Some(Step::To(3)));
        assert_eq!(step("right", 4), Some(Step::To(4)));
        assert_eq!(step("left", 0), Some(Step::To(0)));
        assert_eq!(step("down", 1), Some(Step::To(4)));
        assert_eq!(step("down", 2), Some(Step::To(4)));
        assert_eq!(step("down", 3), Some(Step::Below));
        assert_eq!(step("up", 1), Some(Step::Above));
        assert_eq!(step("up", 4), Some(Step::To(1)));
        assert_eq!(step("end", 0), Some(Step::To(4)));
        assert_eq!(step("a", 0), None);
        assert_eq!(super::step("down", 0, 0, 3), None);
    }

    #[test]
    fn rules_are_counted() {
        let (on, off) = (true, false);
        let say = |rules: &[bool]| count_text(&DeviceRef::Stream, rules);
        assert_eq!(say(&[]), "No rules");
        assert_eq!(say(&[on]), "1 rule");
        assert_eq!(say(&[off]), "1 rule, off");
        assert_eq!(say(&[on, off, on]), "3 rules, 1 off");
        let left = count_text(&DeviceRef::Default, &[on, on]);
        assert_eq!(left, "2 applications left alone");
    }

    #[test]
    fn problems_belong_to_their_device_and_are_plain() {
        let config = RoutingConfig::default();
        let problem = |action: &str| {
            let text = format!("cannot {action}: audio node 57 was not found");
            Diagnostic::warning(ServiceId::Routing, format!("failed:{action}"), text)
        };
        for (action, device) in [
            (
                "connect the virtual microphone",
                Some(DeckDevice::Microphone),
            ),
            (
                "create Rizzy Deck Microphone Feed",
                Some(DeckDevice::Microphone),
            ),
            (
                "create Rizzy Deck: Music",
                Some(DeckDevice::Channel("music".into())),
            ),
            (
                "move Spotify to Rizzy Deck: Music",
                Some(DeckDevice::Channel("music".into())),
            ),
            ("set up the audio devices", None),
        ] {
            let problem = problem(action);
            assert_eq!(about(&problem, &config), device, "{action}");
            let (text, fix) = explain(&problem, &config);
            assert!(!text.contains("57") && text.ends_with('.'), "{text}");
            assert!(fix.ends_with('.'), "{fix}");
        }
        // One that is not of the router says what it is about.
        let words = "Rizzy Deck is not the system microphone";
        let other = Diagnostic::warning(ServiceId::Routing, "system-microphone", words);
        let other = other.with_fix("Clear Default input in the settings.");
        let (text, fix) = explain(&other, &config);
        assert!(text.contains("system microphone"), "{text}");
        assert_eq!(fix, "Clear Default input in the settings.");
    }

    #[test]
    fn everything_goes_to_the_system_channel_if_there_is_one() {
        let mut config = RoutingConfig::default();
        let name = |config: &RoutingConfig| catch_all(config).map(|channel| channel.id.clone());
        assert_eq!(name(&config).as_deref(), Some("system"));
        assert!(!is_catch_all(&config));
        config.default_sink = Some(DeviceRef::Channel("music".into()));
        assert_eq!(name(&config).as_deref(), Some("music"));
        assert!(is_catch_all(&config));
        config.default_sink = None;
        config.channels.retain(|channel| channel.id != "system");
        assert_eq!(name(&config).as_deref(), Some("game"));
        config.channels.clear();
        assert_eq!(name(&config), None);
    }

    #[test]
    fn installed_devices_take_the_place_of_virtual_ones() {
        let mut config = RoutingConfig::default();
        let cable = Some("CABLE Input".to_owned());
        let output = Some("CABLE Output".to_owned());
        let music = DeckDevice::Channel("music".into());
        use_device(&mut config, &music, cable.clone(), None);
        let channel = config.channels.iter().find(|channel| channel.id == "music");
        assert_eq!(channel.and_then(|channel| channel.device.clone()), cable);
        use_device(
            &mut config,
            &DeckDevice::Microphone,
            cable.clone(),
            output.clone(),
        );
        assert_eq!(config.microphone_sink, cable);
        assert_eq!(config.microphone_source, output);
        use_device(&mut config, &DeckDevice::Microphone, None, None);
        assert_eq!(config.microphone_sink, None);
    }
}
