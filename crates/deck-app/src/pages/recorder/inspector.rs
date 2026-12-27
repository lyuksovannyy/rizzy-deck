//! What can be said about the selected source, or about the scene when nothing is selected.

use super::RecorderPage;
use super::geometry::{Rect, fitted};
use super::sources::describe;
use super::studio::TIGHT_BELOW;
use super::text::item_name;
use super::widgets::{Titled as _, choice, control_size, hint, toggle_button};
use crate::services::Media;
use crate::shell::page_width;
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::{DISABLED, ROW_INSET, Segmented, number, percent};
use deck_core::color::Rgb;
use deck_recorder::{CanvasSize, FitMode, FrameRate, ItemId, Rotation, SceneItem, SourceSpec};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{
    Input, InputEvent, InputState, NumberInput, Textarea, TextareaState,
};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

/// The width of the names in front of the fields, in design pixels.
const LABEL: f32 = 72.0;
/// The same in the second column.
const SECOND_LABEL: f32 = 56.0;
/// The first of two columns.
const COLUMN: f32 = 256.0;
/// From here on the fields are in two columns.
const TWO_COLUMNS: f32 = 580.0;
/// From here on four numbers stand side by side in one.
const FOUR_FIELDS: f32 = 484.0;
/// The height of a line: that of a switch with several choices, the highest there is.
const LINE: f32 = 28.0;

type Get = fn(&SceneItem) -> f32;
type Set = fn(&mut SceneItem, f32);

/// A number of the selected item.
struct NumberField {
    label: &'static str,
    /// Stands in the field.
    letter: &'static str,
    state: Entity<InputState>,
    /// What the field was made to show last.
    shown: Rc<Cell<f32>>,
    get: Get,
}

impl NumberField {
    fn new(
        label: &'static str,
        letter: &'static str,
        (min, max): (f64, f64),
        get: Get,
        set: Set,
        window: &mut Window,
        cx: &mut Context<RecorderPage>,
    ) -> Self {
        let state = cx.new(|cx| InputState::new(window, cx).min(min).max(max).step(1.0));
        let shown = Rc::new(Cell::new(f32::NAN));
        let last = shown.clone();
        cx.subscribe(&state, move |page, state, event, cx| match event {
            InputEvent::Change => {
                let typed = state.read(cx).value().trim().parse::<f64>();
                if let Ok(value) = typed
                    && (min..=max).contains(&value)
                    && value as f32 != last.get()
                {
                    last.set(value as f32);
                    page.edit_selected(|item| set(item, value as f32), cx);
                }
            }
            // Puts a number in place of what is none.
            InputEvent::Blur | InputEvent::PressEnter { .. } => {
                last.set(f32::NAN);
                cx.notify();
            }
            InputEvent::Focus => {}
        })
        .detach();
        Self {
            label,
            letter,
            state,
            shown,
            get,
        }
    }

