//! The controls beside a picture that is edited, and the title above it.

use super::super::ViewerView;
use super::super::keys::hint;
use super::super::menu::Act;
use super::crop::{Number, Shape};
use super::marks::MarkFields;
use super::save::{SaveAct, advice_for_version, lines};
use super::{EditAct, Editing};
use crate::pages::recorder::fields::{LINE, NumberField};
use crate::pages::recorder::widgets::{FocusRows, PANEL_INSET, Titled as _, icon_button};
use crate::theme::{ActiveTokens as _, text, to_px, u};
use crate::ui::{DISABLED, does, icon, keyed_item, wheel, wheel_slider};
use deck_media::edit::{MOST_SIDE, MOST_STRAIGHTEN, PictureEdit};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The width of the controls, in design pixels.
const WIDTH: f32 = 264.0;
/// With less room than this they are below the picture.
const NARROW: f32 = 640.0;
/// How much of the height they take there.
const SHARE: f32 = 0.45;

/// Something with a slider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Brightness,
    Contrast,
    Saturation,
    Straighten,
}

impl Control {
    const ALL: [Self; 4] = [
        Self::Brightness,
        Self::Contrast,
        Self::Saturation,
        Self::Straighten,
    ];
    const LOOK: [Self; 3] = [Self::Brightness, Self::Contrast, Self::Saturation];

    const fn title(self) -> &'static str {
        match self {
            Self::Brightness => "Brightness",
            Self::Contrast => "Contrast",
            Self::Saturation => "Saturation",
            Self::Straighten => "Straighten",
        }
    }

    /// The most in both directions, and a step.
    const fn range(self) -> (f32, f32) {
        match self {
            Self::Straighten => (MOST_STRAIGHTEN, 0.5),
            _ => (100.0, 1.0),
        }
    }

    /// What the slider shows.
    fn value(self, edit: &PictureEdit) -> f32 {
        match self {
            Self::Brightness => edit.look.brightness * 100.0,
            Self::Contrast => edit.look.contrast * 100.0,
            Self::Saturation => edit.look.saturation * 100.0,
            Self::Straighten => edit.geometry.straighten,
        }
    }

    fn words(self, value: f32) -> String {
        let number = crate::ui::number((f64::from(value) * 10.0).round() / 10.0);
        let sign = if value > 0.04 { "+" } else { "" };
        match self {
            Self::Straighten => format!("{sign}{number}\u{b0}"),
            _ => format!("{sign}{number}"),
        }
    }
}

/// The numbers of the new size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Width,
    Height,
    Percent,
}

/// The widgets that keep a state of their own.
pub(super) struct Fields {
    sliders: [Entity<SliderState>; 4],
    crop: [NumberField; 4],
    size: [NumberField; 3],
    pub marks: MarkFields,
    pub scroll: ScrollHandle,
    /// Keeps what has the keyboard in view.
    rows: FocusRows,
}

impl Fields {
    fn new(window: &mut Window, cx: &mut Context<ViewerView>) -> Self {
        let sliders = Control::ALL.map(|control| {
            let (most, step) = control.range();
            let slider = SliderState::new().min(-most).max(most).step(step);
            let slider = cx.new(|_| slider.default_value(0.0));
            cx.subscribe_in(&slider, window, move |view, _, event, window, cx| {
                view.on_slider(control, event, window, cx);
            })
            .detach();
            slider
        });
        let most = f64::from(u32::MAX);
        let crop = [
            (("Left edge", "X"), Number::X),
            (("Upper edge", "Y"), Number::Y),
            (("Width of the crop", "W"), Number::Width),
            (("Height of the crop", "H"), Number::Height),
        ];
        let crop = crop.map(|(names, number)| {
            let least = match number {
                Number::X | Number::Y => 0.0,
                Number::Width | Number::Height => 1.0,
            };
            let change = move |view: &mut ViewerView, value, cx: &mut Context<_>| {
                view.type_crop(number, value, cx);
            };
            NumberField::new(names, (least, most), 0, change, window, cx)
        });
        let size = [
            (("Width", "W"), Side::Width, (1.0, f64::from(MOST_SIDE)), 0),
            (
                ("Height", "H"),
                Side::Height,
                (1.0, f64::from(MOST_SIDE)),
                0,
            ),
            (("Percent", "%"), Side::Percent, (0.1, 1000.0), 1),
        ];
        let size = size.map(|(names, side, limits, places)| {
            let change = move |view: &mut ViewerView, value, cx: &mut Context<_>| {
                view.type_size(side, value, cx);
            };
            NumberField::new(names, limits, places, change, window, cx)
        });
        Self {
            sliders,
            crop,
            size,
            marks: MarkFields::new(window, cx),
            scroll: ScrollHandle::new(),
            rows: FocusRows::default(),
        }
    }

