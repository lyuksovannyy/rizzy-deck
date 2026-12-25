//! What can be said about the selected source, or about the scene when nothing is selected.

use super::RecorderPage;
use super::geometry::Rect;
use super::sources::describe;
use super::studio::TIGHT_BELOW;
use super::text::item_name;
use super::widgets::{Titled as _, choice, control_size, icon_button};
use crate::services::Media;
use crate::theme::{self, ActiveTokens as _, text, u};
use crate::ui::{DISABLED, ROW_INSET, Segmented, number};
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

    /// The fields below the canvas.
    pub(super) fn render_inspector(
        &mut self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(item) = self.selected_item().cloned() else {
            self.inspector.item = None;
            return self.render_scene_fields(width, window, cx);
        };
        self.inspector.sync(&item, window, cx);
        let tokens = cx.tokens().clone();
        let is_locked = item.locked;
        let size = self.statuses.get(&item.id).and_then(|status| status.size);
        let fields = &self.inspector;
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.push(
            row(
                "Name",
                cx,
                [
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
                        .text_color(tokens.text_tertiary)
                        .child(describe(&item, size))
                        .into_any_element(),
                ],
            )
            .into_any_element(),
        );
        rows.extend(self.render_source_fields(&item, window, cx));
        let fields = &self.inspector;
        rows.push(
            row(
                "Position",
                cx,
                fields
                    .place
                    .iter()
                    .map(|field| field.render(is_locked, window, cx).into_any_element())
                    .chain([Button::new("center")
                        .outline()
                        .small()
                        .title("Center")
                        .disabled(is_locked)
                        .on_click(cx.listener(|this, _, _, cx| this.center_item(cx)))
                        .into_any_element()]),
            )
            .into_any_element(),
        );
        rows.push(
            row(
                "Size",
                cx,
                fields
                    .size
                    .iter()
                    .map(|field| field.render(is_locked, window, cx).into_any_element())
                    .chain([Button::new("fill")
                        .outline()
                        .small()
                        .title("Fill canvas")
                        .disabled(is_locked)
                        .on_click(cx.listener(|this, _, _, cx| this.fill_canvas(cx)))
                        .into_any_element()]),
            )
            .into_any_element(),
        );
        let is_cropping = self.stage.read(cx).cropping;
        let is_cropped = item.crop != deck_recorder::Crop::default();
        rows.push(
            row(
                "Crop %",
                cx,
                fields
                    .crop
                    .iter()
                    .map(|field| field.render(is_locked, window, cx).into_any_element())
                    .chain([icon_button(
                        "crop-mode",
                        "crop",
                        if is_cropping {
                            "Handles crop. Click to resize with them"
                        } else {
                            "Crop with the handles on the canvas (or hold Alt)"
                        },
                        cx,
                    )
                    .toggled(is_cropping)
                    .disabled(is_locked)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stage.update(cx, |stage, cx| {
                            stage.cropping = !stage.cropping;
                            cx.notify();
                        });
                        cx.notify();
                    }))
                    .into_any_element()])
                    .chain(is_cropped.then(|| {
                        Button::new("reset-crop")
                            .ghost()
                            .small()
                            .title("Reset")
                            .disabled(is_locked)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.edit_selected(|item| item.crop = Default::default(), cx);
                            }))
                            .into_any_element()
                    })),
            )
            .into_any_element(),
        );
        const FITS: [FitMode; 3] = [FitMode::Contain, FitMode::Cover, FitMode::Stretch];
        const TURNS: [Rotation; 4] = [
            Rotation::None,
            Rotation::Quarter,
            Rotation::Half,
            Rotation::ThreeQuarters,
        ];
        let page = cx.entity();
        if !matches!(item.source, SourceSpec::Color { .. }) {
            let fit = page.clone();
            rows.push(
                row(
                    "Picture",
                    cx,
                    [Segmented::new(
                        "fit",
                        "How the picture fills its box",
                        vec!["Fit".into(), "Fill".into(), "Stretch".into()],
                        FITS.iter().position(|fit| *fit == item.fit),
                    )
                    .disabled(is_locked)
                    .on_change(move |index, _, cx| {
                        fit.update(cx, |page, cx| {
                            page.edit_selected(|item| item.fit = FITS[index], cx);
                        });
                    })
                    .into_any_element()],
                )
                .into_any_element(),
            );
            rows.push(
                row(
                    "Rotation",
                    cx,
                    [
                        Segmented::new(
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
                        })
                        .into_any_element(),
                        icon_button(
                            "flip-across",
                            "flip-horizontal-2",
                            "Mirror left to right",
                            cx,
                        )
                        .toggled(item.flip.horizontal)
                        .disabled(is_locked)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.edit_selected(
                                |item| item.flip.horizontal = !item.flip.horizontal,
                                cx,
                            );
                        }))
                        .into_any_element(),
                        icon_button("flip-down", "flip-vertical-2", "Mirror top to bottom", cx)
                            .toggled(item.flip.vertical)
                            .disabled(is_locked)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.edit_selected(
                                    |item| item.flip.vertical = !item.flip.vertical,
                                    cx,
                                );
                            }))
                            .into_any_element(),
                    ],
                )
                .into_any_element(),
            );
        }
        let fields = &self.inspector;
        rows.push(
            row(
                "Opacity",
                cx,
                [
                    div()
                        .w(u(176.0))
                        .when(is_locked, |this| this.opacity(DISABLED))
                        .child(
                            Slider::new(&fields.opacity)
                                .disabled(is_locked)
                                .accessibility_label("Opacity"),
                        )
                        .into_any_element(),
                    div()
                        .text_color(tokens.text_secondary)
                        .child(format!("{:.0}%", item.opacity * 100.0))
                        .into_any_element(),
                ],
            )
            .into_any_element(),
        );
        rows.push(
            row(
                "Corners",
                cx,
                [
                    fields
                        .radius
                        .render(is_locked, window, cx)
                        .into_any_element(),
                    div()
                        .text_color(tokens.text_tertiary)
                        .child("px radius")
                        .into_any_element(),
                ],
            )
            .into_any_element(),
        );
        div()
            .id("inspector")
            .role(Role::Group)
            .aria_label("Selected source")
            .w_full()
            .flex()
            .flex_col()
            .py(u(8.0))
            .children(rows)
            .into_any_element()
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
                rows.push(
                    row(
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
                    )
                    .into_any_element(),
                );
                let (bold, italic) = (source.bold, source.italic);
                rows.push(
                    row(
                        "Font",
                        cx,
                        [
                            fields
                                .text_size
                                .render(false, window, cx)
                                .into_any_element(),
                            icon_button("bold", "bold", "Bold", cx)
                                .toggled(bold)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.edit_text(|text| text.bold = !text.bold, cx);
                                }))
                                .into_any_element(),
                            icon_button("italic", "italic", "Italic", cx)
                                .toggled(italic)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.edit_text(|text| text.italic = !text.italic, cx);
                                }))
                                .into_any_element(),
                            swatch(&fields.color, "Color of the text"),
                        ],
                    )
                    .into_any_element(),
                );
            }
            SourceSpec::Color { .. } => {
                rows.push(row("Color", cx, [swatch(&fields.color, "Color")]).into_any_element());
            }
            SourceSpec::Image { path } => {
                rows.push(
                    row(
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
                    )
                    .into_any_element(),
                );
            }
            SourceSpec::Display { id } | SourceSpec::Window { id, .. } if Media::is_picker(id) => {
                rows.push(
                    row(
                        "Shows",
                        cx,
                        [Button::new("choose-again")
                            .outline()
                            .small()
                            .title(if matches!(item.source, SourceSpec::Window { .. }) {
                                "Choose another window\u{2026}"
                            } else {
                                "Choose another screen\u{2026}"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.choose_again(cx)))
                            .into_any_element()],
                    )
                    .into_any_element(),
                );
            }
            _ => {}
        }
        rows
    }

    /// The canvas itself, when nothing on it is selected.
    fn render_scene_fields(
        &mut self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(scene) = self.scene() else {
            return div().into_any_element();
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
        let mut rates: Vec<(FrameRate, SharedString)> = [24, 25, 30, 50, 60, 120]
            .map(|rate| (FrameRate::whole(rate), format!("{rate} fps").into()))
            .into();
        if !rates.iter().any(|(rate, _)| *rate == fps) {
            rates.push((fps, format!("{} fps", number(fps.as_f64())).into()));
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
            rates,
            &fps,
            |page, rate, cx| page.edit_scene(|scene| scene.fps = rate, cx),
            cx,
        );
        div()
            .id("scene-fields")
            .role(Role::Group)
            .aria_label("Scene")
            .w_full()
            .flex()
            .flex_col()
            .py(u(8.0))
            .child(row(
                "Canvas",
                cx,
                [canvas.into_any_element(), fps.into_any_element()],
            ))
            .child(row(
                "Backdrop",
                cx,
                [swatch(
                    &self.inspector.background,
                    "Color behind the sources",
                )],
            ))
            // There is no room for it beside the scenes then.
            .when(width < TIGHT_BELOW, |this| {
                this.child(row("Transition", cx, [self.render_transition(cx)]))
            })
            .into_any_element()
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
fn row(label: &'static str, cx: &App, controls: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(u(8.0))
        .px(u(ROW_INSET))
        .py(u(4.0))
        .child(
            div()
                .w(u(LABEL))
                .flex_none()
                .line_height(u(24.0))
                .text_color(cx.tokens().text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(8.0))
                .min_h(u(24.0))
                .children(controls),
        )
}

fn swatch(picker: &Entity<ColorPickerState>, label: &'static str) -> AnyElement {
    ColorPicker::new(picker)
        .small()
        .accessibility_label(label)
        .into_any_element()
}