    /// Shows the value of the item, but not over what is being typed about the same item.
    fn sync(&self, item: &SceneItem, is_new: bool, window: &mut Window, cx: &mut App) {
        let value = (self.get)(item);
        if value == self.shown.get() {
            return;
        }
        let is_typing = self.state.focus_handle(cx).is_focused(window);
        if is_typing && !is_new && !self.shown.get().is_nan() {
            return;
        }
        self.shown.set(value);
        let text = number((f64::from(value) * 10.0).round() / 10.0);
        if self.state.read(cx).value() != text.as_str() {
            // The field reports it as a change, which is no news then.
            self.state
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    fn render(&self, is_locked: bool, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let color = cx.tokens().text_tertiary;
        div().w(u(84.0)).flex_none().child(
            NumberInput::new(&self.state)
                .stepper(false)
                .with_size(control_size(window))
                .disabled(is_locked)
                .accessibility_label(self.label)
                .text_size(u(text::BODY))
                .when(!self.letter.is_empty(), |this| {
                    this.prefix(div().text_color(color).child(self.letter))
                }),
        )
    }
}

/// The widgets that keep a state of their own.
pub struct Inspector {
    /// Whose values they show.
    item: Option<ItemId>,
    name: Entity<InputState>,
    words: Entity<TextareaState>,
    place: [NumberField; 2],
    size: [NumberField; 2],
    crop: [NumberField; 4],
    radius: NumberField,
    text_size: NumberField,
    opacity: Entity<SliderState>,
    color: Entity<ColorPickerState>,
    background: Entity<ColorPickerState>,
}

impl Inspector {
    pub fn new(window: &mut Window, cx: &mut Context<RecorderPage>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe(&name, |page, field, event, cx| {
            if matches!(event, InputEvent::Change) {
                let typed = field.read(cx).value().trim().to_owned();
                if page
                    .selected_item()
                    .is_some_and(|item| item.name != typed && item_name(item) != typed)
                {
                    page.edit_selected(|item| item.name = typed, cx);
                }
            }
        })
        .detach();
        let words = cx.new(|cx| TextareaState::new(window, cx));
        cx.subscribe(&words, |page, field, event, cx| {
            if matches!(event, InputEvent::Change) {
                let typed = field.read(cx).value().to_string();
                page.edit_text(move |text| text.text = typed, cx);
            }
        })
        .detach();
        let opacity = cx.new(|_| SliderState::new().min(0.0).max(100.0).step(1.0));
        cx.subscribe(&opacity, |page, _, event, cx| {
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            let value = value.start() / 100.0;
            if page
                .selected_item()
                .is_some_and(|item| (item.opacity - value).abs() > 1e-4)
            {
                page.edit_selected(|item| item.opacity = value, cx);
            }
        })
        .detach();
        let color = cx.new(|cx| ColorPickerState::new(window, cx));
        cx.subscribe(&color, |page, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                page.set_color(theme::to_rgb(*color), cx);
            }
        })
        .detach();
        let background = cx.new(|cx| ColorPickerState::new(window, cx));
        cx.subscribe(&background, |page, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                let color = theme::to_rgb(*color);
                if page.scene().is_some_and(|scene| scene.background != color) {
                    page.edit_scene(|scene| scene.background = color, cx);
                }
            }
        })
        .detach();

        const ANYWHERE: (f64, f64) = (-16_384.0, 16_384.0);
        const SIDE: (f64, f64) = (1.0, 16_384.0);
        const PERCENT: (f64, f64) = (0.0, 98.0);
        let mut field = |label, letter, range, get: Get, set: Set| {
            NumberField::new(label, letter, range, get, set, window, cx)
        };
        // The two crops of a direction leave at least a fiftieth.
        fn rest(other: f32, wanted: f32) -> f32 {
            (wanted / 100.0).clamp(0.0, (0.98 - other).max(0.0))
        }
        Self {
            item: None,
            place: [
                field(
                    "Left edge",
                    "X",
                    ANYWHERE,
                    |item| item.position.x,
                    |item, value| item.position.x = value,
                ),
                field(
                    "Top edge",
                    "Y",
                    ANYWHERE,
                    |item| item.position.y,
                    |item, value| item.position.y = value,
                ),
            ],
            size: [
                field(
                    "Width",
                    "W",
                    SIDE,
                    |item| item.size.width,
                    |item, value| item.size.width = value,
                ),
                field(
                    "Height",
                    "H",
                    SIDE,
                    |item| item.size.height,
                    |item, value| item.size.height = value,
                ),
            ],
            crop: [
                field(
                    "Percent cut off at the left",
                    "L",
                    PERCENT,
                    |item| item.crop.left * 100.0,
                    |item, value| item.crop.left = rest(item.crop.right, value),
                ),
                field(
                    "Percent cut off at the top",
                    "T",
                    PERCENT,
                    |item| item.crop.top * 100.0,
                    |item, value| item.crop.top = rest(item.crop.bottom, value),
                ),
                field(
                    "Percent cut off at the right",
                    "R",
                    PERCENT,
                    |item| item.crop.right * 100.0,
                    |item, value| item.crop.right = rest(item.crop.left, value),
                ),
                field(
                    "Percent cut off at the bottom",
                    "B",
                    PERCENT,
                    |item| item.crop.bottom * 100.0,
                    |item, value| item.crop.bottom = rest(item.crop.top, value),
                ),
            ],
            radius: field(
                "Corner radius",
                "",
                (0.0, 4096.0),
                |item| item.corner_radius,
                |item, value| item.corner_radius = value,
            ),
            text_size: field(
                "Font size",
                "",
                (4.0, 1000.0),
                |item| match &item.source {
                    SourceSpec::Text(text) => text.size as f32,
                    _ => 0.0,
                },
                |item, value| {
                    if let SourceSpec::Text(text) = &mut item.source {
                        text.size = value as u32;
                    }
                },
            ),
            name,
            words,
            opacity,
            color,
            background,
        }
    }

    /// Makes the widgets show an item.
    fn sync(&mut self, item: &SceneItem, window: &mut Window, cx: &mut App) {
        let is_new = self.item.as_ref() != Some(&item.id);
        self.item = Some(item.id.clone());
        let fields = (self.place.iter())
            .chain(&self.size)
            .chain(&self.crop)
            .chain([&self.radius, &self.text_size]);
        for field in fields {
            field.sync(item, is_new, window, cx);
        }
        let is_typing = |handle: FocusHandle| handle.is_focused(window) && !is_new;
        let name = item_name(item);
        if !is_typing(self.name.focus_handle(cx)) && self.name.read(cx).value() != name.as_str() {
            self.name
                .update(cx, |field, cx| field.set_value(name, window, cx));
        }
        if let SourceSpec::Text(source) = &item.source {
            let is_typing = self.words.focus_handle(cx).is_focused(window) && !is_new;
            if !is_typing && self.words.read(cx).value() != source.text.as_str() {
                let words = source.text.clone();
                self.words
                    .update(cx, |field, cx| field.set_value(words, window, cx));
            }
        }
        let opacity = (item.opacity * 100.0).round();
        if (self.opacity.read(cx).value().start() - opacity).abs() > 0.5 {
            self.opacity
                .update(cx, |slider, cx| slider.set_value(opacity, window, cx));
        }
        if let Some(color) = color_of(&item.source) {
            show_color(&self.color, color, window, cx);
        }
    }
}