    /// Shows what is so now.
    fn sync(&self, editing: &Editing, window: &mut Window, cx: &mut App) {
        let edit = editing.now();
        for (control, slider) in Control::ALL.into_iter().zip(&self.sliders) {
            let value = control.value(&edit);
            if (slider.read(cx).value().start() - value).abs() > 0.004 {
                slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
            }
        }
        self.marks.sync(editing, window, cx);
        let area = edit.geometry.area(editing.size());
        let numbers = [area.x, area.y, area.width, area.height];
        for (field, value) in self.crop.iter().zip(numbers) {
            field.sync(value.into(), editing.is_new, window, cx);
        }
        let (width, height) = edit.geometry.size(editing.size());
        let percent = f64::from(width) * 100.0 / f64::from(area.width);
        let percent = (percent * 10.0).round() / 10.0;
        let numbers = [width.into(), height.into(), percent];
        for (field, value) in self.size.iter().zip(numbers) {
            field.sync(value, editing.is_new, window, cx);
        }
    }

    fn is_typed_in(&self, window: &Window, cx: &App) -> bool {
        let mut fields = self.crop.iter().chain(&self.size);
        fields.any(|field| field.state.focus_handle(cx).is_focused(window))
            || self.marks.is_typed_in(window, cx)
    }
}

pub(super) fn row(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(u(6.0))
}

impl ViewerView {
    /// Whether what is typed is for a field.
    pub(in super::super) fn is_in_fields(&self, window: &Window, cx: &App) -> bool {
        let editing = self.editing.as_ref();
        let fields = editing.and_then(|editing| editing.fields.as_ref());
        fields.is_some_and(|fields| fields.is_typed_in(window, cx))
    }

    fn on_slider(
        &mut self,
        control: Control,
        event: &SliderEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let kind = control.title();
        match event {
            SliderEvent::Change(value) => {
                let value = value.start();
                self.set_control(control, value, kind, cx);
                // A drag is one step, however long it takes.
                let is_key = window.last_input_was_keyboard() && !wheel::is_turning(cx);
                if let Some(editing) = self.editing.as_mut().filter(|_| !is_key) {
                    editing.held = Some(kind);
                }
            }
            SliderEvent::Release(_) => self.end_step(),
        }
    }

    fn set_control(&mut self, control: Control, value: f32, kind: &str, cx: &mut Context<Self>) {
        if control == Control::Straighten {
            return self.straighten(value, kind, cx);
        }
        self.change(kind, cx, |edit, _| {
            let of_edit = match control {
                Control::Brightness => &mut edit.look.brightness,
                Control::Contrast => &mut edit.look.contrast,
                Control::Saturation | Control::Straighten => &mut edit.look.saturation,
            };
            *of_edit = value / 100.0;
        });
    }

    fn type_size(&mut self, side: Side, value: f64, cx: &mut Context<Self>) {
        let is_locked = self.editing.as_ref().is_some_and(|it| it.is_locked);
        self.change(&format!("size {side:?}"), cx, |edit, size| {
            let area = edit.geometry.area(size);
            let (across, down) = (f64::from(area.width), f64::from(area.height));
            let (width, height) = edit.geometry.size(size);
            let whole = |value: f64| value.round().max(1.0) as u32;
            let new = match side {
                Side::Width if is_locked => (whole(value), whole(value * down / across)),
                Side::Height if is_locked => (whole(value * across / down), whole(value)),
                Side::Width => (whole(value), height),
                Side::Height => (width, whole(value)),
                Side::Percent => (whole(across * value / 100.0), whole(down * value / 100.0)),
            };
            edit.geometry.set_size(new, size);
        });
    }

