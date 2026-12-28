//! The voices to choose from.

use super::SIDE;
use crate::bridge;
use crate::builtin_keys;
use crate::pages::mixer::widgets::report;
use crate::services::{Services, VoiceChanger};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EntryMenu as _, EntryMenus as _, ROW_INSET, SectionHeader, ShortcutField, SteadyTooltip as _,
    does, keyed_item,
};
use deck_audio::ChannelId;
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use std::time::Duration;

/// The least width of a tile, in design pixels.
const TILE: f32 = 136.0;
/// The space between tiles, in design pixels.
const GAP: f32 = 8.0;

/// A sound that comes later by less is not worth a word.
const NOTICED: Duration = Duration::from_millis(1);

/// The view. The page tells it when the mixer or the voice changes.
pub struct Voices {
    services: Services,
    voice: VoiceChanger,
    current: Option<String>,
    /// The channel that the user wants to have the next voice, with its name.
    wanted: Option<(ChannelId, SharedString)>,
    /// The keys of each voice.
    shortcuts: Vec<Option<Shortcut>>,
    /// The voice that the keyboard is at, whose details are shown.
    cursor: usize,
    /// Edits the keys of that voice.
    field: Entity<ShortcutField>,
    field_of: usize,
    /// How much later the sound comes with that voice, and which voice it is. Not known while there is no
    /// mixer.
    delay: Option<(usize, Duration)>,
    focus: FocusHandle,
    /// The tile that the menu keys are for.
    current_tile: FocusHandle,
    scroll: ScrollHandle,
    /// The width of the view, in design pixels.
    width: f32,
    _task: Task<()>,
}

impl Voices {
    /// The voices there are.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let voice = services.voice.clone();
        let task = bridge::deliver(services.settings.subscribe(), cx, |this, _, cx| {
            this.refresh(cx);
        });
        let chosen = voice.chosen();
        let mut presets = voice.presets().iter();
        // Where the switch would begin.
        let cursor = presets.position(|preset| preset.name == chosen);
        let cursor = cursor.unwrap_or_default();
        let mut this = Self {
            field: Self::shortcut_field(&voice, cursor, window, cx),
            services,
            voice,
            current: None,
            wanted: None,
            shortcuts: Vec::new(),
            cursor,
            field_of: cursor,
            delay: None,
            focus: cx.focus_handle().tab_stop(true),
            current_tile: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            width: 0.0,
            _task: task,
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

    /// The channel that gets the next voice that is chosen, although it has none now.
    pub fn wanted(&self) -> Option<ChannelId> {
        self.wanted.as_ref().map(|(channel, _)| *channel)
    }

    /// Chooses the next voice for this channel, so that it does not come on where it was last.
    pub fn want(&mut self, wanted: Option<(ChannelId, SharedString)>, cx: &mut Context<Self>) {
        if self.wanted != wanted {
            self.wanted = wanted;
            cx.notify();
        }
    }

    /// What has the keyboard while a voice is chosen with it.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// The width of the view, in design pixels, which says how many tiles stand in a row.
    pub fn set_width(&mut self, width: f32) {
        self.width = width;
    }

    fn index_of_current(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        let mut presets = self.voice.presets().iter();
        presets.position(|preset| preset.name == *current)
    }

    /// Looks again at the voice, its channel and the shortcuts.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let current = self.voice.current();
        let shortcuts: Vec<_> = (self.voice.presets().iter())
            .map(|preset| {
                self.services
                    .shortcuts
                    .of(&VoiceChanger::command(&preset.name))
            })
            .collect();
        if self
            .wanted()
            .is_some_and(|channel| self.voice.is_on(channel))
        {
            self.want(None, cx);
        }
        if self.current != current || self.shortcuts != shortcuts {
            let changed = self.current != current;
            self.current = current;
            if changed && let Some(at) = self.index_of_current() {
                self.cursor = at;
            }
            self.shortcuts = shortcuts;
            cx.notify();
        }
        self.measure(cx);
    }

    /// Another mixer may work at another rate.
    pub fn forget_delay(&mut self) {
        self.delay = None;
    }