/// The frame rates to choose from, and the one that is set even if it is another.
pub fn rate_options(set: FrameRate) -> Vec<(FrameRate, SharedString)> {
    let mut rates: Vec<(FrameRate, SharedString)> = [24, 25, 30, 50, 60, 120]
        .map(|rate| (FrameRate::whole(rate), format!("{rate} fps").into()))
        .into();
    if !rates.iter().any(|(rate, _)| *rate == set) {
        rates.push((set, format!("{} fps", number(set.as_f64())).into()));
    }
    rates
}

fn color_of(source: &SourceSpec) -> Option<Rgb> {
    match source {
        SourceSpec::Color { color } => Some(*color),
        SourceSpec::Text(text) => Some(text.color),
        _ => None,
    }
}

fn show_color(picker: &Entity<ColorPickerState>, color: Rgb, window: &mut Window, cx: &mut App) {
    if picker.read(cx).value().map(theme::to_rgb) != Some(color) {
        picker.update(cx, |picker, cx| {
            picker.set_value(theme::color(color), window, cx);
        });
    }
}

impl RecorderPage {
    fn edit_text(
        &mut self,
        change: impl FnOnce(&mut deck_recorder::TextSource),
        cx: &mut Context<Self>,
    ) {
        let Some(SourceSpec::Text(old)) = self.selected_item().map(|item| &item.source) else {
            return;
        };
        let mut new = old.clone();
        change(&mut new);
        if new != *old {
            self.edit_selected(|item| item.source = SourceSpec::Text(new), cx);
        }
    }

    fn set_color(&mut self, new: Rgb, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        // The picker also reports the color it was given.
        if color_of(&item.source).is_none_or(|old| old == new) {
            return;
        }
        self.edit_selected(
            |item| match &mut item.source {
                SourceSpec::Color { color } => *color = new,
                SourceSpec::Text(text) => text.color = new,
                _ => {}
            },
            cx,
        );
    }

