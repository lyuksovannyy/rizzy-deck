//! The voices to choose from.

use super::meter::MeterView;
use super::voice::VoiceChanger;
use super::widgets::{picker, report};
use crate::bridge;
use crate::services::{AudioNews, BindingId, OnConflict, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EmptyState, ShortcutField, ShortcutFieldEvent};
use deck_audio::ChannelId;
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use std::time::Instant;

/// The least width of a tile, in design pixels.
const TILE: f32 = 136.0;
/// The space between tiles, in design pixels.
const GAP: f32 = 8.0;
/// The space at the sides, in design pixels.
const SIDE: f32 = 20.0;

/// The view.
pub struct VoiceView {
    services: Services,
    voice: VoiceChanger,
    current: Option<String>,
    channel: Option<ChannelId>,
    channels: Vec<(ChannelId, String)>,
    heard: bool,
    /// The keys of each voice.
    shortcuts: Vec<Option<Shortcut>>,
    /// The voice that the keyboard is at, whose details are shown.
    cursor: usize,
    /// Edits the keys of that voice.
    field: Entity<ShortcutField>,
    field_of: usize,
    meter: Entity<MeterView>,
    levels: Option<Task<()>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    width: f32,
    _tasks: [Task<()>; 3],
}

impl VoiceView {
    /// The voices there are.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let voice = VoiceChanger::global(cx);
        let tasks = [
            bridge::deliver(voice.subscribe(), cx, |this, _, cx| this.refresh(cx)),
            bridge::deliver(services.audio.subscribe(), cx, |this, news, cx| {
                if news
                    .iter()
                    .any(|news| !matches!(news, AudioNews::Engine(_)))
                {
                    this.refresh(cx);
                }
            }),
            bridge::deliver(services.settings.subscribe(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
        ];
        let mut this = Self {
            field: Self::shortcut_field(&services, &voice, 0, window, cx),
            services,
            voice,
            current: None,
            channel: None,
            channels: Vec::new(),
            heard: false,
            shortcuts: Vec::new(),
            cursor: 0,
            field_of: 0,
            meter: cx.new(|_| MeterView::new(Axis::Horizontal)),
            levels: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            width: 0.0,
            _tasks: tasks,
        };
        this.refresh(cx);
        this
    }

    /// The voice that is on.
    pub fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }

    /// The voice whose details are shown.
    pub fn shown(&self) -> &str {
        &self.voice.presets()[self.cursor].name
    }

    /// The width of the page, in design pixels, which says how many tiles stand in a row.
    pub fn set_width(&mut self, width: f32) {
        self.width = width;
    }

