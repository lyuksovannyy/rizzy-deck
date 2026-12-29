//! The controls for marks and covers: the tools, the list of what is on the picture, and what can be changed about the
//! one that is chosen. Its menu is the same on the picture and in the list.

use super::super::ViewerView;
use super::super::keys::hint;
use super::super::menu::{Act, Offer, add};
use super::panel::{Fields, heading, row};
use super::tools::{Chosen, MarkAct, Tool, act_of};
use super::{EditAct, Editing};
use crate::pages::recorder::fields::{NumberField, show_color};
use crate::pages::recorder::widgets::{Lead, Row, reveal, toggle_button};
use crate::theme::{self, ActiveTokens as _, text, u};
use crate::ui::{
    EntryMenu as _, EntryMenus as _, FieldMenu as _, Swatches, color_button, does, icon, step,
};
use deck_core::accent::Accent;
use deck_core::color::Rgb;
use deck_media::edit::{Fill, LEAST_LETTERS, Shape, Words};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::*;

/// The colors to choose from, with their names. The first one stands out on most pictures.
pub fn colors() -> [(&'static str, Rgb); 8] {
    // The bright ones, whatever the theme: they are for the picture.
    let own = |accent: Accent| (accent.title(), accent.color(true));
    [
        own(Accent::Red),
        own(Accent::Orange),
        own(Accent::Yellow),
        own(Accent::Green),
        own(Accent::Blue),
        own(Accent::Purple),
        ("Black", Rgb::BLACK),
        ("White", Rgb::WHITE),
    ]
}

/// The widgets that keep a state of their own.
pub(super) struct MarkFields {
    words: Entity<TextareaState>,
    width: NumberField,
    letters: NumberField,
    picker: Entity<ColorPickerState>,
    inside: Entity<ColorPickerState>,
    /// How much of the fill there is, in percent.
    opacity: NumberField,
    /// Has the keyboard for all entries of the list.
    list: FocusHandle,
    /// Where the menu of the chosen one opens.
    menu: FocusHandle,
}

impl MarkFields {
    pub fn new(window: &mut Window, cx: &mut Context<ViewerView>) -> Self {
        let words = cx.new(|cx| TextareaState::new(window, cx));
        cx.subscribe(&words, |view, field, event, cx| {
            if matches!(event, InputEvent::Change) {
                let typed = field.read(cx).value().to_string();
                view.change_words("words", cx, |words| words.text = typed);
            }
        })
        .detach();
        let picker = cx.new(|cx| ColorPickerState::new(window, cx));
        cx.subscribe(&picker, |view, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                view.paint_mark(theme::to_rgb(*color), "color", cx);
            }
        })
        .detach();
        let inside = cx.new(|cx| ColorPickerState::new(window, cx));
        cx.subscribe(&inside, |view, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                view.paint_inside(theme::to_rgb(*color), "fill", cx);
            }
        })
        .detach();
        let opacity = NumberField::new(
            ("Opacity of the fill in percent", ""),
            (0.0, 100.0),
            0,
            |view: &mut ViewerView, value, cx| {
                let fill = view.editing.as_ref().and_then(Editing::fill);
                if let Some(fill) = fill {
                    let opacity = value as f32 / 100.0;
                    view.fill_mark(Some(Fill { opacity, ..fill }), "opacity", cx);
                }
            },
            window,
            cx,
        );
        let width = NumberField::new(
            ("Width of the lines in pixels", ""),
            (1.0, 1000.0),
            0,
            |view: &mut ViewerView, value, cx| {
                if let Some(editing) = &mut view.editing {
                    editing.marking.width = value as f32;
                }
                view.change_mark("width", cx, |mark| mark.width = value as f32);
            },
            window,
            cx,
        );
        let letters = NumberField::new(
            ("Size of the letters in pixels", ""),
            (LEAST_LETTERS.into(), 5000.0),
            0,
            |view: &mut ViewerView, value, cx| {
                if let Some(editing) = &mut view.editing {
                    editing.marking.letters = value as f32;
                }
                view.change_words("letters", cx, |words| words.height = value as f32);
            },
            window,
            cx,
        );
        Self {
            words,
            width,
            letters,
            picker,
            inside,
            opacity,
            list: cx.focus_handle().tab_stop(true).tab_index(0),
            menu: cx.focus_handle(),
        }
    }

    /// Shows what is so now.
    pub fn sync(&self, editing: &Editing, window: &mut Window, cx: &mut App) {
        let marking = &editing.marking;
        let is_new = editing.is_new;
        let words = editing.chosen_words();
        if let Some(shown) = words {
            let is_typing = self.words.focus_handle(cx).is_focused(window) && !is_new;
            if !is_typing && self.words.read(cx).value() != shown.text.as_str() {
                let shown = shown.text.clone();
                self.words
                    .update(cx, |field, cx| field.set_value(shown, window, cx));
            }
        }
        let width = editing.chosen_mark().filter(|_| words.is_none());
        let width = width.map_or(marking.width, |mark| mark.width);
        self.width.sync(width.round().into(), is_new, window, cx);
        let letters = words.map_or(marking.letters, |words| words.height);
        self.letters
            .sync(letters.round().into(), is_new, window, cx);
        show_color(&self.picker, editing.color(), window, cx);
        if let Some(fill) = editing.fill() {
            show_color(&self.inside, fill.color, window, cx);
            let percent = (f64::from(fill.opacity) * 100.0).round();
            self.opacity.sync(percent, is_new, window, cx);
        }
    }

    pub fn is_typed_in(&self, window: &Window, cx: &App) -> bool {
        let fields = [
            self.words.focus_handle(cx),
            self.width.state.focus_handle(cx),
            self.letters.state.focus_handle(cx),
            self.opacity.state.focus_handle(cx),
        ];
        fields.iter().any(|field| field.is_focused(window))
    }

    /// Lets the user type over the words of the text that is new.
    pub fn begin_typing(&self, window: &mut Window, cx: &mut App) {
        self.words.update(cx, |field, cx| {
            field.select_all(window, cx);
            field.focus(window, cx);
        });
    }
}

