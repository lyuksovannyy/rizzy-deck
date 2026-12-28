//! The list of currencies that an amount of money is converted into: its order, what is taken out and what
//! is added.

use crate::builtin_keys::{self, BuiltinKey};
use crate::services::{CURRENCIES, CurrencySettings, Services};
use crate::theme::{ActiveTokens as _, radius, u};
use crate::ui::list_field::place_of;
use crate::ui::picker::{Choice, Picker, PickerEvent, picker_button};
use crate::ui::{
    DragLabel, EntryMenu as _, EntryMenus as _, ListRow, Named as _, does, icon, keyed_danger,
    keyed_item, landing,
};
use deck_core::toml::Value;
use deck_math::Currency;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

actions!(
    currencies,
    [
        /// Selects the currency above.
        PreviousCurrency,
        /// Selects the currency below.
        NextCurrency,
        /// Moves the currency up.
        MoveUp,
        /// Moves the currency down.
        MoveDown,
        /// Moves the currency to the top.
        MoveToTop,
        /// Moves the currency to the bottom.
        MoveToBottom,
        /// Removes the currency.
        Remove,
    ]
);

const CONTEXT: &str = "CurrencyList";

pub(super) fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", PreviousCurrency, context),
        KeyBinding::new("down", NextCurrency, context),
        builtin_keys::MOVE_CURRENCY_UP.bind(MoveUp, context, cx),
        builtin_keys::MOVE_CURRENCY_DOWN.bind(MoveDown, context, cx),
        builtin_keys::MOVE_CURRENCY_TO_TOP.bind(MoveToTop, context, cx),
        builtin_keys::MOVE_CURRENCY_TO_BOTTOM.bind(MoveToBottom, context, cx),
        builtin_keys::REMOVE_CURRENCY.bind(Remove, context, cx),
    ]);
}

/// A way to move a currency without dragging it, for the menu and the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Move {
    Up,
    Down,
    ToTop,
    ToBottom,
}

impl Move {
    const ALL: [Self; 4] = [Self::Up, Self::Down, Self::ToTop, Self::ToBottom];

    fn title(self) -> &'static str {
        match self {
            Self::Up => "Move Up",
            Self::Down => "Move Down",
            Self::ToTop => "Move to Top",
            Self::ToBottom => "Move to Bottom",
        }
    }

    fn key(self) -> &'static BuiltinKey {
        match self {
            Self::Up => &builtin_keys::MOVE_CURRENCY_UP,
            Self::Down => &builtin_keys::MOVE_CURRENCY_DOWN,
            Self::ToTop => &builtin_keys::MOVE_CURRENCY_TO_TOP,
            Self::ToBottom => &builtin_keys::MOVE_CURRENCY_TO_BOTTOM,
        }
    }

    /// Where it leads from `index` in a list of `count`, or `None` if nothing moves.
    fn target(self, index: usize, count: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        let to = match self {
            Self::Up => index.checked_sub(1)?,
            Self::Down => index + 1,
            Self::ToTop => 0,
            Self::ToBottom => last,
        };
        (index <= last && to <= last && to != index).then_some(to)
    }
}

/// A currency on its way to another place.
struct DraggedCurrency {
    index: usize,
    entry: String,
}

impl DraggedCurrency {
    /// Where it goes when it is dropped before what is at `before` now: from and to.
    fn landing(&self, before: usize, list: &[String]) -> Option<(usize, usize)> {
        let from = place_of(list, self.index, &self.entry)?;
        Some((from, landing(from, before, list.len())?))
    }
}

/// The list before a change that can be taken back.
struct Before {
    what: String,
    list: Vec<String>,
}

/// The list; see the module.
pub(super) struct CurrencyList {
    picker: Option<Entity<Picker>>,
    before: Option<Before>,
    error: Option<SharedString>,
    selected: usize,
    /// The place before which a dragged currency would land now. None where it would not move.
    drop_before: Option<usize>,
    focus: FocusHandle,
    /// Where the selected currency is, for its menu.
    current: FocusHandle,
    add: FocusHandle,
}

/// The entries of the settings, which may also have been written by hand.
fn listed(cx: &App) -> Vec<String> {
    let settings = Services::global(cx).settings.get::<CurrencySettings>();
    settings.currencies
}

/// The name of an entry: that of the currency, or what is there if it is none.
fn name_of(entry: &str) -> String {
    Currency::find(entry).map_or_else(|| entry.to_owned(), |currency| currency.title().to_owned())
}

fn default_list() -> Vec<String> {
    CurrencySettings::DEFAULT.map(str::to_owned).to_vec()
}

fn reset_title() -> String {
    format!("Reset to {}", CurrencySettings::DEFAULT.join(", "))
}

