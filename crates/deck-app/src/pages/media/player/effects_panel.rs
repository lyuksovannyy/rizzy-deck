//! The list of everything that has [effects](super::effects), and the controls for the one that is chosen.

use super::RecordingPlayer;
use super::actions::Entry;
use super::effects::{By, Control, Target};
use crate::builtin_keys as all;
use crate::pages::recorder::fields::{LINE, NumberField, group};
use crate::pages::recorder::text::track_kind;
use crate::pages::recorder::widgets::{
    FocusRows, Lead, PANEL_INSET, Row, Titled as _, hint as advice, icon_button, reveal,
};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{
    DISABLED, EntryMenu as _, EntryMenus as _, FieldMenu as _, ROW_INSET, Switch, wheel,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;

/// The width of the names in front of the controls, and of a slider, in design pixels.
const NAME: f32 = 112.0;
const SLIDER: f32 = 160.0;
/// With less room than this the controls are below the list, and not beside it.
const NARROW: f32 = 560.0;
/// With less than this, what is changed about something is written below its name.
const TIGHT: f32 = 800.0;
/// The most that can be cut off at one side, in percent.
const MOST: f64 = 95.0;

/// The widgets that keep a state of their own.
pub(super) struct EffectFields {
    /// Whose values they show.
    shown: Option<Target>,
    sliders: HashMap<Control, Entity<SliderState>>,
    /// Left, top, right, bottom.
    crop: [NumberField; 4],
    /// That of the controls, and of everything where there is only one column.
    scroll: ScrollHandle,
    list_scroll: ScrollHandle,
    /// Keeps what has the keyboard in view.
    rows: FocusRows,
    /// Around what is typed into.
    focus: FocusHandle,
}

impl EffectFields {
    fn new(window: &mut Window, cx: &mut Context<RecordingPlayer>) -> Self {
        let sides = [
            ("Percent cut off at the left", "L"),
            ("Percent cut off at the top", "T"),
            ("Percent cut off at the right", "R"),
            ("Percent cut off at the bottom", "B"),
        ];
        let mut side = 0;
        let crop = sides.map(|names| {
            let own = side;
            side += 1;
            let change = move |player: &mut RecordingPlayer, value, cx: &mut Context<_>| {
                player.set_crop(own, value, cx);
            };
            NumberField::new(names, (0.0, MOST), 1, change, window, cx)
        });
        Self {
            shown: None,
            sliders: HashMap::new(),
            crop,
            scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            rows: FocusRows::default(),
            focus: cx.focus_handle(),
        }
    }

    /// The slider for something, which shows this value.
    fn slider(
        &mut self,
        control: Control,
        value: f32,
        window: &mut Window,
        cx: &mut Context<RecordingPlayer>,
    ) -> Option<Entity<SliderState>> {
        let (min, max, step) = control.range()?;
        if let Some(slider) = self.sliders.get(&control) {
            let slider = slider.clone();
            if (slider.read(cx).value().start() - value).abs() > 0.004 {
                slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
            }
            return Some(slider);
        }
        let slider = cx.new(|_| {
            SliderState::new()
                .min(min)
                .max(max)
                .step(step)
                .default_value(value)
        });
        cx.subscribe_in(&slider, window, move |player, _, event, window, cx| {
            let Some(id) = player
                .effect_target()
                .map(|target| player.target_id(target))
            else {
                return;
            };
            player.on_slider(control, &id, event, window, cx);
        })
        .detach();
        self.sliders.insert(control, slider.clone());
        Some(slider)
    }

    fn sync_crop(
        &self,
        crop: deck_recorder::Crop,
        is_new: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let sides = [crop.left, crop.top, crop.right, crop.bottom];
        for (field, side) in self.crop.iter().zip(sides) {
            field.sync(f64::from(side) * 100.0, is_new, window, cx);
        }
    }

    /// They show something else now, whatever is typed into.
    pub fn outdate(&mut self) {
        self.shown = None;
    }

    pub fn is_typed_in(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }
}

impl RecordingPlayer {
    /// Follows a slider.
    pub(super) fn on_slider(
        &mut self,
        control: Control,
        id: &str,
        event: &SliderEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SliderEvent::Change(value) => {
                // A turn of the wheel is one step back, as a drag is.
                let is_key = window.last_input_was_keyboard() && !wheel::is_turning(cx);
                let by = if is_key { By::Key } else { By::Drag };
                self.set_control(control, id, value.start(), by, cx);
            }
            SliderEvent::Release(_) => {
                if let Some(effects) = self.effects_mut() {
                    effects.let_go();
                }
            }
        }
    }

    pub(super) fn render_effects_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // It is taken out, as making it changes the player.
        let fields = self.effects_mut().and_then(|effects| effects.fields.take());
        let mut fields = fields.unwrap_or_else(|| EffectFields::new(window, cx));
        let target = self.effect_target();
        let shown = target.map(|target| self.render_controls(target, &mut fields, window, cx));
        let (scroll, list_scroll) = (fields.scroll.clone(), fields.list_scroll.clone());
        if let Some(effects) = self.effects_mut() {
            effects.fields = Some(fields);
        }
        let shown = shown.into_iter();
        if self.width(window) < NARROW {
            let list = self.render_targets(&scroll, window, cx);
            let both = div().flex().flex_col().gap(u(8.0)).child(list);
            return Self::scrolled("effects-panel", &scroll, both.children(shown))
                .size_full()
                .into_any_element();
        }
        // Each scrolls by itself: the controls for the last of many sounds are beside it.
        let list = self.render_targets(&list_scroll, window, cx);
        let list = Self::scrolled("effects-list", &list_scroll, list);
        div()
            .size_full()
            .flex()
            .child(list.h_full().flex_1().min_w(u(190.0)))
            .children(shown.map(|shown| {
                Self::scrolled("effects-panel", &scroll, shown)
                    .h_full()
                    .flex_grow(2.0)
                    .flex_basis(u(340.0))
                    .min_w_0()
            }))
            .into_any_element()
    }

    fn scrolled(id: &'static str, scroll: &ScrollHandle, content: impl IntoElement) -> Div {
        let inner = div()
            .id(id)
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .px(u(PANEL_INSET))
            .pb(u(PANEL_INSET))
            .child(content);
        div().relative().child(inner).vertical_scrollbar(scroll)
    }

    fn render_targets(
        &mut self,
        scroll: &ScrollHandle,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_moved = self
            .effects_mut()
            .is_some_and(|effects| std::mem::take(&mut effects.has_moved));
        let Some(focus) = self.effects().map(|effects| effects.list.clone()) else {
            return div().into_any_element();
        };
        let chosen = self.effect_target();
        let has_keys = focus.is_focused(window) && window.last_input_was_keyboard();
        let width = self.width(window);
        let is_tight = (NARROW..TIGHT).contains(&width);
        let targets = self.targets().into_iter().enumerate();
        let rows = targets.map(|(index, target)| {
            let is_selected = chosen == Some(target);
            let take = self.take.as_ref();
            let sign = match target {
                Target::Whole => "clapperboard",
                Target::Video(_) if self.session().is_none() => "film",
                Target::Video(at) => take.map_or("video", |take| track_kind(take.tiles[at].kind).0),
                Target::Sound(at) => {
                    take.map_or("volume-2", |take| track_kind(take.sounds[at].kind).0)
                }
            };
            let words = SharedString::from(self.effect_words(target));
            let (about, detail) = match is_tight {
                true => (SharedString::default(), words),
                false => (words, SharedString::default()),
            };
            let row = Row {
                about,
                detail,
                is_selected,
                has_ring: is_selected && has_keys,
                is_quiet: !self.is_kept(target),
                ..Row::new(Lead::Icon(sign), self.target_name(target))
            };
            let list = focus.clone();
            let row = row
                .render(("effect", index), None, cx)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        list.focus(window, cx);
                        this.choose_target(target, cx);
                    }),
                )
                .entry_menu_of(
                    cx.weak_entity(),
                    is_selected.then_some(&focus),
                    move |player, _, cx| player.choose_target(target, cx),
                    move |player, menu, _, cx| {
                        Self::entry_menu(&player.downgrade(), Entry::from(target), menu, cx)
                    },
                );
            // Its place is known when it is drawn.
            match is_selected && has_moved {
                true => reveal(div().w_full().child(row), scroll).into_any_element(),
                false => row.into_any_element(),
            }
        });
        let rows: Vec<AnyElement> = rows.collect();
        div()
            .id("effects")
            .role(Role::ListBox)
            .aria_label("What has effects")
            .test_support()
            .track_focus(&focus)
            .entry_menus(&focus)
            .w_full()
            .flex()
            .flex_col()
            .gap(u(2.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // As in the list of texts, these go through the list, and all others are those of the player.
                let by = if all::MOVE_TEXT_UP.pressed(&event.keystroke) {
                    -1
                } else if all::MOVE_TEXT_DOWN.pressed(&event.keystroke) {
                    1
                } else {
                    return;
                };
                cx.stop_propagation();
                this.step_target(by, cx);
            }))
            .children(rows)
            .into_any_element()
    }

    /// Everything that can be set about one of them.
    fn render_controls(
        &mut self,
        target: Target,
        fields: &mut EffectFields,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = self.target_id(target);
        let is_new = fields.shown.replace(target) != Some(target);
        let mut rows = vec![self.render_heading(target, cx)];
        let notes = self.effect_notes(target).into_iter();
        rows.extend(notes.map(|note| advice(note, cx)));
        for control in self.controls_of(target) {
            let value = control.value(&self.edit, &id);
            let row = if let Some(slider) = fields.slider(*control, value, window, cx) {
                self.render_slider(*control, &id, value, &slider, cx)
            } else if *control == Control::Crop {
                fields.sync_crop(self.edit.track(&id).crop, is_new, window, cx);
                let row = self.render_crop(target, &id, fields, window, cx);
                let is_wanted = self
                    .effects_mut()
                    .is_some_and(|effects| std::mem::take(&mut effects.wants_crop));
                if is_wanted {
                    let first = fields.crop[0].state.focus_handle(cx);
                    cx.defer_in(window, move |_, window, cx| first.focus(window, cx));
                }
                match is_wanted {
                    true => reveal(div().w_full().child(row), &fields.scroll).into_any_element(),
                    false => row,
                }
            } else if *control == Control::Turn {
                self.render_turn(&id, cx)
            } else {
                self.render_choice(*control, &id, value > 0.0, cx)
            };
            rows.push(row);
            if *control == Control::Blur {
                rows.push(advice("Blurred text can sometimes still be read.", cx));
            }
        }
        let scroll = fields.scroll.clone();
        let rows = fields.rows.wrap(rows, &scroll, window, cx);
        div()
            .id("effect-fields")
            .role(Role::Group)
            .aria_label(format!("Effects on {}", self.target_name(target)))
            .test_support()
            .w_full()
            .children(rows)
            .into_any_element()
    }

    /// What it is about, whether that is saved, and a button that takes everything back.
    fn render_heading(&self, target: Target, cx: &mut Context<Self>) -> AnyElement {
        let name = self.target_name(target);
        let reset = self.reset_offer(target);
        let can_reset = reset.is_some();
        let button = Button::new("reset-effects")
            .ghost()
            .small()
            .title("Reset")
            .tooltip(match target {
                Target::Whole => "Reset the fades".to_owned(),
                _ => format!("Reset the effects on {name}"),
            })
            .disabled(!can_reset)
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(offer) = &reset {
                    this.act(&offer.act, cx);
                }
            }));
        let has_choice = self.session().is_some() || self.can_leave_out(target);
        let include = (target != Target::Whole && has_choice).then(|| {
            let is_kept = self.is_kept(target);
            let cannot = !self.can_leave_out(target);
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(
                    div()
                        .text_color(cx.tokens().text_secondary)
                        .child("Include"),
                )
                .child(
                    Switch::new("include")
                        .small()
                        .checked(is_kept)
                        .disabled(cannot)
                        .accessibility_label(format!("Include {name} when saving"))
                        .on_click(cx.listener(move |this, _: &bool, _, cx| {
                            this.keep_or_leave(target, cx);
                        })),
                )
        });
        div()
            .w_full()
            .h(u(32.0))
            .px(u(ROW_INSET))
            .flex()
            .items_center()
            .gap(u(12.0))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .children(include)
            .child(button)
            .into_any_element()
    }

    /// The button that takes one thing back. It keeps its place while there is nothing to take back.
    fn render_reset(&self, control: Control, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let is_changed = control.is_changed(&self.edit, id) && !self.is_locked();
        let title = format!("Reset {}", control.title().to_lowercase());
        let name = SharedString::from(format!("reset-{control:?}").to_lowercase());
        let id = id.to_owned();
        let button = is_changed.then(|| {
            icon_button(name, "rotate-ccw", title, cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    // The button goes, and the keyboard must not go with it.
                    this.focus.focus(window, cx);
                    this.reset_control(control, &id, cx);
                },
            ))
        });
        div()
            .size(u(LINE))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .children(button)
            .into_any_element()
    }

    /// A line that begins with the name.
    fn render_name(control: Control, cx: &App) -> Div {
        let name = div()
            .w(u(NAME))
            .flex_none()
            .text_color(cx.tokens().text_secondary)
            .child(control.title());
        div()
            .w_full()
            .min_h(u(LINE + 2.0))
            .px(u(ROW_INSET))
            .flex()
            .items_center()
            .gap(u(8.0))
            .child(name)
    }

    fn render_slider(
        &self,
        control: Control,
        id: &str,
        value: f32,
        slider: &Entity<SliderState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_locked = self.is_locked();
        let bar = div()
            .flex_1()
            .min_w(u(80.0))
            .max_w(u(SLIDER))
            .when(is_locked, |this| this.opacity(DISABLED))
            .child(crate::ui::wheel_slider(
                slider,
                (!is_locked).then_some(control.notch()),
                Slider::new(slider)
                    .disabled(is_locked)
                    .accessibility_label(control.title()),
                cx,
            ));
        let words = control.words(value);
        let number = div()
            .id(SharedString::from(
                format!("value-{control:?}").to_lowercase(),
            ))
            .role(Role::Status)
            .aria_label(words.clone())
            .test_support()
            .w(u(56.0))
            .flex_none()
            .whitespace_nowrap()
            .text_right()
            .text_color(cx.tokens().text_secondary)
            .child(words);
        let reset = self.render_reset(control, id, cx);
        // All of it stays in one line, and the slider gives way.
        Self::render_name(control, cx)
            .child(bar)
            .child(number)
            .child(reset)
            .into_any_element()
    }

    fn render_choice(
        &self,
        control: Control,
        id: &str,
        is_on: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let about = match control {
            Control::ReduceNoise => "Takes out everything but voices",
            _ => "Soft parts get louder and loud ones softer",
        };
        let own = id.to_owned();
        let switch = Switch::new(SharedString::from(format!("{control:?}").to_lowercase()))
            .small()
            .checked(is_on)
            .disabled(self.is_locked())
            .accessibility_label(control.title())
            .on_click(cx.listener(move |this, is_on: &bool, _, cx| {
                let value = if *is_on { 1.0 } else { 0.0 };
                this.set_control(control, &own, value, By::Click, cx);
            }));
        let about = div()
            .flex_1()
            .min_w_0()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(cx.tokens().text_secondary)
            .child(about);
        Self::render_name(control, cx)
            .child(switch)
            .child(about)
            .into_any_element()
    }

    fn render_turn(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        type Turning = fn(&mut RecordingPlayer, &str, &mut Context<RecordingPlayer>);
        let ways: [(&str, &str, &str, Turning); 3] = [
            ("turn-left", "rotate-ccw", "Turn left", |this, id, cx| {
                this.turn_video(id, -1, cx);
            }),
            ("turn-right", "rotate-cw", "Turn right", |this, id, cx| {
                this.turn_video(id, 1, cx);
            }),
            ("flip", "flip-horizontal-2", "Flip", |this, id, cx| {
                this.flip_video(id, cx);
            }),
        ];
        let is_locked = self.is_locked();
        let buttons = ways.map(|(name, sign, title, act)| {
            let id = id.to_owned();
            icon_button(name, sign, title, cx)
                .disabled(is_locked)
                .on_click(cx.listener(move |this, _, _, cx| act(this, &id, cx)))
        });
        let reset = self.render_reset(Control::Turn, id, cx);
        Self::render_name(Control::Turn, cx)
            .children(buttons)
            .child(div().flex_1())
            .child(reset)
            .into_any_element()
    }

    fn render_crop(
        &self,
        target: Target,
        id: &str,
        fields: &EffectFields,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_locked = self.is_locked();
        let numbers = (fields.crop.iter())
            .map(|field| field.render(is_locked, window, cx).into_any_element());
        let numbers = div()
            .track_focus(&fields.focus)
            .keeps_field_menu()
            .flex()
            .flex_wrap()
            .gap(u(4.0))
            .children(numbers)
            .into_any_element();
        let size = match target {
            Target::Video(at) => {
                let tile = self.take.as_ref().and_then(|take| take.tiles.get(at));
                tile.and_then(|tile| tile.size_with(&self.edit))
            }
            _ => None,
        };
        let words = size.map(|(width, height)| format!("%, leaves {width} \u{d7} {height}"));
        let unit = div()
            .text_color(cx.tokens().text_secondary)
            .child(words.unwrap_or_else(|| "%".to_owned()));
        let reset = self.render_reset(Control::Crop, id, cx);
        let parts = [numbers, unit.into_any_element(), reset];
        // Its fields go on in the next line where there is no room.
        group(Control::Crop.title(), NAME, parts, cx)
            .w_full()
            .px(u(ROW_INSET))
            .py(u(1.0))
            .into_any_element()
    }
}
