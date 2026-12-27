//! The panel in which one sound is changed.

use super::SoundboardPage;
use super::edits::Edits;
use super::grid::sound_menu;
use super::level::{self, LOUDEST};
use super::look::{Named as _, first_symbol, parse_moment, picture, problem, stop_mark};
use super::outputs::Outputs;
use super::waveform::{Cut, Handle, Picture};
use crate::services::{BindingId, Request, Services};
use crate::shell::page_width;
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::{
    DISABLED, EntryMenu as _, MoreModifiers, Segmented, ShortcutField, ShortcutFieldEvent,
    SteadyTooltip as _, does, icon, percent,
};
use deck_core::accent::Accent;
use deck_core::color::Rgb;
use deck_soundboard::{
    PlayMode, PlayRequest, Sound, SoundIcon, SoundId, Soundboard, SoundboardSettings, Target,
    Targets,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;
use std::time::Duration;

/// How long typing a name or dragging through colors must pause before it is stored.
const PAUSE: Duration = Duration::from_millis(500);

/// Emoji next to each other.
const EMOJI_COLUMNS: usize = 8;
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

/// The parts of the panel, each of which is scrolled into view when the keyboard comes to it.
#[derive(Clone, Copy)]
enum Part {
    Head,
    Waveform,
    Times,
    Preview,
    Volume,
    Repeat,
    Mode,
    Targets,
    Shortcut,
    ShortcutsOff,
    Color,
    Tags,
}

const PARTS: usize = Part::Tags as usize + 1;

/// Where an arrow key leads to in the grid of emoji.
fn emoji_step(key: &str, at: usize) -> Option<usize> {
    let last = EMOJI.len() - 1;
    match key {
        "left" => Some(at.saturating_sub(1)),
        "right" => Some((at + 1).min(last)),
        "up" => Some(at.checked_sub(EMOJI_COLUMNS).unwrap_or(at)),
        "down" => Some(
            Some(at + EMOJI_COLUMNS)
                .filter(|to| *to <= last)
                .unwrap_or(at),
        ),
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

/// The panel for one sound.
///
/// It shows a copy of the sound that is ahead of the library while something is dragged or typed.
pub struct SoundDetails {
    pub(super) sound: Sound,
    pad: Soundboard,
    edits: Edits,
    page: WeakEntity<SoundboardPage>,
    name: Entity<InputState>,
    /// The name is not stored yet.
    typing: Option<Task<()>>,
    emoji: Entity<InputState>,
    emoji_open: bool,
    /// The keyboard is at this one of [`EMOJI`].
    emoji_at: usize,
    emoji_focus: FocusHandle,
    color: Entity<ColorPickerState>,
    color_focus: FocusHandle,
    /// The color is not stored yet.
    coloring: Option<Task<()>>,
    volume: Entity<SliderState>,
    /// The slider of the volume is ahead of the library.
    volume_moves: bool,
    shortcut: Entity<ShortcutField>,
    tag: Entity<InputState>,
    pub(super) picture: Picture,
    pub(super) dragged: Option<Handle>,
    /// The wheel moves a handle: the cut is ahead of the library.
    pub(super) cut_moves: bool,
    /// How far it is, while it plays.
    pub(super) progress: Option<f32>,
    pub(super) playing: bool,
    /// Why it did not play.
    pub(super) failure: Option<SharedString>,
    /// The fields for the times of [`Handle::ALL`].
    times: [Entity<InputState>; 4],
    /// What they were filled with.
    shown_times: [String; 4],
    scroll: ScrollHandle,
    parts: [FocusHandle; PARTS],
    /// Which child of the scrolled panel each part was the last time.
    places: [usize; PARTS],
}

impl SoundDetails {
    pub(super) fn new(
        sound: Sound,
        pad: Soundboard,
        edits: Edits,
        page: WeakEntity<SoundboardPage>,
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
                this.try_color(Some(theme::to_rgb(*color)), cx);
            }
        })
        .detach();
        let volume = cx.new(|_| level::state(sound.volume));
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
                this.set_volume(value.start(), cx);
            }
        })
        .detach();
        let own = binding_of(&sound.id);
        let shortcut = cx.new(|cx| {
            ShortcutField::new(sound.name.clone(), sound.shortcut, window, cx).belonging_to(own)
        });
        cx.subscribe(&shortcut, |this, _, event, cx| {
            if let ShortcutFieldEvent::Changed(shortcut) = event {
                let shortcut = *shortcut;
                let shortcuts = &Services::global(cx).shortcuts;
                let more = shortcuts.starts_with_more_modifiers(shortcut);
                this.sound.shortcut = shortcut;
                this.sound.more_modifiers = more;
                // The service registers it, for its owner to get the release as well.
                this.save(move |sound| {
                    sound.shortcut = shortcut;
                    sound.more_modifiers = more;
                });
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
        let times = Handle::ALL.map(|handle| {
            let field = cx.new(|cx| InputState::new(window, cx));
            cx.subscribe_in(&field, window, move |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.end_time(handle, window, cx);
                }
            })
            .detach();
            field
        });
        let parts: [FocusHandle; PARTS] = std::array::from_fn(|_| cx.focus_handle());
        for (part, focus) in parts.iter().enumerate() {
            cx.on_focus_in(focus, window, move |this, window, cx| {
                // The pointer is where it can be seen, and must not lose what it is on.
                if window.last_input_was_keyboard() {
                    this.scroll.scroll_to_item(this.places[part]);
                    cx.notify();
                }
            })
            .detach();
        }
        // Closing the window right after a change must not lose it.
        cx.on_release(|this, cx| {
            this.store_name(cx);
            this.store_color();
            for handle in Handle::ALL {
                this.store_time(handle, cx);
            }
            if this.dragged.is_some() || this.cut_moves {
                this.save_cut();
            }
            if this.volume_moves {
                let volume = this.sound.volume;
                this.save(move |sound| sound.volume = volume);
            }
        })
        .detach();
        let mut this = Self {
            sound,
            pad,
            edits,
            page,
            name,
            typing: None,
            emoji,
            emoji_open: false,
            emoji_at: 0,
            emoji_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            color,
            color_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            coloring: None,
            volume,
            volume_moves: false,
            shortcut,
            tag,
            picture: Picture::Loading,
            dragged: None,
            cut_moves: false,
            progress: None,
            playing: false,
            failure: None,
            times,
            shown_times: Default::default(),
            scroll: ScrollHandle::new(),
            parts,
            places: [0; PARTS],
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

    /// The option of the shortcut to work with more modifiers held.
    fn render_more_modifiers(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (own, sound) = (binding_of(&self.sound.id), &self.sound);
        let more = if sound.mode == PlayMode::Hold {
            MoreModifiers::of_held(&own, sound.shortcut, sound.more_modifiers, None, cx)
        } else {
            MoreModifiers::of(&own, sound.shortcut, sound.more_modifiers, cx)
        };
        let more = more?.on_change(cx.listener(|this, on: &bool, _, cx| {
            let on = *on;
            this.sound.more_modifiers = on;
            this.save(move |sound| sound.more_modifiers = on);
            cx.notify();
        }));
        Some(more.into_any_element())
    }

    /// Shows the sound as the library has it now.
    pub(super) fn sync(&mut self, sound: &Sound, window: &mut Window, cx: &mut Context<Self>) {
        let mut sound = sound.clone();
        if self.dragged.is_some() || self.cut_moves {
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
        if self.coloring.is_some() {
            sound.color = self.sound.color;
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
            cx.background_executor().timer(PAUSE).await;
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

    /// The volume at which the loudest part of the file is as loud as it can be without distortion.
    /// `None` for silence, and while the file is not read yet.
    fn normal_volume(&self) -> Option<f32> {
        let Picture::Ready(waveform) = &self.picture else {
            return None;
        };
        (waveform.max_level() > 0.0).then(|| waveform.volume_for_level(1.0).min(LOUDEST))
    }

    /// The button that makes a quiet file as loud as the others, and a loud one no louder.
    fn render_normalize(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let volume = self.normal_volume()?;
        let is_there = (self.sound.volume - volume).abs() < 0.005;
        let quiet = cx.tokens().text_secondary;
        let color = if is_there {
            quiet.opacity(DISABLED)
        } else {
            quiet
        };
        Some(
            Button::new("normalize")
                .ghost()
                .small()
                .icon(icon("audio-lines", 16.0, color))
                .tooltip("Normalize: bring the loudest part to full volume")
                .accessibility_label("Normalize the volume")
                .disabled(is_there)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let slider = this.volume.clone();
                    slider.update(cx, |slider, cx| slider.set_value(volume, window, cx));
                    this.set_volume(volume, cx);
                })),
        )
    }

    fn set_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.volume_moves = false;
        self.sound.volume = volume;
        self.save(move |sound| sound.volume = volume);
        cx.notify();
    }

    fn set_color(&mut self, color: Option<Rgb>, cx: &mut Context<Self>) {
        self.coloring = None;
        self.sound.color = color;
        self.save(move |sound| sound.color = color);
        cx.notify();
    }

    /// Shows a color, and stores it when no other one follows: the picker tells of every step of its
    /// sliders.
    fn try_color(&mut self, color: Option<Rgb>, cx: &mut Context<Self>) {
        if self.sound.color == color {
            return;
        }
        self.sound.color = color;
        self.coloring = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            // Fails when the panel is gone, which stores the color by itself.
            let _ = this.update(cx, |this, _| this.store_color());
        }));
        cx.notify();
    }

    fn store_color(&mut self) {
        if self.coloring.take().is_some() {
            let color = self.sound.color;
            self.save(move |sound| sound.color = color);
        }
    }

    /// Takes the time that was typed. Whether there was one.
    fn store_time(&mut self, handle: Handle, cx: &App) -> bool {
        let typed = self.times[handle as usize].read(cx).value();
        // It may show a time that was changed elsewhere since.
        if typed.as_ref() == self.shown_times[handle as usize] {
            return false;
        }
        let (Some(time), Some(mut cut)) = (parse_moment(&typed), self.cut()) else {
            return true;
        };
        cut.set_time(handle, time);
        cut.write(&mut self.sound);
        self.save_cut();
        true
    }

    /// Takes the time that was typed, or goes back to what it was if it is none.
    fn end_time(&mut self, handle: Handle, window: &mut Window, cx: &mut Context<Self>) {
        if self.store_time(handle, cx) {
            self.show_time(handle, window, cx);
            cx.notify();
        }
    }

    fn show_time(&mut self, handle: Handle, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cut) = self.cut() else { return };
        let text = cut.text(handle);
        let field = &self.times[handle as usize];
        if field.read(cx).value().as_ref() != text {
            field.update(cx, |field, cx| field.set_value(text.clone(), window, cx));
        }
        self.shown_times[handle as usize] = text;
    }

    /// Writes the times into their fields, except for one that is being typed.
    fn show_times(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for handle in Handle::ALL {
            if !(self.times[handle as usize].focus_handle(cx)).is_focused(window) {
                self.show_time(handle, window, cx);
            }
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
        let sound = self.sound.clone();
        let stops = self.playing;
        // The page keeps what went wrong, for the pad.
        let _ = (self.page).update(cx, |page, cx| {
            if stops {
                page.stop_sound(&sound.id);
                return;
            }
            let id = sound.id.clone();
            let play = move |pad: &Soundboard, _: &SoundId| {
                let file = pad.library(|library| library.file_path(&sound));
                let request = PlayRequest {
                    targets: Targets::Monitor,
                    ..PlayRequest::from_sound(&sound, file)
                };
                pad.player().play(&request)?;
                Ok(())
            };
            page.play(&id, play, cx);
        });
    }

    fn render_head(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
            // A narrow page has the button "Back to sounds" for it.
            .when(!narrow, |this| {
                this.child(
                    Button::new("close-details")
                        .ghost()
                        .small()
                        .icon(icon("x", 16.0, quiet))
                        .tooltip("Close")
                        .accessibility_label("Close the panel")
                        .on_click(cx.listener(|this, _, window, cx| {
                            // The page is not being updated: this is an event of the panel.
                            let _ =
                                (this.page).update(cx, |page, cx| page.close_details(window, cx));
                        })),
                )
            })
    }

    fn render_icon(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let face = match &self.sound.icon {
            Some(icon) => picture(icon, 18.0, tokens.text_secondary),
            None => {
                icon("face-slightly-smiling-plus", 16.0, tokens.text_secondary).into_any_element()
            }
        };
        let this = cx.weak_entity();
        let opened = this.clone();
        let has_icon = self.sound.icon.is_some();
        let field = self.emoji.clone();
        let (at, grid_focus) = (self.emoji_at, self.emoji_focus.clone());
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
            .content(move |_, window, cx| {
                let choose = |emoji: Option<&'static str>| {
                    let this = this.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |this, cx| this.choose_emoji(emoji, cx));
                    }
                };
                let tokens = cx.tokens();
                let (accent, hovered, pressed) = (tokens.accent, tokens.hovered, tokens.pressed);
                let has_keyboard =
                    grid_focus.is_focused(window) && window.last_input_was_keyboard();
                let on_key = this.clone();
                let cell = |index: usize, emoji: &'static str| {
                    div()
                        .id(emoji)
                        .role(Role::ListBoxOption)
                        .aria_label(emoji)
                        .aria_selected(index == at)
                        .test_support()
                        .size(u(32.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(radius::CONTROL))
                        .border_2()
                        .border_color(if has_keyboard && index == at {
                            accent
                        } else {
                            accent.opacity(0.0)
                        })
                        .hover(|style| style.bg(hovered))
                        .active(|style| style.bg(pressed))
                        .child(picture(&SoundIcon::Emoji(emoji.into()), 20.0, tokens.text))
                        .on_click(choose(Some(emoji)))
                };
                div()
                    .id("emoji-choice")
                    .test_support()
                    .w(u(256.0))
                    .flex()
                    .flex_col()
                    .gap(u(8.0))
                    .text_size(u(text::BODY))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&field)
                                        .id("emoji-field")
                                        .aria_label("Any emoji")
                                        .text_size(u(text::BODY)),
                                ),
                            )
                            .when(has_icon, |this| {
                                this.child(
                                    Button::new("no-emoji")
                                        .outline()
                                        .named("Remove")
                                        .accessibility_label("Remove the emoji")
                                        .on_click(choose(None)),
                                )
                            }),
                    )
                    .child(
                        // One stop for Tab, like every group here.
                        div()
                            .id("emoji-grid")
                            .role(Role::ListBox)
                            .aria_label("Emoji")
                            .test_support()
                            .track_focus(&grid_focus)
                            .on_key_down(move |event, _, cx| {
                                let key = event.keystroke.key.as_str();
                                if event.keystroke.modifiers.modified() {
                                    return;
                                }
                                let _ = on_key.update(cx, |this, cx| {
                                    if matches!(key, "enter" | "space") {
                                        this.choose_emoji(Some(EMOJI[this.emoji_at]), cx);
                                    } else if let Some(to) = emoji_step(key, this.emoji_at) {
                                        this.emoji_at = to;
                                        cx.notify();
                                    } else {
                                        return;
                                    }
                                    cx.stop_propagation();
                                });
                            })
                            .children(EMOJI.chunks(EMOJI_COLUMNS).enumerate().map(
                                |(row, emoji)| {
                                    let first = row * EMOJI_COLUMNS;
                                    div().flex().children(
                                        (emoji.iter().enumerate())
                                            .map(|(column, emoji)| cell(first + column, emoji)),
                                    )
                                },
                            )),
                    )
            })
    }

    fn choose_emoji(&mut self, emoji: Option<&str>, cx: &mut Context<Self>) {
        self.emoji_open = false;
        self.set_icon(emoji.map(str::to_owned), cx);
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
                    .track_focus(&self.color_focus)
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
                            .steady_tooltip(move |window, cx| Tooltip::new(title).build(window, cx))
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
                    .steady_tooltip(|window, cx| Tooltip::new("Another color").build(window, cx))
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
                        let (removed, of) = (tag.clone(), tag.clone());
                        div()
                            .id(SharedString::from(format!("tag-entry-{tag}")))
                            .test_support()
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
                            .entry_menu_of(
                                cx.weak_entity(),
                                None,
                                |_, _, _| {},
                                move |this, menu, _, _| {
                                    let tag = of.clone();
                                    let item = PopupMenuItem::new("Remove").danger();
                                    menu.item(does(this, item, move |this, _, cx| {
                                        this.remove_tag(&tag, cx);
                                    }))
                                },
                            )
                    }),
                ))
            })
    }

    fn render_times(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.cut()?;
        let quiet = cx.tokens().text_secondary;
        let entry = |handle: Handle| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(u(8.0))
                .w(relative(0.47))
                .child(div().flex_none().text_color(quiet).child(handle.title()))
                .child(
                    div().w(u(72.0)).child(
                        Input::new(&self.times[handle as usize])
                            .id(SharedString::from(format!("{}-time", handle.id())))
                            .aria_label(handle.title())
                            .small()
                            .text_size(u(text::BODY)),
                    ),
                )
        };
        Some(
            div()
                .id("times")
                .test_support()
                .flex()
                .flex_wrap()
                .justify_between()
                .gap_y(u(8.0))
                .children([Handle::Start, Handle::End, Handle::FadeIn, Handle::FadeOut].map(entry)),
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

/// What the shortcuts service calls the shortcut of a sound.
fn binding_of(sound: &SoundId) -> BindingId {
    BindingId::Owned {
        owner: "soundboard".into(),
        id: format!("sound.{sound}"),
    }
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
        self.show_times(window, cx);
        let narrow = page_width(window) < super::NARROW_BELOW;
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
        let hears = |what: fn(&Outputs) -> bool| {
            (self.page.upgrade()).is_some_and(|page| what(&page.read(cx).outputs))
        };
        let nothing_is_heard = hears(|outputs| outputs.mixer.is_some());
        let others_hear_nothing = self.sound.targets.contains(Target::Microphone)
            && hears(|outputs| outputs.microphone.is_some());
        let targets_note = match targets {
            _ if nothing_is_heard => "Nothing is heard until the mixer runs.",
            _ if others_hear_nothing => "Others do not hear sounds at the moment.",
            Some(index) => TARGETS[index].2,
            None => "",
        };
        let settings: SoundboardSettings = Services::global(cx).settings.get();
        let line = move || div().h(px(1.0)).flex_none().bg(separator);
        let preview = Button::new("preview")
            .outline()
            .small()
            .map(|this| {
                if playing {
                    this.child(stop_mark(12.0, tokens.text))
                } else {
                    this.icon(icon("play", 14.0, quiet))
                }
            })
            .named(if playing { "Stop" } else { "Preview" })
            .tooltip(if playing {
                "Stop this sound"
            } else {
                "Play it as it is cut now. Only you hear it."
            })
            .on_click(cx.listener(|this, _, _, cx| this.preview(cx)));

        let mut children: Vec<AnyElement> = Vec::new();
        let (parts, places) = (&self.parts, &mut [0; PARTS]);
        {
            let mut add = |part: Option<Part>, element: AnyElement| {
                let child = div().flex_none();
                children.push(match part {
                    Some(part) => {
                        places[part as usize] = children.len();
                        (child.track_focus(&parts[part as usize]))
                            .child(element)
                            .into_any_element()
                    }
                    None => child.child(element).into_any_element(),
                });
            };
            add(
                Some(Part::Head),
                self.render_head(narrow, cx).into_any_element(),
            );
            if let Some(failure) = self.failure.clone() {
                add(None, problem(failure, cx).into_any_element());
            }
            add(Some(Part::Waveform), self.render_waveform(cx));
            if let Some(times) = self.render_times(cx) {
                add(Some(Part::Times), times.into_any_element());
            }
            let cut =
                div()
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
                    });
            add(Some(Part::Preview), cut.into_any_element());
            add(None, line().into_any_element());
            let reset = cx.weak_entity();
            let volume = level::slider(
                &self.volume,
                "Volume".into(),
                move |_, cx| {
                    // Fails when the panel was closed meanwhile.
                    let _ = reset.update(cx, |this, cx| this.set_volume(1.0, cx));
                },
                cx,
            );
            let volume = div()
                .flex_1()
                .flex()
                .items_center()
                .gap(u(12.0))
                .child(div().flex_1().child(volume))
                .children(self.render_normalize(cx))
                .child(
                    div()
                        .w(u(44.0))
                        .flex_none()
                        .text_right()
                        .child(percent(self.sound.volume.into())),
                );
            let volume = row("Volume", volume, cx).id("sound-volume").test_support();
            add(Some(Part::Volume), volume.into_any_element());
            let repeat = Switch::new("loop")
                .checked(self.sound.looped)
                .accessibility_label("Repeat until stopped")
                .on_change(cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.sound.looped = on;
                    this.save(move |sound| sound.looped = on);
                    cx.notify();
                }));
            add(
                Some(Part::Repeat),
                row("Repeat until stopped", repeat, cx).into_any_element(),
            );
            add(None, line().into_any_element());
            let mode_note = mode.map_or("", |index| MODES[index].2);
            add(
                Some(Part::Mode),
                choice("When pressed", modes, mode_note, cx).into_any_element(),
            );
            add(
                Some(Part::Targets),
                choice("Who hears it", outputs, targets_note, cx).into_any_element(),
            );
            add(None, line().into_any_element());
            add(
                Some(Part::Shortcut),
                (row("Shortcut", self.shortcut.clone(), cx).items_start()).into_any_element(),
            );
            if let Some(more) = self.render_more_modifiers(cx) {
                add(None, more);
            }
            if !settings.shortcuts {
                let off = div()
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
                                let setting = Some("soundboard.shortcuts".to_owned());
                                Services::global(cx).request(Request::OpenSetting(setting));
                            }),
                    );
                add(Some(Part::ShortcutsOff), off.into_any_element());
            }
            add(None, line().into_any_element());
            let titled = |title: &'static str| {
                div()
                    .flex()
                    .flex_col()
                    .gap(u(8.0))
                    .child(div().text_color(quiet).child(title))
            };
            let colors = titled("Color").child(self.render_colors(window, cx));
            add(Some(Part::Color), colors.into_any_element());
            let tags = titled("Tags").child(self.render_tags(cx));
            add(Some(Part::Tags), tags.into_any_element());
        }
        self.places = *places;

        div()
            .size_full()
            .relative()
            .child(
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
                        if event.keystroke.key == "escape" && !this.shortcut.read(cx).is_recording()
                        {
                            cx.stop_propagation();
                            let _ =
                                (this.page).update(cx, |page, cx| page.close_details(window, cx));
                        }
                    }))
                    .p(u(16.0))
                    .flex()
                    .flex_col()
                    .gap(u(12.0))
                    .children(children),
            )
            .vertical_scrollbar(&self.scroll)
    }
}