impl CurrencyList {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            picker: None,
            before: None,
            error: None,
            selected: 0,
            drop_before: None,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            current: cx.focus_handle(),
            add: cx.focus_handle(),
        }
    }

    /// Gives the keyboard to the list, or to the button that adds a currency while there are none.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match listed(cx).is_empty() {
            true => self.add.focus(window, cx),
            false => self.focus.focus(window, cx),
        }
    }

    fn set(&mut self, list: Vec<String>, cx: &mut Context<Self>) {
        self.selected = self.selected.min(list.len().saturating_sub(1));
        let settings = &Services::global(cx).settings;
        let stored = settings.set_value(CURRENCIES, Value::from(list));
        self.error = stored.err().map(|error| error.to_string().into());
        cx.notify();
    }

    fn add(&mut self, code: &str, cx: &mut Context<Self>) {
        let mut list = listed(cx);
        list.push(code.to_owned());
        self.before = None;
        self.selected = list.len() - 1;
        self.set(list, cx);
    }

    fn remove(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut list = listed(cx);
        if index >= list.len() {
            return;
        }
        let before = list.clone();
        let removed = list.remove(index);
        self.before = Some(Before {
            what: format!("Removed \u{201c}{}\u{201d}.", name_of(&removed)),
            list: before,
        });
        let is_empty = list.is_empty();
        self.set(list, cx);
        if is_empty && self.focus.is_focused(window) {
            self.add.focus(window, cx);
        }
    }

    /// Moves a currency to a place in the list, which counts without it.
    fn relocate(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let mut list = listed(cx);
        if from < list.len() && to < list.len() {
            let entry = list.remove(from);
            list.insert(to, entry);
            self.before = None;
            self.selected = to;
            self.set(list, cx);
        }
    }

    /// Does one of the moves, if it leads anywhere.
    fn shift(&mut self, index: usize, by: Move, cx: &mut Context<Self>) {
        if let Some(to) = by.target(index, listed(cx).len()) {
            self.relocate(index, to, cx);
        }
    }

    /// Marks where the dragged currency would land.
    fn drag_over(&mut self, before: Option<usize>, cx: &mut Context<Self>) {
        if self.drop_before != before {
            self.drop_before = before;
            cx.notify();
        }
    }

    /// Puts the dragged currency where the mark is.
    fn drop_here(
        &mut self,
        dragged: &DraggedCurrency,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.drop_before.take();
        cx.notify();
        let place = before.and_then(|before| dragged.landing(before, &listed(cx)));
        if let Some((from, to)) = place {
            self.select(to, window, cx);
            self.relocate(from, to, cx);
        }
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.before = Some(Before {
            what: "The list was reset.".to_owned(),
            list: listed(cx),
        });
        self.set(default_list(), cx);
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(before) = self.before.take() {
            self.set(before.list, cx);
        }
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let last = listed(cx).len().saturating_sub(1);
        self.selected = match down {
            true => (self.selected + 1).min(last),
            false => self.selected.saturating_sub(1),
        };
        cx.notify();
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = index;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Opens the list of all currencies, or closes it.
    fn open_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if !open {
            self.picker = None;
            return;
        }
        let there: Vec<_> = (listed(cx).iter())
            .filter_map(|entry| Currency::find(entry))
            .collect();
        let choices = Currency::all().iter();
        let choices = choices
            .filter(|currency| !there.contains(currency))
            .map(|currency| Choice {
                id: currency.code().to_owned(),
                title: currency.title().into(),
                detail: match currency.sign() {
                    Some(sign) => format!("{} {sign}", currency.code()).into(),
                    None => currency.code().into(),
                },
                section: match currency.is_crypto() {
                    true => "Crypto currencies".into(),
                    false => "Money".into(),
                },
                ..Choice::default()
            })
            .collect();
        let picker = cx.new(|cx| Picker::new("Search by name or code", choices, window, cx));
        cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            this.picker = None;
            if let PickerEvent::Chosen(code) = event {
                this.add(code, cx);
                this.focus(window, cx);
            }
            cx.notify();
        })
        .detach();
        self.picker = Some(picker);
    }

    /// What can be done with the whole list, for the menu of the setting.
    pub fn menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        if listed(cx) == default_list() {
            return menu;
        }
        menu.item(does(
            this,
            PopupMenuItem::new(reset_title()),
            |list, _, cx| {
                list.reset(cx);
            },
        ))
    }

    fn entry_menu(
        this: &Entity<Self>,
        index: usize,
        entry: &str,
        menu: PopupMenu,
        cx: &App,
    ) -> PopupMenu {
        let count = listed(cx).len();
        // The keys are for the one that is selected.
        let is_selected = this.read(cx).selected == index;
        let key = |key: &builtin_keys::BuiltinKey| key.shown(cx).filter(|_| is_selected);
        let moves = Move::ALL.into_iter();
        let moves = moves.filter(|by| by.target(index, count).is_some());
        let menu = moves.fold(menu, |menu, by| {
            let entry = entry.to_owned();
            let item = keyed_item(by.title(), key(by.key()));
            menu.item(does(this, item, move |list, _, cx| {
                if let Some(index) = place_of(&listed(cx), index, &entry) {
                    list.shift(index, by, cx);
                }
            }))
        });
        let entry = entry.to_owned();
        let remove = keyed_danger("Remove", key(&builtin_keys::REMOVE_CURRENCY));
        menu.when(count > 1, PopupMenu::separator).item(does(
            this,
            remove,
            move |list, window, cx| {
                if let Some(index) = place_of(&listed(cx), index, &entry) {
                    list.remove(index, window, cx);
                }
            },
        ))
    }

    fn row(
        &self,
        index: usize,
        entry: &str,
        list: &[String],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let currency = Currency::find(entry);
        let is_repeated = currency.is_some_and(|currency| {
            let mut before = list[..index].iter();
            before.any(|other| Currency::find(other) == Some(currency))
        });
        let name = SharedString::from(name_of(entry));
        let at_pointer = name.clone();
        let (detail, problem) = match currency {
            None => ("", Some("Not a known currency, so it is left out")),
            Some(currency) if is_repeated => (currency.code(), Some("Already in the list")),
            Some(currency) => (currency.code(), None),
        };
        let color = tokens.text_secondary;
        let button = |id: &'static str, name_of_icon: &'static str| {
            Button::new((id, index))
                .ghost()
                .xsmall()
                .icon(icon(name_of_icon, 12.0, color))
        };
        let trailing = div()
            .flex()
            .items_center()
            .gap(u(4.0))
            .children(problem.map(|problem| div().text_color(tokens.warning).child(problem)))
            .child(
                button("remove-currency", "x")
                    .tooltip("Remove")
                    .accessibility_label(format!("Remove {name}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.remove(index, window, cx);
                    })),
            );
        let label = match problem {
            Some(problem) => format!("{name}. {problem}"),
            None => format!("{name}, {detail}"),
        };
        let row = ListRow::new(("currency", index), name)
            .label(label)
            .subtitle(detail)
            .height(ListRow::COMPACT)
            .selected(index == self.selected && self.focus.is_focused(window))
            .position(index, list.len())
            .trailing(trailing)
            .on_click(cx.listener(move |this, _, window, cx| this.select(index, window, cx)));
        let row = match currency.and_then(Currency::sign) {
            Some(sign) if sign.chars().count() == 1 => row.emoji(sign),
            _ if currency.is_some_and(Currency::is_crypto) => row.icon("coins"),
            _ if currency.is_some() => row.icon("banknote"),
            _ => row.icon("triangle-alert").icon_color(Some(tokens.warning)),
        };
        let of_menu = entry.to_owned();
        let dragged = DraggedCurrency {
            index,
            entry: entry.to_owned(),
        };
        // Over the edge between two rows, so that nothing moves.
        let mark = || {
            div()
                .id("currency-drop-mark")
                .test_support()
                .absolute()
                .left_0()
                .right_0()
                .h(px(2.0))
                .rounded_full()
                .bg(tokens.accent)
        };
        let is_last = index + 1 == list.len();
        div()
            .id(("currency-row", index))
            .test_support()
            .relative()
            .child(row)
            .when(self.drop_before == Some(index), |this| {
                this.child(mark().top(px(-1.0)))
            })
            .when(is_last && self.drop_before == Some(index + 1), |this| {
                this.child(mark().bottom(px(-1.0)))
            })
            .when(list.len() > 1, |this| {
                this.on_drag(dragged, move |_, grabbed, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| DragLabel::new(at_pointer.clone()).beside(grabbed))
                })
            })
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<DraggedCurrency>, _, cx| {
                    let position = event.event.position;
                    if event.bounds.contains(&position) {
                        let is_below = position.y > event.bounds.center().y;
                        let before = index + usize::from(is_below);
                        let place = event.drag(cx).landing(before, &listed(cx));
                        this.drag_over(place.map(|_| before), cx);
                    }
                },
            ))
            .entry_menu_of(
                cx.weak_entity(),
                (index == self.selected).then_some(&self.current),
                move |this, window, cx| this.select(index, window, cx),
                move |list, menu, _, cx| Self::entry_menu(list, index, &of_menu, menu, cx),
            )
    }
}