impl Editing {
    /// The color of what is chosen, or of what is drawn next.
    fn color(&self) -> Rgb {
        match self.chosen() {
            Some(Chosen::Mark(at)) => self.edit.marks[at].color,
            Some(Chosen::Cover(at)) => self.edit.covers[at].color,
            None if self.marking.tool == Tool::Cover => self.marking.cover,
            None => self.marking.color,
        }
    }

    /// What is within the shape that is chosen, or within the one that is drawn next.
    fn fill(&self) -> Option<Fill> {
        match self.chosen_mark() {
            Some(mark) => mark.fill,
            None => self.marking.fill,
        }
    }

    /// Whether what is chosen, or drawn next, has something within it.
    fn has_inside(&self) -> bool {
        match self.chosen() {
            Some(_) => self
                .chosen_mark()
                .is_some_and(|mark| mark.shape.has_inside()),
            None => matches!(self.marking.tool, Tool::Rectangle | Tool::Ellipse),
        }
    }
}

impl ViewerView {
    /// Changes the text that is chosen, if it is one.
    fn change_words(
        &mut self,
        kind: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Words),
    ) {
        self.change_mark(kind, cx, |mark| {
            if let Shape::Text(words) = &mut mark.shape {
                change(words);
            }
        });
    }

    /// What something on the picture is called: "Arrow", or the first line of a text.
    pub(super) fn name_of_thing(&self, chosen: Chosen) -> SharedString {
        let editing = self.editing.as_ref();
        let Chosen::Mark(at) = chosen else {
            return "Cover".into();
        };
        let mark = editing.and_then(|editing| editing.edit.marks.get(at));
        let tool = match mark.map(|mark| &mark.shape) {
            Some(Shape::Text(words)) => {
                let mut lines = words.text.lines().map(str::trim);
                let first = lines.find(|line| !line.is_empty());
                return first.unwrap_or("Empty text").to_owned().into();
            }
            Some(Shape::Pen(_)) => Tool::Pen,
            Some(Shape::Line(..)) => Tool::Line,
            Some(Shape::Rectangle(_)) => Tool::Rectangle,
            Some(Shape::Ellipse(_)) => Tool::Ellipse,
            Some(Shape::Arrow(..)) | None => Tool::Arrow,
        };
        tool.title().into()
    }

    /// What can be done with what is chosen, in groups. Nothing if nothing is.
    pub(in super::super) fn offers_of_chosen(&self) -> Vec<Vec<Offer>> {
        let editing = self.editing.as_ref();
        let chosen = editing.and_then(Editing::chosen);
        let offer = |title: &'static str, act| Offer::new(title, Act::Editor(EditAct::Mark(act)));
        let duplicate = offer("Duplicate", MarkAct::Duplicate);
        let delete = vec![offer("Delete", MarkAct::Delete)];
        match chosen {
            None => Vec::new(),
            Some(Chosen::Cover(_)) => vec![vec![duplicate], delete],
            Some(Chosen::Mark(_)) => {
                let is_text = editing.is_some_and(|editing| editing.chosen_words().is_some());
                let words = is_text.then(|| offer("Edit Text", MarkAct::Type));
                vec![
                    words.into_iter().chain([duplicate]).collect(),
                    vec![
                        offer("Bring to Front", MarkAct::ToFront),
                        offer("Send to Back", MarkAct::ToBack),
                    ],
                    delete,
                ]
            }
        }
    }

    fn list_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() || matches!(&*keystroke.key, "left" | "right") {
            return;
        }
        let Some(editing) = &self.editing else {
            return;
        };
        let things = editing.things();
        let chosen = editing.chosen();
        let now = things.iter().position(|thing| Some(*thing) == chosen);
        if let Some(to) = step(&keystroke.key, now, things.len()) {
            cx.stop_propagation();
            self.choose_thing(Some(things[to]), cx);
        }
    }

    pub(super) fn render_tools(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = self.tool();
        let tools = Tool::ALL.map(|tool| {
            let act = act_of(tool);
            let title = hint(tool.title(), act, cx);
            let id = ("tool", tool as usize);
            toggle_button(id, tool.sign(), title, (tool == now, true), cx)
                .accessibility_label(tool.title())
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if !event.is_keyboard() {
                        // So that the keys go on working.
                        this.focus.focus(window, cx);
                    }
                    this.perform(act, window, cx);
                }))
        });
        row("tools").children(tools).into_any_element()
    }

    /// What can be changed about what is chosen, or about what is drawn next.
    pub(super) fn render_mark_controls(
        &self,
        fields: &Fields,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(editing) = &self.editing else {
            return Vec::new();
        };
        let fields = &fields.marks;
        let (tool, chosen) = (editing.marking.tool, editing.chosen());
        if tool == Tool::Select && chosen.is_none() {
            return Vec::new();
        }
        let mut parts = Vec::new();
        let words = editing.chosen_words();
        let is_text = words.is_some() || (chosen.is_none() && tool == Tool::Text);
        let is_cover = match chosen {
            Some(chosen) => matches!(chosen, Chosen::Cover(_)),
            None => tool == Tool::Cover,
        };
        if words.is_some() {
            let words = Textarea::new(&fields.words)
                .aria_label("Text to show")
                .h(u(56.0))
                .text_size(u(text::BODY));
            let words = div().w_full().keeps_field_menu().child(words);
            parts.push(words.into_any_element());
        }
        let has_inside = editing.has_inside();
        if has_inside {
            // Without words nobody could tell which of the two is which.
            parts.push(heading("Line", cx));
        }
        parts.push(self.render_colors(editing, fields, window, cx));
        if is_text {
            let is_bold = words.map_or(editing.marking.is_bold, |words| words.bold);
            let bold = toggle_button("mark-bold", "bold", "Bold", (is_bold, true), cx);
            let bold = bold.on_click(cx.listener(move |this, _, _, cx| {
                if let Some(editing) = &mut this.editing {
                    editing.marking.is_bold = !is_bold;
                }
                this.end_step();
                this.change_words("", cx, |words| words.bold = !is_bold);
                cx.notify();
            }));
            parts.push(
                row("letters")
                    .child("Size")
                    .child(fields.letters.render(false, window, cx))
                    .child(bold)
                    .into_any_element(),
            );
        } else if !is_cover {
            parts.push(
                row("line-width")
                    .child("Width")
                    .child(fields.width.render(false, window, cx))
                    .into_any_element(),
            );
        }
        if has_inside {
            parts.push(heading("Fill", cx));
            parts.push(self.render_fill(editing, fields, window, cx));
            if editing.fill().is_some() {
                parts.push(
                    row("fill-opacity")
                        .child("Opacity")
                        .child(fields.opacity.render(false, window, cx))
                        .child("%")
                        .into_any_element(),
                );
            }
        }
        parts
    }

    fn render_colors(
        &self,
        editing: &Editing,
        fields: &MarkFields,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let color = editing.color();
        let all = colors();
        let selected = all.iter().position(|(_, own)| *own == color);
        let titled = all.map(|(title, own)| (title.into(), theme::color(own)));
        let featured = titled.iter().map(|(_, own)| *own).collect();
        let is_custom = selected.is_none();
        let custom = color_button(
            &fields.picker,
            is_custom.then(|| theme::color(color)),
            is_custom,
            featured,
            "Another color".into(),
            window,
            cx,
        );
        let view = cx.weak_entity();
        Swatches::new("mark-color", "Color", titled.into(), selected)
            .custom(custom)
            .on_change(move |at, _, cx| {
                // Fails when the viewer is gone.
                let _ = view.update(cx, |view, cx| {
                    view.end_step();
                    view.paint_mark(all[at].1, "", cx);
                });
            })
            .into_any_element()
    }

    /// Gives the fill another color, and one that was not there all of it.
    fn paint_inside(&mut self, color: Rgb, kind: &str, cx: &mut Context<Self>) {
        let now = self.editing.as_ref().and_then(Editing::fill);
        self.fill_mark(Some(filled(now, color)), kind, cx);
    }

    fn render_fill(
        &self,
        editing: &Editing,
        fields: &MarkFields,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = editing.fill();
        let view = cx.weak_entity();
        fill_choice(fill, &fields.inside, window, cx)
            .on_change(move |at, _, cx| {
                // Fails when the viewer is gone.
                let _ = view.update(cx, |view, cx| {
                    view.end_step();
                    match at.checked_sub(1) {
                        Some(at) => view.paint_inside(colors()[at].1, "", cx),
                        None => view.fill_mark(None, "", cx),
                    }
                });
            })
            .into_any_element()
    }

    /// Everything on the picture, the top one first.
    pub(super) fn render_things(
        &self,
        fields: &Fields,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(editing) = &self.editing else {
            return Vec::new();
        };
        let things = editing.things();
        if things.is_empty() {
            return Vec::new();
        }
        let (list, menu) = (&fields.marks.list, &fields.marks.menu);
        let chosen = editing.chosen();
        let has_keyboard = list.is_focused(window) && window.last_input_was_keyboard();
        let rows = things.into_iter().enumerate().map(|(index, thing)| {
            let is_chosen = chosen == Some(thing);
            let name = self.name_of_thing(thing);
            let sign = match thing {
                Chosen::Cover(_) => Tool::Cover.sign(),
                Chosen::Mark(at) => match editing.edit.marks[at].shape {
                    Shape::Pen(_) => Tool::Pen.sign(),
                    Shape::Line(..) => Tool::Line.sign(),
                    Shape::Arrow(..) => Tool::Arrow.sign(),
                    Shape::Rectangle(_) => Tool::Rectangle.sign(),
                    Shape::Ellipse(_) => Tool::Ellipse.sign(),
                    Shape::Text(_) => Tool::Text.sign(),
                },
            };
            let row = Row {
                is_selected: is_chosen,
                has_ring: is_chosen && has_keyboard,
                ..Row::new(Lead::Icon(sign), name)
            };
            let view = cx.entity();
            let more = is_chosen.then(|| {
                let more = Button::new("mark-actions").ghost().small();
                more.icon(icon("ellipsis", 14.0, cx.tokens().text_secondary))
                    .tab_stop(false)
                    .tooltip("Actions")
                    .accessibility_label("Actions")
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                        fill(&view, menu, window, cx)
                    })
                    .into_any_element()
            });
            let focus = list.clone();
            let row = row.render(("mark", index), more, cx).on_click(cx.listener(
                move |this, event: &ClickEvent, window, cx| {
                    focus.focus(window, cx);
                    this.choose_thing(Some(thing), cx);
                    if event.click_count() == 2 {
                        let act = Act::Editor(EditAct::Mark(MarkAct::Type));
                        this.perform(act, window, cx);
                    }
                },
            ));
            let row = match is_chosen {
                true => reveal(row, &fields.scroll),
                false => row,
            };
            let focus = list.clone();
            row.entry_menu_of(
                cx.weak_entity(),
                is_chosen.then_some(menu),
                move |view, window, cx| {
                    focus.focus(window, cx);
                    view.choose_thing(Some(thing), cx);
                },
                fill,
            )
            .into_any_element()
        });
        let rows: Vec<_> = rows.collect();
        let list = div()
            .id("marks")
            .role(Role::ListBox)
            .aria_label("On the picture")
            .test_support()
            .track_focus(list)
            .on_key_down(cx.listener(|this, event, _, cx| this.list_key(event, cx)))
            .entry_menus(menu)
            .w_full()
            .flex()
            .flex_col()
            .gap(u(2.0))
            .children(rows);
        vec![heading("On the picture", cx), list.into_any_element()]
    }
}