    /// Puts the controls beside the picture, or below it in a narrow window.
    pub(in super::super) fn beside(
        stage: AnyElement,
        panel: AnyElement,
        is_first: bool,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let room = window.viewport_size();
        let is_narrow = room.width < to_px(u(NARROW), window);
        let panel = div()
            .flex_none()
            .bg(tokens.window.opacity(1.0))
            .border_color(tokens.separator)
            .map(|this| match (is_narrow, is_first) {
                (true, _) => this.w_full().h(room.height * SHARE).border_t_1(),
                (false, true) => this.h_full().w(u(WIDTH)).border_r_1(),
                (false, false) => this.h_full().w(u(WIDTH)).border_l_1(),
            })
            .child(panel);
        let stage = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(stage);
        let both = div().flex_1().min_h_0().w_full().flex();
        let both = both.when(is_narrow, |this| this.flex_col());
        match is_first && !is_narrow {
            true => both.child(panel).child(stage),
            false => both.child(stage).child(panel),
        }
        .into_any_element()
    }

    /// What scrolls within the panel.
    pub(in super::super) fn scrolled(
        id: &'static str,
        label: &'static str,
        scroll: &ScrollHandle,
        content: impl IntoElement,
    ) -> AnyElement {
        let inner = div()
            .id(id)
            .role(Role::Group)
            .aria_label(label)
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .p(u(PANEL_INSET))
            .child(content);
        div()
            .relative()
            .size_full()
            .child(inner)
            .vertical_scrollbar(scroll)
            .into_any_element()
    }