    /// Shows the level of the microphone from now on, or stops.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        if !live {
            self.levels = None;
        } else if self.levels.is_none() {
            let levels = self.services.audio.subscribe_meters();
            self.levels = Some(bridge::deliver(levels, cx, |this, batch, cx| {
                let Some(levels) = batch.last() else { return };
                let level = levels
                    .channels
                    .iter()
                    .find(|(channel, _)| Some(*channel) == this.channel)
                    .map(|(_, level)| *level)
                    .unwrap_or_default();
                this.meter
                    .update(cx, |meter, cx| meter.follow(level, Instant::now(), cx));
            }));
        }
    }

    fn index_of_current(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        let mut presets = self.voice.presets().iter();
        presets.position(|preset| preset.name == *current)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let current = self.voice.current();
        let channels = self.voice.channels();
        let channel = self.voice.channel();
        let heard = self.voice.is_heard();
        let shortcuts: Vec<_> = (self.voice.presets().iter())
            .map(|preset| {
                self.services
                    .shortcuts
                    .of(&VoiceChanger::command(&preset.name))
            })
            .collect();
        if self.current != current
            || self.channels != channels
            || self.channel != channel
            || self.heard != heard
            || self.shortcuts != shortcuts
        {
            let changed = self.current != current;
            self.current = current;
            if changed && let Some(at) = self.index_of_current() {
                self.cursor = at;
            }
            self.channels = channels;
            self.channel = channel;
            self.heard = heard;
            self.shortcuts = shortcuts;
            cx.notify();
        }
    }

    fn shortcut_field(
        services: &Services,
        voice: &VoiceChanger,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ShortcutField> {
        let name = voice.presets()[index].name.clone();
        let command = VoiceChanger::command(&name);
        let shortcut = services.shortcuts.of(&command);
        let field = cx.new(|cx| {
            ShortcutField::new(format!("Shortcut for {name}"), shortcut, window, cx)
                .belonging_to(BindingId::Command(command.clone()))
        });
        cx.subscribe(&field, move |this, field, event, cx| {
            if let ShortcutFieldEvent::Changed(shortcut) = event {
                let shortcuts = &this.services.shortcuts;
                if let Err(error) = shortcuts.bind(&command, *shortcut, OnConflict::Refuse) {
                    let old = shortcuts.of(&command);
                    field.update(cx, |field, cx| {
                        field.set_value(old, cx);
                        field.set_error(Some(error.to_string().into()), cx);
                    });
                }
                this.refresh(cx);
            }
        })
        .detach();
        field
    }

    /// Puts a voice on.
    pub fn apply(&mut self, index: usize, cx: &mut Context<Self>) {
        self.cursor = index;
        let name = self.voice.presets()[index].name.clone();
        let result = self.voice.set(&name);
        report("The voice was not changed", result, &self.services);
        self.refresh(cx);
        cx.notify();
    }

    /// How many tiles stand next to each other.
    fn columns(&self) -> usize {
        let room = self.width - 2.0 * SIDE + GAP;
        ((room / (TILE + GAP)) as usize).max(1)
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let last = self.voice.presets().len() - 1;
        let columns = self.columns();
        let to = match event.keystroke.key.as_str() {
            "left" => self.cursor.saturating_sub(1),
            "right" => (self.cursor + 1).min(last),
            "up" => self.cursor.checked_sub(columns).unwrap_or(self.cursor),
            "down" if self.cursor + columns <= last => self.cursor + columns,
            "home" => 0,
            "end" => last,
            "enter" | "space" => {
                self.apply(self.cursor, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        self.cursor = to;
        self.scroll.scroll_to_item(to / columns);
        cx.notify();
    }

    fn render_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let name = self
            .channels
            .iter()
            .find(|(channel, _)| Some(*channel) == self.channel)
            .map(|(_, name)| SharedString::from(name.clone()))
            .unwrap_or_default();
        let switch = |id: &'static str, label: &'static str, on: bool| {
            (
                div()
                    .text_size(u(text::BODY))
                    .text_color(tokens.text_secondary)
                    .child(label),
                Switch::new(id)
                    .small()
                    .checked(on)
                    .accessibility_label(label),
            )
        };
        let (on_label, on_switch) = switch("voice-on", "Voice changer", self.current.is_some());
        let (hear_label, hear_switch) = switch("voice-hear", "Hear yourself", self.heard);
        let this = cx.weak_entity();
        let several = self.channels.len() > 1;
        let channels = self.channels.clone();
        let chosen = self.channel;
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(20.0))
            .gap_y(u(8.0))
            .px(u(SIDE))
            .py(u(12.0))
            .border_b_1()
            .border_color(tokens.separator)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(on_switch.on_change(cx.listener(|this, on: &bool, _, cx| {
                        let result = match (*on, this.index_of_current()) {
                            (true, None) => this.voice.toggle(),
                            (false, _) => this.voice.off(),
                            _ => Ok(()),
                        };
                        report("The voice was not changed", result, &this.services);
                        this.refresh(cx);
                        cx.notify();
                    })))
                    .child(on_label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(hear_switch.on_change(cx.listener(|this, on: &bool, _, cx| {
                        let result = this.voice.set_heard(*on);
                        report("The microphone was not changed", result, &this.services);
                        this.refresh(cx);
                        cx.notify();
                    })))
                    .child(hear_label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(u(160.0))
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(match several {
                        false => div()
                            .flex_none()
                            .text_size(u(text::BODY))
                            .text_color(tokens.text_secondary)
                            .child(name)
                            .into_any_element(),
                        true => picker(
                            "voice-channel",
                            "Channel",
                            name,
                            Some(132.0),
                            tokens.text,
                            1,
                            cx,
                        )
                        .dropdown_menu(move |menu, _, _| {
                            channels.iter().fold(menu, |menu, (id, name)| {
                                let (this, id) = (this.clone(), *id);
                                menu.item(
                                    PopupMenuItem::new(name.clone())
                                        .checked(Some(id) == chosen)
                                        .on_click(move |_, _, cx| {
                                            // Fails only while the window is being closed.
                                            let _ = this.update(cx, |this, cx| {
                                                let result = this.voice.use_channel(id);
                                                let what = "The channel was not changed";
                                                report(what, result, &this.services);
                                                this.refresh(cx);
                                            });
                                        }),
                                )
                            })
                        })
                        .into_any_element(),
                    })
                    .child(div().flex_1().min_w_0().child(self.meter.clone())),
            )
    }

    fn render_tile(
        &self,
        index: usize,
        focused: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let preset = &self.voice.presets()[index];
        let name = SharedString::from(preset.name.clone());
        let keys = |index: usize| {
            let shortcut = self.shortcuts.get(index).copied().flatten()?;
            Some(shortcut.parts_for(Platform::current()).join(" "))
        };
        // A line for the keys as soon as one voice has some, so that all tiles are the same.
        let has_keys = self.shortcuts.iter().any(Option::is_some);
        let keys = keys(index);
        let tooltip = SharedString::from(match &keys {
            Some(keys) => format!("{name}  ({keys})\n{}", preset.description),
            None => format!("{name}\n{}", preset.description),
        });
        let is_on = self
            .current
            .as_ref()
            .is_some_and(|current| **current == *name);
        let (rest, hovered, pressed) = match is_on {
            true => (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            ),
            false => (tokens.raised, tokens.hovered, tokens.pressed),
        };
        let border = match (focused && index == self.cursor, is_on) {
            (true, _) => tokens.accent,
            (false, true) => tokens.accent.opacity(0.4),
            (false, false) => tokens.separator,
        };
        div()
            .id(("voice", index))
            .role(Role::RadioButton)
            .aria_label(name.clone())
            .aria_selected(is_on)
            .test_support()
            .flex_1()
            .min_w_0()
            .h(u(match has_keys {
                true => 52.0,
                false => 40.0,
            }))
            .px(u(12.0))
            .flex()
            .flex_col()
            .justify_center()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(border)
            .bg(rest)
            .hover(|style| style.bg(hovered))
            .active(|style| style.bg(pressed))
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .line_height(u(18.0))
            .child(div().w_full().truncate().child(name))
            .children(keys.map(|keys| {
                div()
                    .w_full()
                    .truncate()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_secondary)
                    .child(keys)
            }))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus.focus(window, cx);
                this.apply(index, cx);
            }))
    }

    fn render_details(&self, cx: &Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let preset = &self.voice.presets()[self.cursor];
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(16.0))
            .gap_y(u(8.0))
            .px(u(SIDE))
            .py(u(12.0))
            .border_t_1()
            .border_color(tokens.separator)
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .child(
                div()
                    .flex_1()
                    .min_w(u(180.0))
                    .child(div().text_color(tokens.text).child(preset.name.clone()))
                    .child(
                        div()
                            .text_color(tokens.text_secondary)
                            .child(preset.description.clone()),
                    ),
            )
            .child(self.field.clone())
    }
}