    /// The fields of the selected source or of the scene, row by row.
    pub(super) fn render_inspector(
        &mut self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(item) = self.selected_item().cloned() else {
            self.inspector.item = None;
            return self.render_scene_fields(window, cx);
        };
        self.inspector.sync(&item, window, cx);
        let tokens = cx.tokens().clone();
        let is_locked = item.locked;
        let size = self.statuses.get(&item.id).and_then(|status| status.size);
        let is_wide = width >= TWO_COLUMNS;
        let fields = &self.inspector;
        let number = |field: &NumberField| field.render(is_locked, window, cx).into_any_element();
        let mut name = vec![
            div()
                .w(u(176.0))
                .child(
                    Input::new(&fields.name)
                        .id("item-name")
                        .aria_label("Name of the source")
                        .small()
                        .text_size(u(text::BODY)),
                )
                .into_any_element(),
            div()
                .text_size(u(text::SMALL))
                .text_color(tokens.text_secondary)
                .child(describe(&item, size))
                .into_any_element(),
        ];
        let center = Button::new("center")
            .outline()
            .small()
            .title("Center")
            .disabled(is_locked)
            .on_click(cx.listener(|this, _, _, cx| this.center_item(cx)))
            .into_any_element();
        let fill = Button::new("fill")
            .outline()
            .small()
            .title("Fill canvas")
            .disabled(is_locked)
            .on_click(cx.listener(|this, _, _, cx| this.fill_canvas(cx)))
            .into_any_element();
        let fit_in = Button::new("fit-canvas")
            .outline()
            .small()
            .title("Fit")
            .tooltip("As large as it fits on the canvas, in its own shape")
            .disabled(is_locked)
            .on_click(cx.listener(|this, _, _, cx| this.fit_canvas(cx)))
            .into_any_element();
        let mut place: Vec<AnyElement> = fields.place.iter().map(number).collect();
        let mut size: Vec<AnyElement> = fields.size.iter().map(number).collect();
        if is_wide {
            name.extend([center, fit_in, fill]);
        } else {
            place.push(center);
            size.extend([fit_in, fill]);
        }
        let is_cropping = self.stage.read(cx).cropping;
        let is_cropped = item.crop != deck_recorder::Crop::default();
        let mut crop: Vec<AnyElement> = fields.crop.iter().map(number).collect();
        let crop_mode = toggle_button(
            "crop-mode",
            "crop",
            if is_cropping {
                "Handles crop. Click to resize with them"
            } else {
                "Crop with the handles on the canvas (or hold Alt)"
            },
            (is_cropping, !is_locked),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.stage.update(cx, |stage, cx| {
                stage.cropping = !stage.cropping;
                cx.notify();
            });
            cx.notify();
        }));
        // Two and two, where the fourth would be alone in a second line.
        let mut crop_rest = Vec::new();
        if width < FOUR_FIELDS {
            let [left, top, right, bottom]: [_; 4] = std::array::from_fn(|_| crop.remove(0));
            crop.extend([left, right]);
            crop_rest.extend([top, bottom]);
        }
        let end = match crop_rest.is_empty() {
            true => &mut crop,
            false => &mut crop_rest,
        };
        end.push(crop_mode.into_any_element());
        if is_cropped {
            let reset = Button::new("reset-crop")
                .ghost()
                .small()
                .title("Reset")
                .disabled(is_locked)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.edit_selected(|item| item.crop = Default::default(), cx);
                }));
            end.push(reset.into_any_element());
        }
        const FITS: [FitMode; 3] = [FitMode::Contain, FitMode::Cover, FitMode::Stretch];
        const TURNS: [Rotation; 4] = [
            Rotation::None,
            Rotation::Quarter,
            Rotation::Half,
            Rotation::ThreeQuarters,
        ];
        let page = cx.entity();
        let fit = Segmented::new(
            "fit",
            "How the picture fills its box",
            vec!["Fit".into(), "Fill".into(), "Stretch".into()],
            FITS.iter().position(|fit| *fit == item.fit),
        )
        .disabled(is_locked)
        .on_change({
            let page = page.clone();
            move |index, _, cx| {
                page.update(cx, |page, cx| {
                    page.edit_selected(|item| item.fit = FITS[index], cx);
                });
            }
        });
        let rotation = Segmented::new(
            "rotation",
            "Rotation in degrees",
            ["0\u{b0}", "90\u{b0}", "180\u{b0}", "270\u{b0}"]
                .map(Into::into)
                .into(),
            TURNS.iter().position(|turn| *turn == item.rotation),
        )
        .disabled(is_locked)
        .on_change(move |index, _, cx| {
            page.update(cx, |page, cx| {
                page.edit_selected(|item| item.rotation = TURNS[index], cx);
            });
        });
        let across = toggle_button(
            "flip-across",
            "flip-horizontal-2",
            "Mirror left to right",
            (item.flip.horizontal, !is_locked),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.edit_selected(|item| item.flip.horizontal = !item.flip.horizontal, cx);
        }));
        let down = toggle_button(
            "flip-down",
            "flip-vertical-2",
            "Mirror top to bottom",
            (item.flip.vertical, !is_locked),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.edit_selected(|item| item.flip.vertical = !item.flip.vertical, cx);
        }));
        let mirror = [across.into_any_element(), down.into_any_element()];
        let opacity = [
            div()
                .w(u(if is_wide { 116.0 } else { 152.0 }))
                .when(is_locked, |this| this.opacity(DISABLED))
                .child(crate::ui::wheel_slider(
                    &fields.opacity,
                    (!is_locked).then_some(1.0),
                    Slider::new(&fields.opacity)
                        .disabled(is_locked)
                        .accessibility_label("Opacity"),
                    cx,
                ))
                .into_any_element(),
            // As wide as "100 %", so that nothing moves with the number.
            div()
                .ml(u(8.0))
                .w(u(44.0))
                .flex_none()
                .whitespace_nowrap()
                .text_right()
                .text_color(tokens.text_secondary)
                .child(percent(item.opacity.into()))
                .into_any_element(),
        ];
        let corners = [number(&fields.radius)];

        let mut rows = vec![row("Name", cx, name)];
        rows.extend(self.render_source_fields(&item, window, cx));
        // An area of one color looks the same however it is turned.
        let has_picture = !matches!(item.source, SourceSpec::Color { .. });
        if is_wide {
            rows.push(pair(("Position", place), ("Size", size), None, cx));
            rows.push(row("Crop %", cx, crop));
            if has_picture {
                let (fit, rotation) = (fit.into_any_element(), rotation.into_any_element());
                rows.push(pair(
                    ("Picture", vec![fit]),
                    ("Rotation", vec![rotation]),
                    None,
                    cx,
                ));
            }
            let mirror = has_picture.then(|| ("Mirror", mirror.into()));
            let (opacity, corners) = (opacity.into(), corners.into());
            rows.push(pair(("Opacity", opacity), ("Corners", corners), mirror, cx));
        } else {
            rows.push(row("Position", cx, place));
            rows.push(row("Size", cx, size));
            rows.push(row("Crop %", cx, crop));
            if !crop_rest.is_empty() {
                rows.push(row("", cx, crop_rest));
            }
            if has_picture {
                rows.push(row("Picture", cx, [fit.into_any_element()]));
                rows.push(row("Rotation", cx, [rotation.into_any_element()]));
                rows.push(row("Mirror", cx, mirror));
            }
            rows.push(row("Opacity", cx, opacity));
            rows.push(row("Corners", cx, corners));
        }
        rows
    }

    /// The fields that only some kinds of sources have.
    fn render_source_fields(
        &self,
        item: &SceneItem,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let fields = &self.inspector;
        let mut rows = Vec::new();
        match &item.source {
            SourceSpec::Text(source) => {
                rows.push(row(
                    "Text",
                    cx,
                    [div()
                        .flex_1()
                        .min_w(u(176.0))
                        .child(
                            Textarea::new(&fields.words)
                                .aria_label("Text to show")
                                .h(u(60.0))
                                .text_size(u(text::BODY)),
                        )
                        .into_any_element()],
                ));
                let (bold, italic) = (source.bold, source.italic);
                rows.push(row(
                    "Font",
                    cx,
                    [
                        fields
                            .text_size
                            .render(false, window, cx)
                            .into_any_element(),
                        toggle_button("bold", "bold", "Bold", (bold, true), cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.edit_text(|text| text.bold = !text.bold, cx);
                            }))
                            .into_any_element(),
                        toggle_button("italic", "italic", "Italic", (italic, true), cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.edit_text(|text| text.italic = !text.italic, cx);
                            }))
                            .into_any_element(),
                        swatch(&fields.color, Some(source.color), "Color of the text", cx),
                    ],
                ));
            }
            SourceSpec::Color { .. } => {
                rows.push(row(
                    "Color",
                    cx,
                    [swatch(&fields.color, color_of(&item.source), "Color", cx)],
                ));
            }
            SourceSpec::Image { path } => {
                rows.push(row(
                    "File",
                    cx,
                    [
                        div()
                            .max_w(u(260.0))
                            .truncate()
                            .text_color(cx.tokens().text_secondary)
                            .child(path.display().to_string())
                            .into_any_element(),
                        Button::new("replace-image")
                            .outline()
                            .small()
                            .title("Replace\u{2026}")
                            .on_click(cx.listener(|this, _, _, cx| this.replace_image(cx)))
                            .into_any_element(),
                    ],
                ));
            }
            source @ (SourceSpec::Display { id }
            | SourceSpec::Window { id, .. }
            | SourceSpec::Camera { id })
                if Media::is_picker(id) || self.is_unchosen(item) =>
            {
                let offer = self.offer_of(item);
                // A new one has nothing else yet.
                let is_new = offer.as_ref().is_some_and(|offer| !offer.is_not_shared());
                let is_waiting = offer.as_ref().is_some_and(|offer| offer.is_waiting);
                let mut buttons = Vec::new();
                if let Some(offer) = &offer {
                    let id = item.id.clone();
                    let ask = Button::new("ask-again")
                        .outline()
                        .small()
                        .title(offer.button.clone())
                        .accessibility_label(offer.label.clone())
                        .disabled(offer.is_waiting)
                        .on_click(cx.listener(move |this, _, _, cx| this.choose(&id, cx)));
                    buttons.push(ask.into_any_element());
                }
                if !is_new && Media::is_picker(id) {
                    let another = Button::new("choose-again")
                        .outline()
                        .small()
                        .title(match source {
                            SourceSpec::Window { .. } => "Choose another window\u{2026}",
                            _ => "Choose another screen\u{2026}",
                        })
                        .disabled(is_waiting)
                        .on_click(cx.listener(|this, _, _, cx| this.choose_again(cx)));
                    buttons.push(another.into_any_element());
                }
                rows.push(row("Shows", cx, buttons));
                if let Some(offer) = offer.filter(super::sharing::Offer::is_not_shared) {
                    rows.push(hint(offer.reason, cx));
                }
            }
            _ => {}
        }
        rows
    }

    /// The canvas itself, when nothing on it is selected.
    fn render_scene_fields(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(scene) = self.scene() else {
            return Vec::new();
        };
        let (canvas, fps, background) = (scene.canvas, scene.fps, scene.background);
        show_color(&self.inspector.background, background, window, cx);
        let mut sizes: Vec<(CanvasSize, SharedString)> = [
            (1280, 720, "720p"),
            (1920, 1080, "1080p"),
            (2560, 1440, "1440p"),
            (3840, 2160, "4K"),
            (1080, 1920, "Upright 1080p"),
            (1080, 1080, "Square"),
        ]
        .map(|(width, height, name)| {
            let title = format!("{name}, {width} \u{d7} {height}");
            (CanvasSize::new(width, height), title.into())
        })
        .into();
        if !sizes.iter().any(|(size, _)| *size == canvas) {
            let title = format!("{} \u{d7} {}", canvas.width, canvas.height);
            sizes.push((canvas, title.into()));
        }
        let canvas = choice(
            "canvas-size",
            "Size of the canvas",
            sizes,
            &canvas,
            |page, size, cx| page.resize_canvas(size, cx),
            cx,
        );
        let fps = choice(
            "canvas-fps",
            "Frame rate",
            rate_options(fps),
            &fps,
            |page, rate, cx| page.edit_scene(|scene| scene.fps = rate, cx),
            cx,
        );
        let swatch = swatch(
            &self.inspector.background,
            Some(background),
            "Color behind the sources",
            cx,
        );
        let mut rows = vec![
            row("Canvas", cx, [canvas, fps]),
            row("Backdrop", cx, [swatch]),
        ];
        // There is no room for it beside the scenes then.
        if page_width(window) < TIGHT_BELOW {
            rows.push(row("Transition", cx, [self.render_transition(cx)]));
        }
        rows
    }

    /// Changes the size of the canvas and everything on it with it.
    fn resize_canvas(&mut self, size: CanvasSize, cx: &mut Context<Self>) {
        self.edit_scene(
            |scene| {
                let across = size.width as f32 / scene.canvas.width as f32;
                let down = size.height as f32 / scene.canvas.height as f32;
                for item in &mut scene.items {
                    let rect = Rect::of(item);
                    Rect::new(
                        (rect.x * across).round(),
                        (rect.y * down).round(),
                        (rect.width * across).round().max(1.0),
                        (rect.height * down).round().max(1.0),
                    )
                    .write_to(item);
                }
                scene.canvas = size;
            },
            cx,
        );
    }

    fn center_item(&mut self, cx: &mut Context<Self>) {
        let Some(canvas) = self.scene().map(|scene| scene.canvas) else {
            return;
        };
        self.edit_selected(
            |item| {
                item.position.x = ((canvas.width as f32 - item.size.width) / 2.0).round();
                item.position.y = ((canvas.height as f32 - item.size.height) / 2.0).round();
            },
            cx,
        );
    }

    fn fit_canvas(&mut self, cx: &mut Context<Self>) {
        let Some(canvas) = self.scene().map(|scene| scene.canvas) else {
            return;
        };
        self.edit_selected(
            |item| {
                let area = (canvas.width as f32, canvas.height as f32);
                fitted(area, (item.size.width, item.size.height), 0.0).write_to(item);
            },
            cx,
        );
    }

    fn fill_canvas(&mut self, cx: &mut Context<Self>) {
        let Some(canvas) = self.scene().map(|scene| scene.canvas) else {
            return;
        };
        self.edit_selected(
            |item| {
                Rect::new(0.0, 0.0, canvas.width as f32, canvas.height as f32).write_to(item);
            },
            cx,
        );
    }

    fn replace_image(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.edit_item(&id, |item| item.source = SourceSpec::Image { path }, cx);
                    }
                }
                Ok(Err(error)) => {
                    let notify = &this.services.notify;
                    notify.error("The file dialog could not be opened", error);
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }
}

