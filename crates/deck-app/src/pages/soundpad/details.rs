//! The panel in which one sound is changed.

use super::SoundpadPage;
use super::edits::Edits;
use super::grid::sound_menu;
use super::look::{Named as _, first_symbol, moment, picture, problem};
use super::waveform::{Cut, Handle, Picture};
use crate::services::{BindingId, Request, Services};
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::{Segmented, ShortcutField, ShortcutFieldEvent, icon};
use deck_core::accent::Accent;
use deck_core::color::Rgb;
use deck_soundpad::{
    PlayMode, PlayRequest, Sound, SoundIcon, SoundId, Soundpad, SoundpadSettings, Target, Targets,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;
use std::time::Duration;

/// How long typing must pause before the name is stored.
const TYPING_PAUSE: Duration = Duration::from_millis(500);
/// The loudest a sound gets here, twice its file. Louder ones, from other programs, stay.
const LOUDEST: f32 = 2.0;

/// Emoji that soundboards are full of.
const EMOJI: [&str; 40] = [
    "😂", "🤣", "😎", "😭", "😱", "🤯", "🤔", "🙄", "😴", "🤡", "👏", "👍", "👎", "🙏", "💪", "👀",
    "💀", "👻", "🤖", "👽", "🎉", "🎺", "🥁", "🎸", "🎵", "🔔", "📣", "🚨", "💥", "🔥", "💨", "⚡",
    "🐸", "🐶", "🐱", "🦆", "❤️", "💔", "✅", "❌",
];

const MODES: [(PlayMode, &str, &str); 4] = [
    (
        PlayMode::Overlap,
        "Overlap",
        "Every press plays it again, over what is playing.",
    ),
    (PlayMode::Restart, "Restart", "A press starts it over."),
    (
        PlayMode::Toggle,
        "Toggle",
        "A press plays it, the next one stops it.",
    ),
    (
        PlayMode::Hold,
        "Hold",
        "It plays for as long as the pad or its shortcut is held.",
    ),
];

const TARGETS: [(Targets, &str, &str); 3] = [
    (Targets::Both, "Both", "You and others hear it."),
    (Targets::Monitor, "Only me", "Others do not hear it."),
    (
        Targets::Microphone,
        "Only others",
        "It goes into the virtual microphone, and you do not hear it.",
    ),
];

/// The panel for one sound.
///
/// It shows a copy of the sound that is ahead of the library while something is dragged or typed.
pub struct SoundDetails {
    pub(super) sound: Sound,
    pad: Soundpad,
    edits: Edits,
    page: WeakEntity<SoundpadPage>,
    name: Entity<InputState>,
    /// The name is not stored yet.
    typing: Option<Task<()>>,
    emoji: Entity<InputState>,
    emoji_open: bool,
    color: Entity<ColorPickerState>,
    volume: Entity<SliderState>,
    /// The slider of the volume is ahead of the library.
    volume_moves: bool,
    shortcut: Entity<ShortcutField>,
    tag: Entity<InputState>,
    pub(super) picture: Picture,
    pub(super) dragged: Option<Handle>,
    /// How far it is, while it plays.
    pub(super) progress: Option<f32>,
    pub(super) playing: bool,
    /// Why it did not play.
    pub(super) failure: Option<SharedString>,
    scroll: ScrollHandle,
}

impl SoundDetails {
    pub(super) fn new(
        sound: Sound,
        pad: Soundpad,
        edits: Edits,
        page: WeakEntity<SoundpadPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).default_value(sound.name.clone()));
        cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
            InputEvent::Change => this.on_name(cx),
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.end_name(window, cx),
            InputEvent::Focus => {}
        })
        .detach();
        let emoji = cx.new(|cx| InputState::new(window, cx).placeholder("Type any emoji"));
        cx.subscribe_in(&emoji, window, |this, field, event, window, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(symbol) = first_symbol(&field.read(cx).value())
            {
                this.set_icon(Some(symbol), cx);
                this.emoji_open = false;
                window.defer(cx, {
                    let field = field.clone();
                    move |window, cx| field.update(cx, |field, cx| field.set_value("", window, cx))
                });
            }
        })
        .detach();
        let color = cx.new(|cx| {
            let state = ColorPickerState::new(window, cx);
            match sound.color {
                Some(color) => state.default_value(theme::color(color)),
                None => state,
            }
        });
        cx.subscribe(&color, |this, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                this.set_color(Some(theme::to_rgb(*color)), cx);
            }
        })
        .detach();
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(LOUDEST)
                .step(0.01)
                .default_value(sound.volume.min(LOUDEST))
        });
        cx.subscribe(&volume, |this, _, event, cx| match event {
            SliderEvent::Change(value) => {
                this.sound.volume = value.start();
                this.volume_moves = true;
                // Heard at once, and stored when the slider is let go of.
                let player = this.pad.player();
                player.set_sound_volume(&this.sound.id, this.sound.volume);
                cx.notify();
            }
            SliderEvent::Release(value) => {
                this.volume_moves = false;
                this.sound.volume = value.start();
                let volume = this.sound.volume;
                this.save(move |sound| sound.volume = volume);
                cx.notify();
            }
        })
        .detach();
        let own = BindingId::Owned {
            owner: "soundpad".into(),
            id: format!("sound.{}", sound.id),
        };
        let shortcut = cx.new(|cx| {
            ShortcutField::new(sound.name.clone(), sound.shortcut, window, cx).belonging_to(own)
        });
        cx.subscribe(&shortcut, |this, _, event, cx| {
            if let ShortcutFieldEvent::Changed(shortcut) = event {
                let shortcut = *shortcut;
                this.sound.shortcut = shortcut;
                // The service registers it, for its owner to get the release as well.
                this.save(move |sound| sound.shortcut = shortcut);
                cx.notify();
            }
        })
        .detach();
        let tag = cx.new(|cx| InputState::new(window, cx).placeholder("Add a tag"));
        cx.subscribe_in(&tag, window, |this, field, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let tag = field.read(cx).value().trim().to_owned();
                if !tag.is_empty() {
                    field.update(cx, |field, cx| field.set_value("", window, cx));
                    this.add_tag(tag, cx);
                }
            }
        })
        .detach();
        // Closing the window right after typing must not lose the name.
        cx.on_release(|this, cx| this.store_name(cx)).detach();
        let mut this = Self {
            sound,
            pad,
            edits,
            page,
            name,
            typing: None,
            emoji,
            emoji_open: false,
            color,
            volume,
            volume_moves: false,
            shortcut,
            tag,
            picture: Picture::Loading,
            dragged: None,
            progress: None,
            playing: false,
            failure: None,
            scroll: ScrollHandle::new(),
        };
        this.load_picture(cx);
        this
    }

    /// The sound that is shown.
    pub fn sound(&self) -> &Sound {
        &self.sound
    }

    fn load_picture(&mut self, cx: &mut Context<Self>) {
        let (pad, id) = (self.pad.clone(), self.sound.id.clone());
        let read = (cx.background_executor()).spawn(async move { pad.waveform(&id) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            // Fails when another sound was chosen meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.picture = match result {
                    Ok(waveform) => Picture::Ready(Arc::new(waveform)),
                    Err(error) => {
                        let error = format!("{error}. Add the file again if it was moved.");
                        Picture::Failed(error.into())
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Where the sound is cut, once the length of the file is known.
    pub(super) fn cut(&self) -> Option<Cut> {
        let length = match &self.picture {
            Picture::Ready(waveform) => waveform.duration(),
            _ => self.sound.info.duration?,
        };
        Some(Cut::of(&self.sound, length))
    }

    /// Shows the sound as the library has it now.
    pub(super) fn sync(&mut self, sound: &Sound, window: &mut Window, cx: &mut Context<Self>) {
        let mut sound = sound.clone();
        if self.dragged.is_some() {
            sound.trim_start = self.sound.trim_start;
            sound.trim_end = self.sound.trim_end;
            sound.fade_in = self.sound.fade_in;
            sound.fade_out = self.sound.fade_out;
        }
        if self.volume_moves {
            sound.volume = self.sound.volume;
        } else if (self.volume.read(cx).value().start() - sound.volume.min(LOUDEST)).abs() > 0.004 {
            let volume = sound.volume.min(LOUDEST);
            (self.volume).update(cx, |slider, cx| slider.set_value(volume, window, cx));
        }
        if self.typing.is_none()
            && sound.name != self.sound.name
            && !self.name.focus_handle(cx).is_focused(window)
        {
            let name = sound.name.clone();
            (self.name).update(cx, |field, cx| field.set_value(name, window, cx));
        }
        let shortcut = sound.shortcut;
        if self.shortcut.read(cx).value() != shortcut {
            (self.shortcut).update(cx, |field, cx| field.set_value(shortcut, cx));
        }
        if sound != self.sound {
            self.sound = sound;
            cx.notify();
        }
    }

    /// Tells how the sound plays.
    pub(super) fn follow(
        &mut self,
        playing: Option<Option<f32>>,
        failure: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let progress = playing.flatten();
        if self.playing != playing.is_some() || self.progress != progress || self.failure != failure
        {
            self.playing = playing.is_some();
            self.progress = progress;
            self.failure = failure;
            cx.notify();
        }
    }

    pub(super) fn focus_name(&self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.clone();
        // The field can take the keyboard once it was drawn.
        window.defer(cx, move |window, cx| {
            name.update(cx, |name, cx| {
                name.focus(window, cx);
                name.select_all(window, cx);
            });
        });
    }

    fn save(&self, change: impl FnOnce(&mut Sound) + Send + 'static) {
        self.edits.sound(&self.sound.id, change);
    }

    pub(super) fn save_cut(&self) {
        let new = self.sound.clone();
        self.save(move |sound| {
            sound.trim_start = new.trim_start;
            sound.trim_end = new.trim_end;
            sound.fade_in = new.fade_in;
            sound.fade_out = new.fade_out;
        });
    }

    pub(super) fn drop_handle(&mut self, cx: &mut Context<Self>) {
        if self.dragged.take().is_some() {
            self.save_cut();
            cx.notify();
        }
    }

    fn on_name(&mut self, cx: &mut Context<Self>) {
        self.typing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_PAUSE).await;
            // Fails when the panel is gone, which stores the name by itself.
            let _ = this.update(cx, |this, cx| this.store_name(cx));
        }));
    }

    fn end_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.store_name(cx);
        if self.name.read(cx).value().trim().is_empty() {
            let name = self.sound.name.clone();
            (self.name).update(cx, |field, cx| field.set_value(name, window, cx));
        }
    }

    fn store_name(&mut self, cx: &App) {
        self.typing = None;
        let name = self.name.read(cx).value().trim().to_owned();
        if !name.is_empty() && name != self.sound.name {
            self.sound.name.clone_from(&name);
            self.save(move |sound| sound.name = name);
        }
    }

    fn set_icon(&mut self, emoji: Option<String>, cx: &mut Context<Self>) {
        let icon = emoji.map(SoundIcon::Emoji);
        self.sound.icon.clone_from(&icon);
        self.save(move |sound| sound.icon = icon);
        cx.notify();
    }

    fn set_color(&mut self, color: Option<Rgb>, cx: &mut Context<Self>) {
        if self.sound.color != color {
            self.sound.color = color;
            self.save(move |sound| sound.color = color);
            cx.notify();
        }
    }

    fn add_tag(&mut self, tag: String, cx: &mut Context<Self>) {
        self.sound.tags.push(tag.clone());
        self.save(move |sound| sound.tags.push(tag));
        cx.notify();
    }

    fn remove_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        self.sound.tags.retain(|other| other != tag);
        let tag = tag.to_owned();
        self.save(move |sound| sound.tags.retain(|other| *other != tag));
        cx.notify();
    }

    /// Plays it to the user alone, as it is cut now, or stops it.
    fn preview(&mut self, cx: &mut Context<Self>) {
        let player = self.pad.player();
        if self.playing {
            player.stop_sound(&self.sound.id);
            return;
        }
        let file = self.pad.library(|library| library.file_path(&self.sound));
        let request = PlayRequest {
            targets: Targets::Monitor,
            ..PlayRequest::from_sound(&self.sound, file)
        };
        if let Err(error) = player.play(&request) {
            let (id, error) = (self.sound.id.clone(), error.to_string());
            // The page keeps what went wrong, for the pad.
            let _ = (self.page).update(cx, |page, cx| {
                page.on_failed(&id, error);
                cx.notify();
            });
        }
    }

    fn render_head(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let quiet = cx.tokens().text_secondary;
        let page = self.page.clone();
        let id = self.sound.id.clone();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .child(self.render_icon(cx))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.name)
                        .id("sound-name")
                        .aria_label("Name")
                        .text_size(u(text::BODY)),
                ),
            )
            .child(
                Button::new("sound-menu")
                    .ghost()
                    .small()
                    .icon(icon("ellipsis", 16.0, quiet))
                    .tooltip("More")
                    .accessibility_label("More about this sound")
                    .dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        move |menu, window, cx| match page.upgrade() {
                            Some(page) => sound_menu(menu, &page, &id, window, cx),
                            None => menu,
                        },
                    ),
            )
            .child(
                Button::new("close-details")
                    .ghost()
                    .small()
                    .icon(icon("x", 16.0, quiet))
                    .tooltip("Close")
                    .accessibility_label("Close the panel")
                    .on_click(cx.listener(|this, _, window, cx| {
                        // The page is not being updated: this is an event of the panel.
                        let _ = (this.page).update(cx, |page, cx| page.close_details(window, cx));
                    })),
            )
    }

    fn render_icon(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let face = match &self.sound.icon {
            Some(icon) => picture(icon, 18.0, tokens.text_secondary),
            None => icon("smile-plus", 16.0, tokens.text_secondary).into_any_element(),
        };
        let this = cx.weak_entity();
        let opened = this.clone();
        let has_icon = self.sound.icon.is_some();
        let field = self.emoji.clone();
        Popover::new("emoji")
            .open(self.emoji_open)
            .on_open_change(move |open, _, cx| {
                // Fails when another sound was chosen meanwhile.
                let _ = opened.update(cx, |this, cx| {
                    this.emoji_open = *open;
                    cx.notify();
                });
            })
            .trigger(
                Button::new("emoji-button")
                    .outline()
                    .w(u(32.0))
                    .h(u(32.0))
                    .p_0()
                    .child(face)
                    .tooltip("Choose an emoji")
                    .accessibility_label("Emoji"),
            )
            .content(move |_, _, cx| {
                let choose = |emoji: Option<&'static str>| {
                    let this = this.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |this, cx| {
                            this.emoji_open = false;
                            this.set_icon(emoji.map(str::to_owned), cx);
                        });
                    }
                };
                div()
                    .id("emoji-choice")
                    .test_support()
                    .w(u(264.0))
                    .flex()
                    .flex_col()
                    .gap(u(8.0))
                    .text_size(u(text::BODY))
                    .child(
                        Input::new(&field)
                            .id("emoji-field")
                            .aria_label("Any emoji")
                            .text_size(u(text::BODY)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .children(EMOJI.into_iter().map(|emoji| {
                                Button::new(emoji)
                                    .ghost()
                                    .w(u(32.0))
                                    .h(u(32.0))
                                    .p_0()
                                    .accessibility_label(emoji)
                                    .child(picture(
                                        &SoundIcon::Emoji(emoji.into()),
                                        20.0,
                                        cx.tokens().text,
                                    ))
                                    .on_click(choose(Some(emoji)))
                            })),
                    )
                    .when(has_icon, |this| {
                        this.child(
                            Button::new("no-emoji")
                                .ghost()
                                .small()
                                .named("Remove the emoji")
                                .on_click(choose(None)),
                        )
                    })
            })
    }

    fn render_colors(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let dark = tokens.dark;
        let (accent, hovered) = (tokens.accent, tokens.outline);
        let current = self.sound.color;
        // The accents of the application in the shade that the settings show.
        let presets: Vec<(&'static str, Option<Rgb>)> = std::iter::once(("No color", None))
            .chain(
                Accent::presets()
                    .iter()
                    .map(|preset| (preset.title(), Some(preset.color(dark)))),
            )
            .collect();
        let is_custom = !presets.iter().any(|(_, color)| *color == current);
        let swatch = move |selected: bool| {
            div()
                .flex_none()
                .p(px(1.0))
                .rounded_full()
                .border_2()
                .border_color(if selected {
                    accent
                } else {
                    accent.opacity(0.0)
                })
        };
        let circle = move || div().size(u(16.0)).rounded_full();
        let picker_focused =
            self.color.focus_handle(cx).is_focused(window) && window.last_input_was_keyboard();
        let selected = presets.iter().position(|(_, color)| *color == current);
        let colors: Vec<_> = presets.iter().map(|(_, color)| *color).collect();
        div()
            .flex()
            .items_center()
            .gap(u(4.0))
            .child(
                div()
                    .id("color")
                    .role(Role::RadioGroup)
                    .aria_label("Color")
                    .test_support()
                    .tab_index(0)
                    .flex()
                    .flex_wrap()
                    .rounded(px(radius::CONTROL))
                    .border_1()
                    .border_color(accent.opacity(0.0))
                    .focus_visible(|style| style.border_color(accent))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        let key = &event.keystroke.key;
                        if let Some(index) = crate::ui::step(key, selected, colors.len()) {
                            cx.stop_propagation();
                            this.set_color(colors[index], cx);
                        }
                    }))
                    .children(presets.into_iter().map(|(title, color)| {
                        let is_selected = color == current;
                        swatch(is_selected)
                            .id(title)
                            .role(Role::RadioButton)
                            .aria_label(title)
                            .aria_selected(is_selected)
                            .test_support()
                            .when(!is_selected, |this| {
                                this.hover(|style| style.border_color(hovered))
                            })
                            .child(match color {
                                Some(color) => circle().bg(theme::color(color)),
                                None => circle()
                                    .bg(tokens.raised)
                                    .border_1()
                                    .border_color(tokens.outline),
                            })
                            .tooltip(move |window, cx| Tooltip::new(title).build(window, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_color(color, cx);
                            }))
                    })),
            )
            .child(
                swatch(is_custom || picker_focused)
                    .id("custom-color")
                    .test_support()
                    .relative()
                    .when(!is_custom, |this| {
                        this.hover(|style| style.border_color(hovered))
                    })
                    .tooltip(|window, cx| Tooltip::new("Another color").build(window, cx))
                    .child(
                        circle()
                            .border_1()
                            .border_color(tokens.outline)
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|this| match current.filter(|_| is_custom) {
                                Some(color) => this.bg(theme::color(color)),
                                None => this.bg(tokens.raised).child(icon(
                                    "plus",
                                    12.0,
                                    tokens.text_secondary,
                                )),
                            }),
                    )
                    // The picker's own swatch is square, so its button is laid over the circle,
                    // invisible.
                    .child(
                        div().absolute().top(px(-2.0)).left(px(-2.0)).child(
                            ColorPicker::new(&self.color)
                                .icon(icon("plus", 24.0, accent.opacity(0.0)))
                                .anchor(Anchor::TopRight)
                                .accessibility_label("Another color"),
                        ),
                    ),
            )
    }

    fn render_tags(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let quiet = tokens.text_secondary;
        div()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .child(
                Input::new(&self.tag)
                    .id("tag-field")
                    .aria_label("Add a tag")
                    .text_size(u(text::BODY)),
            )
            .when(!self.sound.tags.is_empty(), |this| {
                this.child(div().flex().flex_wrap().gap(u(4.0)).children(
                    self.sound.tags.iter().map(|tag| {
                        let removed = tag.clone();
                        div()
                            .h(u(24.0))
                            .max_w_full()
                            .pl(u(8.0))
                            .flex()
                            .items_center()
                            .rounded(px(radius::SMALL))
                            .bg(tokens.raised)
                            .child(div().min_w_0().truncate().child(tag.clone()))
                            .child(
                                Button::new(SharedString::from(format!("tag-{tag}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(icon("x", 12.0, quiet))
                                    .accessibility_label(format!("Remove the tag {tag}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_tag(&removed, cx);
                                    })),
                            )
                    }),
                ))
            })
    }

    fn render_times(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let cut = self.cut()?;
        let tokens = cx.tokens();
        let at = |seconds: f64| moment(Duration::from_secs_f64(seconds.max(0.0)));
        let entry = |handle: Handle, value: String| {
            div()
                .flex()
                .justify_between()
                .w(relative(0.46))
                .child(
                    div()
                        .text_color(tokens.text_secondary)
                        .child(handle.title()),
                )
                .child(value)
        };
        let fade = |seconds: f64| format!("{seconds:.2} s");
        Some(
            div()
                .id("times")
                .test_support()
                .flex()
                .flex_wrap()
                .justify_between()
                .line_height(u(20.0))
                .child(entry(Handle::Start, at(cut.start)))
                .child(entry(Handle::End, at(cut.end)))
                .child(entry(Handle::FadeIn, fade(cut.fade_in)))
                .child(entry(Handle::FadeOut, fade(cut.fade_out))),
        )
    }
}

/// A row with a title at its left and a control at its right, or below if there is no room.
fn row(title: &'static str, control: impl IntoElement, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(u(12.0))
        .min_h(u(32.0))
        .child(
            div()
                .flex_none()
                .line_height(u(32.0))
                .text_color(cx.tokens().text_secondary)
                .child(title),
        )
        .child(control)
}

/// A choice under its title, with a line that says what it means.
fn choice(title: &'static str, control: impl IntoElement, note: &'static str, cx: &App) -> Div {
    let tokens = cx.tokens();
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(u(8.0))
        .child(div().text_color(tokens.text_secondary).child(title))
        .child(control)
        .child(
            div()
                .text_size(u(text::SMALL))
                .line_height(u(16.0))
                .text_color(tokens.text_tertiary)
                .child(note),
        )
}

impl Render for SoundDetails {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let separator = tokens.separator;
        let quiet = tokens.text_secondary;
        let is_whole = self.cut().is_none_or(Cut::is_whole);
        let playing = self.playing;
        let mode = MODES.iter().position(|(mode, ..)| *mode == self.sound.mode);
        let targets = (TARGETS.iter()).position(|(targets, ..)| *targets == self.sound.targets);
        let labels = |all: &[&'static str]| all.iter().map(|label| (*label).into()).collect();
        let this = cx.entity();
        let modes = Segmented::new(
            "mode",
            "When pressed",
            labels(&MODES.map(|(_, label, _)| label)),
            mode,
        )
        .on_change({
            let this = this.clone();
            move |index, _, cx| {
                this.update(cx, |this, cx| {
                    let mode = MODES[index].0;
                    this.sound.mode = mode;
                    this.save(move |sound| sound.mode = mode);
                    cx.notify();
                });
            }
        });
        let outputs = Segmented::new(
            "targets",
            "Who hears it",
            labels(&TARGETS.map(|(_, label, _)| label)),
            targets,
        )
        .on_change(move |index, _, cx| {
            this.update(cx, |this, cx| {
                let targets = TARGETS[index].0;
                this.sound.targets = targets;
                this.save(move |sound| sound.targets = targets);
                cx.notify();
            });
        });
        let others_hear_nothing = self.sound.targets.contains(Target::Microphone)
            && (self.page.upgrade()).is_some_and(|page| page.read(cx).outputs.microphone.is_some());
        let targets_note = match targets {
            _ if others_hear_nothing => "Others hear nothing until the virtual microphone works.",
            Some(index) => TARGETS[index].2,
            None => "",
        };
        let settings: SoundpadSettings = Services::global(cx).settings.get();
        let line = move || div().h(px(1.0)).flex_none().bg(separator);
        let preview = Button::new("preview")
            .outline()
            .small()
            .icon(icon(if playing { "square" } else { "play" }, 14.0, quiet))
            .named(if playing { "Stop" } else { "Preview" })
            .tooltip(if playing {
                "Stop this sound"
            } else {
                "Play it as it is cut now. Only you hear it."
            })
            .on_click(cx.listener(|this, _, _, cx| this.preview(cx)));

        div()
            .id("sound-details")
            .role(Role::Group)
            .aria_label(format!("Edit {}", self.sound.name))
            .test_support()
            .key_context("SoundDetails")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !this.shortcut.read(cx).is_recording() {
                    cx.stop_propagation();
                    let _ = (this.page).update(cx, |page, cx| page.close_details(window, cx));
                }
            }))
            .p(u(16.0))
            .flex()
            .flex_col()
            .gap(u(12.0))
            .child(self.render_head(cx))
            .children(self.failure.clone().map(|failure| problem(failure, cx)))
            .child(div().flex_none().child(self.render_waveform(cx)))
            .children(self.render_times(cx))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(preview)
                    .when(!is_whole, |this| {
                        this.child(
                            Button::new("reset-cut")
                                .ghost()
                                .small()
                                .named("Use the whole file")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sound.trim_start = Duration::ZERO;
                                    this.sound.trim_end = None;
                                    this.sound.fade_in = Duration::ZERO;
                                    this.sound.fade_out = Duration::ZERO;
                                    this.save_cut();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(line())
            .child(row(
                "Volume",
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(&self.volume).accessibility_label("Volume")),
                    )
                    .child(
                        div()
                            .w(u(44.0))
                            .flex_none()
                            .text_right()
                            .child(format!("{:.0} %", self.sound.volume * 100.0)),
                    ),
                cx,
            ))
            .child(row(
                "Repeat until stopped",
                Switch::new("loop")
                    .checked(self.sound.looped)
                    .accessibility_label("Repeat until stopped")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.sound.looped = on;
                        this.save(move |sound| sound.looped = on);
                        cx.notify();
                    })),
                cx,
            ))
            .child(line())
            .child(choice(
                "When pressed",
                modes,
                mode.map_or("", |index| MODES[index].2),
                cx,
            ))
            .child(choice("Who hears it", outputs, targets_note, cx))
            .child(line())
            .child(row("Shortcut", self.shortcut.clone(), cx).items_start())
            .when(!settings.shortcuts, |this| {
                this.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(u(8.0))
                        .line_height(u(20.0))
                        .text_color(quiet)
                        .child("The shortcuts of sounds are switched off.")
                        .child(
                            Button::new("shortcut-setting")
                                .outline()
                                .small()
                                .named("Open the setting")
                                .on_click(|_, _, cx| {
                                    let setting = Some("soundpad.shortcuts".to_owned());
                                    Services::global(cx).request(Request::OpenSetting(setting));
                                }),
                        ),
                )
            })
            .child(line())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(8.0))
                    .child(div().text_color(quiet).child("Color"))
                    .child(self.render_colors(window, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(8.0))
                    .child(div().text_color(quiet).child("Tags"))
                    .child(self.render_tags(cx)),
            )
    }
}

/// The id of the sound that a panel shows.
pub(super) fn shown(details: Option<&Entity<SoundDetails>>, cx: &App) -> Option<SoundId> {
    details.map(|details| details.read(cx).sound.id.clone())
}