/// A fill in another color, as opaque as it was. Where there was none, or nothing of it could be seen, there is all of it.
pub fn filled(now: Option<Fill>, color: Rgb) -> Fill {
    let opacity = now.map(|now| now.opacity).filter(|opacity| *opacity > 0.0);
    Fill {
        color,
        opacity: opacity.unwrap_or(1.0),
    }
}

/// The choice of what is within a shape: nothing, which is the first one, one of the [`colors`], or any other.
pub fn fill_choice(
    fill: Option<Fill>,
    picker: &Entity<ColorPickerState>,
    window: &Window,
    cx: &App,
) -> Swatches {
    let all = colors();
    let known = |fill: Fill| all.iter().position(|(_, own)| *own == fill.color);
    let selected = match fill {
        None => Some(0),
        Some(fill) => known(fill).map(|at| at + 1),
    };
    let titled = all.map(|(title, own)| (title.into(), theme::color(own)));
    let featured = titled.iter().map(|(_, own)| *own).collect();
    let is_custom = selected.is_none();
    let color = fill.filter(|_| is_custom);
    let custom = color_button(
        picker,
        color.map(|fill| theme::color(fill.color)),
        is_custom,
        featured,
        "Another color for the fill".into(),
        window,
        cx,
    );
    Swatches::new("mark-fill", "Fill", titled.into(), selected)
        .none("No fill")
        .custom(custom)
}

/// Fills a menu with what can be done with what is chosen.
pub(in super::super) fn fill(
    view: &Entity<ViewerView>,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let editing = view.read(cx).editing.as_ref();
    let cover = editing.and_then(|editing| match editing.chosen()? {
        Chosen::Cover(at) => Some(editing.edit.covers[at].color),
        Chosen::Mark(_) => None,
    });
    let mut menu = menu;
    if let Some(now) = cover {
        let view = view.clone();
        menu = menu.submenu("Color", window, cx, move |menu, _, _| {
            colors().into_iter().fold(menu, |menu, (title, color)| {
                let item = PopupMenuItem::new(title).checked(color == now);
                menu.item(does(&view, item, move |view, _, cx| {
                    view.end_step();
                    view.paint_mark(color, "", cx);
                }))
            })
        });
    }
    let groups = view.read(cx).offers_of_chosen().into_iter();
    groups.enumerate().fold(menu, |menu, (index, group)| {
        let menu = if index > 0 { menu.separator() } else { menu };
        let offers = group.into_iter();
        offers.fold(menu, |menu, offer| add(view, menu, offer, cx))
    })
}