impl Render for CurrencyList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = listed(cx);
        // Another change, such as one in the palette, may have made it shorter.
        self.selected = self.selected.min(list.len().saturating_sub(1));
        // It may have ended somewhere else.
        if !cx.has_active_drag() {
            self.drop_before = None;
        }
        let rows: Vec<_> = (list.iter().enumerate())
            .map(|(index, entry)| self.row(index, entry, &list, window, cx))
            .collect();
        let is_empty = rows.is_empty();
        let tokens = cx.tokens();
        let ring = tokens.accent;
        let this = cx.weak_entity();
        let add = picker_button(
            "all-currencies",
            Button::new("add-currency")
                .outline()
                .small()
                .track_focus(&self.add)
                .icon(icon("plus", 14.0, tokens.text_secondary))
                .named("Add Currency"),
            self.picker.clone(),
            move |open, window, cx| {
                // Fails when the page is gone.
                let _ = this.update(cx, |list, cx| list.open_picker(open, window, cx));
            },
            cx,
        );
        let reset = (list != default_list()).then(|| {
            Button::new("reset-currencies")
                .ghost()
                .small()
                .named(reset_title())
                .on_click(cx.listener(|this, _, _, cx| this.reset(cx)))
        });
        let before = self.before.as_ref().map(|before| {
            div()
                .id("currency-changed")
                .role(Role::Status)
                .aria_label(before.what.clone())
                .test_support()
                .flex()
                .items_center()
                .gap(u(8.0))
                .text_color(tokens.text_secondary)
                .child(before.what.clone())
                .child(
                    Button::new("undo-currencies")
                        .ghost()
                        .small()
                        .named("Undo")
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                )
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .when(is_empty, |this| {
                this.child(
                    div()
                        .text_color(tokens.text_secondary)
                        .child("None. Add a currency to see amounts in it."),
                )
            })
            .when(!is_empty, |this| {
                this.child(
                    div()
                        .id("currency-list")
                        .role(Role::ListBox)
                        .aria_label("Currencies to convert into")
                        .test_support()
                        .key_context(CONTEXT)
                        .track_focus(&self.focus)
                        .entry_menus(&self.current)
                        .on_action(cx.listener(|this, _: &PreviousCurrency, _, cx| {
                            this.step(false, cx);
                        }))
                        .on_action(cx.listener(|this, _: &NextCurrency, _, cx| this.step(true, cx)))
                        .on_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            this.shift(this.selected, Move::Up, cx);
                        }))
                        .on_action(cx.listener(|this, _: &MoveDown, _, cx| {
                            this.shift(this.selected, Move::Down, cx);
                        }))
                        .on_action(cx.listener(|this, _: &MoveToTop, _, cx| {
                            this.shift(this.selected, Move::ToTop, cx);
                        }))
                        .on_action(cx.listener(|this, _: &MoveToBottom, _, cx| {
                            this.shift(this.selected, Move::ToBottom, cx);
                        }))
                        .on_action(cx.listener(|this, _: &Remove, window, cx| {
                            this.remove(this.selected, window, cx);
                        }))
                        .on_drag_move(cx.listener(
                            |this, event: &DragMoveEvent<DraggedCurrency>, _, cx| {
                                if !event.bounds.contains(&event.event.position) {
                                    this.drag_over(None, cx);
                                }
                            },
                        ))
                        .on_drop(cx.listener(|this, dragged: &DraggedCurrency, window, cx| {
                            this.drop_here(dragged, window, cx);
                        }))
                        .rounded(px(radius::CONTROL))
                        .border_1()
                        .border_color(ring.opacity(0.0))
                        .focus_visible(move |style| style.border_color(ring))
                        .children(rows),
                )
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("currencies-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .test_support()
                        .text_color(tokens.danger)
                        .child(error),
                )
            })
            .children(before)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(8.0))
                    .child(add)
                    .children(reset),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_move_leads_somewhere_or_is_not_offered() {
        let targets = |index, count| Move::ALL.map(|by| by.target(index, count));
        assert_eq!(targets(0, 3), [None, Some(1), None, Some(2)]);
        assert_eq!(targets(1, 3), [Some(0), Some(2), Some(0), Some(2)]);
        assert_eq!(targets(2, 3), [Some(1), None, Some(0), None]);
        assert_eq!(targets(0, 1), [None; 4]);
        assert_eq!(targets(0, 0), [None; 4]);
        assert_eq!(targets(5, 3), [None; 4], "one that is gone");
    }

    #[test]
    fn a_dragged_currency_is_found_where_it_is_now() {
        let list = ["EUR", "USD", "BTC"].map(str::to_owned);
        let dragged = |index, entry: &str| DraggedCurrency {
            index,
            entry: entry.to_owned(),
        };
        assert_eq!(dragged(0, "EUR").landing(3, &list), Some((0, 2)));
        assert_eq!(dragged(0, "EUR").landing(1, &list), None, "it stays");
        // The list was changed meanwhile, such as in the palette.
        assert_eq!(dragged(1, "BTC").landing(0, &list), Some((2, 0)));
        assert_eq!(dragged(1, "UAH").landing(0, &list), None);
    }
}