/// The id of the sound that a panel shows.
pub(super) fn shown(details: Option<&Entity<SoundDetails>>, cx: &App) -> Option<SoundId> {
    details.map(|details| details.read(cx).sound.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::{Headless, settle};
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn arrow_keys_move_through_the_emoji() {
        assert_eq!(emoji_step("right", 0), Some(1));
        assert_eq!(emoji_step("down", 3), Some(11));
        assert_eq!(emoji_step("up", 3), Some(3));
        assert_eq!(emoji_step("down", 35), Some(35));
        assert_eq!(emoji_step("end", 3), Some(39));
        assert_eq!(emoji_step("tab", 3), None);
    }

    /// The panel of a sound of one second, in the page.
    fn open(
        cx: &mut gpui_kit::TestAppContext,
        folder: &std::path::Path,
    ) -> (Headless, Entity<SoundboardPage>, AnyWindowHandle) {
        let app = Headless::start(folder).unwrap();
        app.install(cx);
        let (page, window) = app.open_page::<SoundboardPage>(cx);
        let pad = app.services.soundboard.pad().unwrap();
        let file = folder.join("Horn.wav");
        // One second of silence in 8 bits.
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend(b"\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0");
        wav.extend([128; 8000]);
        std::fs::write(&file, wav).unwrap();
        let board = pad.library(|library| library.current_board().id.clone());
        let id = pad.import_files(&board, [file]).remove(0).unwrap();
        settle(cx, "the sound", |cx| {
            page.read_with(cx, |page, _| !page.sound_names().is_empty())
        });
        cx.update_window(window, |_, window, cx| {
            page.update(cx, |page, cx| page.open_details(&id, window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        (app, page, window)
    }

    #[gpui_kit::test]
    fn dragging_through_colors_is_one_change(cx: &mut gpui_kit::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (app, page, window) = open(cx, folder.path());
        let pad = app.services.soundboard.pad().unwrap();
        let details = page.read_with(cx, |page, _| page.details().unwrap().clone());
        let events = pad.subscribe();
        let pick = |cx: &mut gpui_kit::TestAppContext, hue: f32| {
            details.update(cx, |details, cx| {
                details.color.update(cx, |_, cx| {
                    cx.emit(ColorPickerEvent::Change(Some(hsla(hue, 1.0, 0.5, 1.0))));
                });
            });
            cx.run_until_parked();
        };
        let stored = || pad.library(|library| library.current_board().sounds[0].color);
        for step in 1..=60_u8 {
            pick(cx, f32::from(step) / 120.0);
        }
        assert_eq!(stored(), None);
        cx.executor().advance_clock(PAUSE * 2);
        cx.run_until_parked();
        let cyan = Some(theme::to_rgb(hsla(0.5, 1.0, 0.5, 1.0)));
        assert_eq!(stored(), cyan);
        assert_eq!(events.try_iter().count(), 1);

        // Closing the window at once loses nothing.
        pick(cx, 0.0);
        drop((details, page));
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        settle(cx, "the last color", |_| {
            stored() == Some(theme::to_rgb(hsla(0.0, 1.0, 0.5, 1.0)))
        });
    }
}