    fn act_button(
        &self,
        id: &'static str,
        sign: &'static str,
        title: &'static str,
        act: Act,
        cx: &mut Context<Self>,
    ) -> Button {
        icon_button(id, sign, title, cx)
            .tooltip(hint(title, act, cx))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if !event.is_keyboard() {
                    // So that the keys go on working.
                    this.focus.focus(window, cx);
                }
                this.perform(act, window, cx);
            }))
    }

    pub(in super::super) fn render_edit_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // They are taken out, as drawing them needs the viewer.
        let fields = self.editing.as_mut()?.fields.take();
        let mut fields = fields.unwrap_or_else(|| Fields::new(window, cx));
        if let Some(editing) = &mut self.editing {
            fields.sync(editing, window, cx);
            editing.is_new = false;
            if std::mem::take(&mut editing.marking.wants_typing) {
                fields.marks.begin_typing(window, cx);
            }
        }
        let editing = self.editing.as_ref()?;
        let parts = match &editing.cropping {
            Some(cropping) => {
                let shape = cropping.shape;
                self.render_crop_controls(shape, &fields, window, cx)
            }
            None => self.render_controls(&fields, window, cx),
        };
        let scroll = fields.scroll.clone();
        let parts = fields.rows.wrap(parts, &scroll, window, cx);
        let parts = div().flex().flex_col().gap(u(8.0)).children(parts);
        let panel = Self::scrolled("edit-panel", "Changes", &scroll, parts);
        if let Some(editing) = &mut self.editing {
            editing.fields = Some(fields);
        }
        Some(panel)
    }

    fn render_turns(&self, cx: &mut Context<Self>) -> [Button; 3] {
        let flip = Act::Editor(EditAct::Flip);
        let all = [
            ("edit-turn-left", "rotate-ccw", "Turn left", Act::Turn(-1)),
            ("edit-turn-right", "rotate-cw", "Turn right", Act::Turn(1)),
            ("flip", "flip-horizontal-2", "Flip", flip),
        ];
        all.map(|(id, sign, title, act)| self.act_button(id, sign, title, act, cx))
    }

    fn render_slider(
        &self,
        control: Control,
        fields: &Fields,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slider = &fields.sliders[control as usize];
        let edit = self.edit().unwrap_or_default();
        let value = control.value(&edit);
        let (title, words) = (control.title(), control.words(value));
        let tokens = cx.tokens();
        let number = div()
            .id(SharedString::from(format!(
                "value-{}",
                title.to_lowercase()
            )))
            .role(Role::Status)
            .aria_label(words.clone())
            .test_support()
            .text_color(tokens.text_secondary)
            .child(words);
        let reset = (value != 0.0).then(|| {
            let id = SharedString::from(format!("reset-{}", title.to_lowercase()));
            let button = icon_button(
                id,
                "rotate-ccw",
                format!("Reset {}", title.to_lowercase()),
                cx,
            );
            button.on_click(cx.listener(move |this, _, window, cx| {
                // The button goes, and the keyboard must not go with it.
                this.focus.focus(window, cx);
                this.end_step();
                this.set_control(control, 0.0, "", cx);
            }))
        });
        let head = div()
            .w_full()
            .h(u(LINE))
            .flex()
            .items_center()
            .gap(u(4.0))
            .child(div().flex_1().child(title))
            .child(number)
            .children(reset);
        let step = f64::from(control.range().1);
        let slider = wheel_slider(
            slider,
            step,
            Slider::new(slider).accessibility_label(title),
            cx,
        );
        div()
            .w_full()
            .child(head)
            .child(div().px(u(6.0)).pb(u(4.0)).child(slider))
            .into_any_element()
    }

    fn render_crop_controls(
        &self,
        shape: Shape,
        fields: &Fields,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let shapes = Shape::ALL.into_iter().enumerate().map(|(at, own)| {
            let title = own.title();
            Button::new(("shape", at))
                .outline()
                .small()
                .title(title)
                .toggled(own == shape)
                .selected(own == shape)
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if !event.is_keyboard() {
                        this.focus.focus(window, cx);
                    }
                    this.set_shape(own, cx);
                }))
        });
        let shapes: Vec<_> = shapes.collect();
        let numbers = fields
            .crop
            .iter()
            .map(|field| field.render(false, window, cx));
        let numbers: Vec<_> = numbers.map(IntoElement::into_any_element).collect();
        let button = |id, title: &'static str, act: EditAct, key: Act| {
            Button::new(id)
                .small()
                .title(title)
                .tooltip(hint(title, key, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    // Both buttons go.
                    this.focus.focus(window, cx);
                    this.perform(Act::Editor(act), window, cx);
                }))
        };
        let apply = Act::Editor(EditAct::Apply);
        let done = row("crop-done")
            .child(button("cancel-crop", "Cancel", EditAct::Cancel, Act::Back).outline())
            .child(button("apply-crop", "Apply", EditAct::Apply, apply).primary());
        vec![
            heading("Crop", cx),
            row("shapes").children(shapes).into_any_element(),
            row("crop-numbers").children(numbers).into_any_element(),
            self.render_slider(Control::Straighten, fields, cx),
            row("turns")
                .children(self.render_turns(cx))
                .into_any_element(),
            done.into_any_element(),
        ]
    }

    fn render_controls(
        &self,
        fields: &Fields,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(editing) = &self.editing else {
            return Vec::new();
        };
        let crop = Act::Editor(EditAct::Crop);
        let tokens = cx.tokens();
        let crop = Button::new("begin-crop")
            .outline()
            .small()
            .icon(icon("crop", 14.0, tokens.text_secondary))
            .title("Crop")
            .tooltip(hint("Crop", crop, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                // The button goes.
                this.focus.focus(window, cx);
                this.perform(crop, window, cx);
            }));
        let first = row("cut").child(crop).children(self.render_turns(cx));
        let mut parts = vec![self.render_tools(cx), first.into_any_element()];
        parts.extend(self.render_mark_controls(fields, window, cx));
        parts.extend(self.render_things(fields, window, cx));
        parts.push(heading("Light and color", cx));
        for control in Control::LOOK {
            parts.push(self.render_slider(control, fields, cx));
        }
        if !editing.edit.look.is_none() {
            parts.push(self.render_compare(editing.is_comparing, cx));
        }
        parts.push(heading("Size", cx));
        parts.extend(self.render_size(editing, fields, window, cx));
        let advice = match editing.original {
            Some(_) => advice_for_version(&editing.source),
            None => Vec::new(),
        };
        if !advice.is_empty() {
            parts.push(heading("When you save", cx));
            parts.push(lines("edit-advice", &advice, cx));
        }
        parts
    }

    /// Shows the light and the colors of the original while it is pressed. With the keyboard it is on or off.
    fn render_compare(&self, is_on: bool, cx: &mut Context<Self>) -> AnyElement {
        let set = |is_on: bool| {
            cx.listener(move |this: &mut Self, event: &MouseDownEvent, _, cx| {
                if event.button == MouseButton::Left {
                    this.compare(is_on, cx);
                }
            })
        };
        div()
            .id("compare")
            .capture_any_mouse_down(set(true))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.compare(false, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.compare(false, cx)),
            )
            .child(
                Button::new("show-original")
                    .outline()
                    .small()
                    .title("Show original")
                    .tooltip("Shows the light and the colors of the original while you hold it")
                    .toggled(is_on)
                    .selected(is_on)
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.compare(event.is_keyboard() && !is_on, cx);
                    })),
            )
            .into_any_element()
    }

    fn compare(&mut self, is_on: bool, cx: &mut Context<Self>) {
        if let Some(editing) = &mut self.editing
            && editing.is_comparing != is_on
        {
            editing.is_comparing = is_on;
            cx.notify();
        }
    }

    fn render_size(
        &self,
        editing: &Editing,
        fields: &Fields,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let geometry = editing.now().geometry;
        let area = geometry.area(editing.size());
        let (width, height) = geometry.size(editing.size());
        let is_locked = editing.is_locked;
        let (sign, title) = match is_locked {
            true => ("lock", "Change width and height alone"),
            false => ("lock-open", "Change width and height together"),
        };
        let lock = icon_button("lock-size", sign, title, cx)
            .toggled(is_locked)
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(editing) = &mut this.editing {
                    editing.is_locked = !editing.is_locked;
                    cx.notify();
                }
            }));
        let reset = geometry.size.is_some().then(|| {
            icon_button("reset-size", "rotate-ccw", "Reset size", cx).on_click(cx.listener(
                |this, _, window, cx| {
                    // The button goes, and the keyboard must not go with it.
                    this.focus.focus(window, cx);
                    this.change("", cx, |edit, _| edit.geometry.size = None);
                    if let Some(editing) = &mut this.editing {
                        (editing.is_new, editing.is_locked) = (true, true);
                    }
                },
            ))
        });
        let [across, down, percent] = &fields.size;
        let mut parts = vec![
            row("size")
                .child(across.render(false, window, cx))
                .child(down.render(false, window, cx))
                .child(lock)
                .into_any_element(),
            row("size-percent")
                .child(percent.render(false, window, cx))
                .children(reset)
                .into_any_element(),
        ];
        if width > area.width || height > area.height {
            let words = "Larger than the original. It won't get sharper.".to_owned();
            parts.push(lines("size-advice", &[words], cx));
        }
        parts
    }

    // The title

    /// The way back, and what is edited.
    pub(in super::super) fn render_edit_name(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tokens = cx.tokens();
        let (name, size, has_file) = match (&self.editing, self.clip_title(cx)) {
            (Some(editing), _) => {
                let name = self.edited_name();
                let name = match editing.base {
                    Some(number) => format!("{name}, from v{number}"),
                    None => name,
                };
                (name, editing.size_words(), editing.original.is_some())
            }
            (None, Some((name, length))) => (name, length, true),
            (None, None) => return None,
        };
        let back = Button::new("stop-editing")
            .ghost()
            .small()
            .icon(icon("chevron-left", 14.0, tokens.text_secondary))
            .title("Back")
            .tooltip(match has_file {
                true => "Back to the file. What is not saved is kept",
                false => "Back to the picture. Your changes are kept until you close the window",
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.focus.focus(window, cx);
                this.perform(Act::StopEditing, window, cx);
            }));
        let back = div()
            .flex_none()
            // The bar moves the window.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(back);
        let size = div()
            .id("edited-size")
            .role(Role::Status)
            .aria_label(size.clone())
            .test_support()
            .flex_none()
            .text_color(tokens.text_secondary)
            .child(size);
        let name = div()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(name);
        let title = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .child(back)
            .child(name)
            .child(size);
        Some(title.into_any_element())
    }

    /// The buttons for one step back or forth, and for saving.
    pub(in super::super) fn render_edit_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.is_editing() {
            return Vec::new();
        }
        let clip = self.clip.as_ref().filter(|_| self.clip_editing.is_some());
        let (can_undo, can_redo) = match clip {
            Some(clip) => clip.player.read(cx).can_undo(),
            None => self.can_step(),
        };
        let (undo, redo) = (Act::Editor(EditAct::Undo), Act::Editor(EditAct::Redo));
        let step = |id, sign, title, act, can: bool, cx: &mut Context<Self>| {
            // The color of the icon is set, so the Kit does not dim it.
            let color = cx.tokens().text_secondary;
            let color = color.opacity(if can { 1.0 } else { DISABLED });
            let button = self.act_button(id, sign, title, act, cx);
            button.icon(icon(sign, 14.0, color)).disabled(!can)
        };
        let undo = step("undo", "undo-2", "Undo", undo, can_undo, cx);
        let redo = step("redo", "redo-2", "Redo", redo, can_redo, cx);
        let offers = self.save_offers();
        let main = offers.into_iter().find(|it| it.act == SaveAct::Version);
        let (id, act, title, why_not) = match main {
            Some(main) => {
                let act = Act::Editor(EditAct::Save(SaveAct::Version));
                ("save-version", act, main.title, main.why_not)
            }
            // A picture of the clipboard history goes back to the clipboard.
            None => ("copy-edited", Act::Copy, "Copy".to_owned(), None),
        };
        let is_saving = self.editing.as_ref().is_some_and(|it| it.is_saving);
        let goes_on = self.clip_saving_words();
        let stop = goes_on.is_some().then(|| {
            let stop = Act::Editor(EditAct::StopSaving);
            Button::new("stop-saving")
                .ghost()
                .small()
                .title("Cancel")
                .tooltip("Stops saving. Your changes stay")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.perform(stop, window, cx);
                }))
        });
        let title = match (goes_on, is_saving) {
            (Some(words), _) => words,
            (None, true) => "Saving\u{2026}".to_owned(),
            (None, false) => title,
        };
        let is_off = why_not.is_some();
        let about = why_not.unwrap_or_else(|| match act {
            Act::Copy => hint("Copies the picture as it is now", act, cx),
            act => hint("Keeps the original as it is", act, cx),
        });
        let save = Button::new(id)
            .primary()
            .small()
            .title(title)
            .disabled(is_off)
            .tooltip(about)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if !event.is_keyboard() {
                    this.focus.focus(window, cx);
                }
                this.perform(act, window, cx);
            }));
        let view = cx.entity();
        let more = Button::new("save-menu")
            .outline()
            .small()
            .icon(icon("chevron-down", 14.0, cx.tokens().text_secondary))
            .tooltip("Other ways to save")
            .accessibility_label("Other ways to save")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let offers = view.read(cx).save_group();
                offers.into_iter().fold(menu, |menu, offer| {
                    let (act, is_off) = (offer.act, offer.why_not.is_some());
                    let key = offer.key.and_then(|key| key.shown(cx));
                    let item = keyed_item(offer.title, key).disabled(is_off);
                    menu.item(does(&view, item, move |view, window, cx| {
                        view.perform(act, window, cx);
                    }))
                })
            });
        let stop = stop.map(IntoElement::into_any_element);
        [undo.into_any_element(), redo.into_any_element()]
            .into_iter()
            .chain(stop)
            .chain([save.into_any_element(), more.into_any_element()])
            .collect()
    }
}

pub(super) fn heading(title: &'static str, cx: &App) -> AnyElement {
    div()
        .pt(u(4.0))
        .text_size(u(text::SMALL))
        .text_color(cx.tokens().text_secondary)
        .child(title)
        .into_any_element()
}