    /// Asks for the delay of the voice that is shown, unless it is known.
    fn measure(&mut self, cx: &mut Context<Self>) {
        if self.delay.is_some_and(|(of, _)| of == self.cursor) {
            return;
        }
        let delay = self.voice.latency(&self.voice.presets()[self.cursor]);
        self.delay = delay.map(|delay| (self.cursor, delay));
        cx.notify();
    }

    /// Goes to a voice, whose details are shown.
    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.cursor = index;
        self.measure(cx);
        cx.notify();
    }

    /// The field for the keys of the voice that is shown.
    fn update_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.field_of != self.cursor {
            self.field_of = self.cursor;
            let voice = self.voice.clone();
            self.field = Self::shortcut_field(&voice, self.cursor, window, cx);
        }
    }

    fn shortcut_field(
        voice: &VoiceChanger,
        index: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<ShortcutField> {
        let name = &voice.presets()[index].name;
        let label = format!("Shortcut for {name}");
        ShortcutField::for_command(label, VoiceChanger::command(name), window, cx)
    }

    /// Puts a voice on.
    pub fn apply(&mut self, index: usize, cx: &mut Context<Self>) {
        self.select(index, cx);
        let name = self.voice.presets()[index].name.clone();
        // Once it has a voice, [`Self::refresh`] ends that.
        let result = match self.wanted() {
            Some(channel) => self.voice.choose_for(channel, &name),
            None => self.voice.choose(&name),
        };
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
                // Once, however long it is held.
                if !event.is_held {
                    self.apply(self.cursor, cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        self.select(to, cx);
        self.scroll.scroll_to_item(to / columns);
    }

    /// What can be done with a voice, which is the one that is shown by now.
    fn menu(this: &Entity<Self>, menu: PopupMenu, index: usize, cx: &App) -> PopupMenu {
        let used = keyed_item(
            builtin_keys::USE_VOICE.title,
            builtin_keys::USE_VOICE.shown(cx),
        );
        let menu = menu
            .item(does(this, used, move |this, _, cx| this.apply(index, cx)))
            .separator();
        ShortcutField::menu(&this.read(cx).field, menu, cx)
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
            .steady_tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus.focus(window, cx);
                this.apply(index, cx);
            }))
            .entry_menu_of(
                cx.weak_entity(),
                (index == self.cursor).then_some(&self.current_tile),
                move |this, window, cx| {
                    this.focus.focus(window, cx);
                    this.select(index, cx);
                    this.update_field(window, cx);
                },
                move |this, menu, _, cx| Self::menu(this, menu, index, cx),
            )
    }

    fn render_details(&self, cx: &Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let preset = &self.voice.presets()[self.cursor];
        let delay = self.delay.filter(|(of, _)| *of == self.cursor);
        let delay = delay.map(|(_, delay)| delay).filter(|it| *it >= NOTICED);
        let delay = delay.map(|delay| {
            let text = format!("Adds {:.0} ms", delay.as_secs_f64() * 1000.0);
            div()
                .id("voice-delay")
                .role(Role::Label)
                .aria_label(text.clone())
                .test_support()
                .flex_none()
                .text_color(tokens.text_tertiary)
                .steady_tooltip(|window, cx| {
                    let what = "A channel with this voice is that much later than the others, and than the \
                                picture of a game or a video.";
                    Tooltip::new(what).build(window, cx)
                })
                .child(text)
        });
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
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(u(12.0))
                            .child(div().text_color(tokens.text).child(preset.name.clone()))
                            .children(delay),
                    )
                    .child(
                        div()
                            .text_color(tokens.text_secondary)
                            .child(preset.description.clone()),
                    ),
            )
            .child(self.field.clone())
    }
}

impl Render for Voices {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_field(window, cx);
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
            .child(
                div()
                    .id("voices-title")
                    .test_support()
                    .pt(u(4.0))
                    .px(u(SIDE - ROW_INSET))
                    .child(SectionHeader::new(match &self.wanted {
                        Some((_, name)) => format!("Choose a voice for {name}"),
                        None => "Voices".into(),
                    })),
            )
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
                            .entry_menus(&self.current_tile)
                            .on_key_down(cx.listener(Self::on_key))
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(u(SIDE))
                            .pt(u(4.0))
                            .pb(u(4.0))
                            .children(rows),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .child(self.render_details(cx))
    }
}