/// A name and what belongs to it, which goes on in the next line where there is no room.
fn group(
    label: &'static str,
    width: f32,
    controls: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Div {
    div()
        .flex()
        .items_start()
        .gap(u(8.0))
        .child(
            div()
                .w(u(width))
                .h(u(LINE))
                .flex_none()
                .flex()
                .items_center()
                .text_color(cx.tokens().text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .gap(u(4.0))
                .children(controls.into_iter().map(|control| {
                    // Also in the first of several lines the name is beside its middle.
                    div()
                        .min_h(u(LINE))
                        .min_w_0()
                        .flex()
                        .items_center()
                        .child(control)
                })),
        )
}

fn row(
    label: &'static str,
    cx: &App,
    controls: impl IntoIterator<Item = AnyElement>,
) -> AnyElement {
    group(label, LABEL, controls, cx)
        .w_full()
        .px(u(ROW_INSET))
        .py(u(2.0))
        .into_any_element()
}

type Part = (&'static str, Vec<AnyElement>);

/// Two or three names in one row.
fn pair(first: Part, second: Part, third: Option<Part>, cx: &App) -> AnyElement {
    div()
        .w_full()
        .flex()
        .gap(u(20.0))
        .px(u(ROW_INSET))
        .py(u(2.0))
        .child(group(first.0, LABEL, first.1, cx).w(u(COLUMN)).flex_none())
        .child(group(second.0, SECOND_LABEL, second.1, cx).flex_none())
        .children(third.map(|(name, controls)| group(name, 40.0, controls, cx).flex_none()))
        .into_any_element()
}

/// A color with its value, as nobody can tell a dark one from the window behind it.
fn swatch(
    picker: &Entity<ColorPickerState>,
    color: Option<Rgb>,
    label: &'static str,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let value = color.map(|color| color.to_string()).unwrap_or_default();
    div()
        .flex()
        .items_center()
        .gap(u(8.0))
        .child(
            div()
                .rounded(px(radius::SMALL + 1.0))
                .border_1()
                .border_color(tokens.outline)
                .hover(|style| style.border_color(tokens.text_secondary))
                .child(
                    ColorPicker::new(picker)
                        .small()
                        .accessibility_label(format!("{label}: {value}")),
                ),
        )
        .child(div().text_color(tokens.text_secondary).child(value))
        .into_any_element()
}