impl Render for VoiceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.channel.is_none() {
            return EmptyState::new(
                "mic-off",
                "No channel records a microphone",
                "Add your microphone under Channels. Its voice can be changed here then.",
            )
            .into_any_element();
        }
        if self.field_of != self.cursor {
            self.field_of = self.cursor;
            let (services, voice) = (self.services.clone(), self.voice.clone());
            self.field = Self::shortcut_field(&services, &voice, self.cursor, window, cx);
        }
        let columns = self.columns();
        let count = self.voice.presets().len();
        let focused = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let rows = (0..count).step_by(columns).map(|start| {
            div()
                .flex()
                .gap(u(GAP))
                .pb(u(GAP))
                .children((start..start + columns).map(|index| {
                    match index < count {
                        true => self.render_tile(index, focused, cx).into_any_element(),
                        // Keeps the last tiles as wide as the others.
                        false => div()
                            .flex_1()
                            .min_w_0()
                            .px(u(12.0))
                            .border_1()
                            .border_color(cx.tokens().separator.opacity(0.0))
                            .into_any_element(),
                    }
                }))
        });
        let rows: Vec<_> = rows.collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_bar(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("voices")
                            .role(Role::RadioGroup)
                            .aria_label("Voices")
                            .test_support()
                            .track_focus(&self.focus)
                            .on_key_down(cx.listener(Self::on_key))
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(u(SIDE))
                            .pt(u(12.0))
                            .pb(u(4.0))
                            .children(rows),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .child(self.render_details(cx))
            .into_any_element()
    }
}
