//! What the strips of all channels have in common, whether the channel is in the mixes or not: their place,
//! how they are dragged and moved, their names, icons and colors, and the frame around them.

use super::widgets::report;
use crate::builtin_keys;
use crate::services::{ServiceError, Services};
use crate::theme::{self, ActiveTokens as _, radius, text, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::{does, icon, keyed_item};
use deck_audio::{AudioError, ChannelConfig, ChannelId, MixId, MixerHandle};
use deck_core::accent::Accent;
use deck_core::color::Rgb;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The space between the edge of a strip and what is in it, in design pixels.
const INSET: f32 = 4.0;
/// The height of the icons above the faders, in design pixels.
pub(super) const HEAD: f32 = 16.0;
/// The width of a level with its unit, in design pixels.
pub(super) const FLAT_LEVEL: f32 = 56.0;

/// Icons to choose from, with their names.
const ICONS: &[(&str, &str)] = &[
    ("mic", "Microphone"),
    ("headphones", "Headphones"),
    ("speaker", "Speaker"),
    ("music", "Music"),
    ("gamepad-2", "Game"),
    ("globe", "Browser"),
    ("messages-square", "Chat"),
    ("phone", "Call"),
    ("monitor", "Computer"),
    ("app-window", "Application"),
    ("guitar", "Instrument"),
    ("bot", "Assistant"),
    ("star", "Star"),
];

/// Every icon that can be chosen for a channel.
#[cfg(test)]
pub(super) fn icon_names() -> impl Iterator<Item = &'static str> {
    ICONS.iter().map(|(name, _)| *name)
}

/// What a strip asks of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripEvent {
    /// Show the effects of the channel.
    OpenEffects,
    /// Give the keyboard to the strip this many places further.
    FocusStep(isize),
    /// Read the mixer again: channels were moved or removed.
    Rearranged,
}

/// Where a strip stands. A channel that is hidden has a place in the mixer and none on the page, so there
/// are two ways to count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Place {
    /// Which one it is of the strips on the page.
    pub index: usize,
    /// Which one its channel is in the mixer.
    pub channel: usize,
    /// The same of the strip before it, if there is one.
    pub previous: Option<usize>,
    /// The same of the strip behind it, if there is one.
    pub next: Option<usize>,
}

impl Place {
    /// The places of these channels, all of which are shown; the numbers are those in the mixer.
    pub(super) fn of(channels: &[usize]) -> Vec<Self> {
        let place = |(index, channel): (usize, &usize)| Self {
            index,
            channel: *channel,
            previous: index.checked_sub(1).map(|before| channels[before]),
            next: channels.get(index + 1).copied(),
        };
        channels.iter().enumerate().map(place).collect()
    }
}

/// A strip that is dragged to another place.
#[derive(Clone)]
struct DraggedStrip {
    id: ChannelId,
    name: SharedString,
}

/// What a dragged strip looks like under the pointer.
struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .px(u(12.0))
            .py(u(6.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.separator)
            .bg(tokens.panel)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.0.clone())
    }
}

/// The strip of a channel of the mixer.
pub(super) trait OfChannel: Focusable + EventEmitter<StripEvent> + Sized {
    fn services(&self) -> &Services;

    /// The channel, as it is shown.
    fn config(&self) -> &ChannelConfig;

    fn place(&self) -> Place;

    fn is_narrow(&self) -> bool;

    /// Shows the channel as it is now.
    fn show(&mut self, config: ChannelConfig, cx: &mut Context<Self>);

    /// Asks for another name.
    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>);

    /// Changes the channel in the mixer and shows it at once.
    fn act(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&MixerHandle, ChannelId) -> Result<(), AudioError>,
    ) {
        let id = self.config().id;
        let mixer = self.services().audio.mixer();
        let result = mixer
            .map_err(|error: ServiceError| error.to_string())
            .and_then(|mixer| {
                change(&mixer, id).map_err(|error| error.to_string())?;
                Ok(mixer.channel(id))
            });
        let what = format!("{} was not changed", self.config().name);
        if let Some(Some(config)) = report(&what, result, self.services()) {
            self.show(config, cx);
        }
        cx.notify();
    }

    /// Changes places with the strip before it or behind it, if there is one.
    fn swap(&mut self, forward: bool, cx: &mut Context<Self>) {
        let place = self.place();
        let to = match forward {
            true => place.next,
            false => place.previous,
        };
        if let Some(to) = to {
            self.act(cx, |mixer, id| mixer.move_channel(id, to));
            cx.emit(StripEvent::Rearranged);
        }
    }

    /// The keys for its name and place, and those that lead to its neighbors. False if it was another one.
    fn on_strip_key(
        &mut self,
        stroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (modifiers, narrow) = (stroke.modifiers, self.is_narrow());
        match (stroke.key.as_str(), modifiers.alt, modifiers.shift) {
            _ if builtin_keys::RENAME_CHANNEL.pressed(stroke) => self.rename(window, cx),
            _ if builtin_keys::MOVE_CHANNEL_LEFT.pressed(stroke) => self.swap(false, cx),
            _ if builtin_keys::MOVE_CHANNEL_RIGHT.pressed(stroke) => self.swap(true, cx),
            ("up", true, false) if narrow => self.swap(false, cx),
            ("down", true, false) if narrow => self.swap(true, cx),
            ("left", false, false) if !narrow => cx.emit(StripEvent::FocusStep(-1)),
            ("right", false, false) if !narrow => cx.emit(StripEvent::FocusStep(1)),
            ("up", false, false) if narrow => cx.emit(StripEvent::FocusStep(-1)),
            ("down", false, false) if narrow => cx.emit(StripEvent::FocusStep(1)),
            _ => return false,
        }
        true
    }
}

/// The accent that a stored color was chosen from. The file has the color for one theme, and each
/// accent has another for a dark and a light one.
fn accent_of(stored: Rgb) -> Accent {
    (Accent::presets().iter().copied())
        .find(|accent| accent.color(true) == stored || accent.color(false) == stored)
        .unwrap_or(Accent::Custom(stored))
}

/// The color of a channel; the accent unless it has one of its own.
pub(super) fn color_of(config: &ChannelConfig, cx: &App) -> Hsla {
    shown_color(config.color, cx)
}

/// The same for the color as it is stored.
pub(in crate::pages) fn shown_color(stored: Option<Rgb>, cx: &App) -> Hsla {
    let tokens = cx.tokens();
    stored.map_or(tokens.accent_text, |stored| {
        theme::color(accent_of(stored).color(tokens.dark))
    })
}

/// The entries for the icon and the color of a channel. `own` is an icon that only this one can have.
pub(super) fn look_items<V: OfChannel>(
    this: &Entity<V>,
    own: Option<(&'static str, &'static str)>,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let quiet = cx.tokens().text_secondary;
    let (looks, colors) = (this.clone(), this.clone());
    menu.submenu_with_icon(
        Some(icon("star", 14.0, quiet)),
        "Icon",
        window,
        cx,
        move |menu, _, cx| {
            let current = looks.read(cx).config().icon.clone();
            let color = cx.tokens().text_secondary;
            let choices = own.iter().copied().chain(ICONS.iter().copied());
            choices.fold(
                menu.max_h(px(360.0)).scrollable(true),
                |menu, (name, title)| {
                    let item = PopupMenuItem::new(title)
                        .icon(icon(name, 14.0, color))
                        .checked(current.as_deref() == Some(name));
                    menu.item(does(&looks, item, move |this, _, cx| {
                        this.act(cx, |mixer, id| mixer.set_icon(id, Some(name.into())));
                    }))
                },
            )
        },
    )
    .submenu_with_icon(
        Some(icon("palette", 14.0, quiet)),
        "Color",
        window,
        cx,
        move |menu, _, cx| {
            let current = colors.read(cx).config().color.map(accent_of);
            let tokens = cx.tokens();
            let own = PopupMenuItem::new("Accent color")
                .icon(icon("circle", 14.0, tokens.accent))
                .checked(current.is_none());
            let menu = menu.item(does(&colors, own, |this, _, cx| {
                this.act(cx, |mixer, id| mixer.set_color(id, None));
            }));
            Accent::presets().iter().fold(menu, |menu, accent| {
                let rgb = accent.color(tokens.dark);
                let item = PopupMenuItem::new(accent.title())
                    .icon(icon("circle", 14.0, theme::color(rgb)))
                    .checked(current == Some(*accent));
                menu.item(does(&colors, item, move |this, _, cx| {
                    this.act(cx, |mixer, id| mixer.set_color(id, Some(rgb)));
                }))
            })
        },
    )
}

/// The entries that move a strip.
pub(super) fn move_items<V: OfChannel>(this: &Entity<V>, menu: PopupMenu, cx: &App) -> PopupMenu {
    let strip = this.read(cx);
    let place = strip.place();
    let (before, after) = match strip.is_narrow() {
        true => (("Move up", "Alt+Up"), ("Move down", "Alt+Down")),
        false => (
            ("Move left", builtin_keys::MOVE_CHANNEL_LEFT.keys),
            ("Move right", builtin_keys::MOVE_CHANNEL_RIGHT.keys),
        ),
    };
    let item = |(title, keys): (&'static str, &'static str)| {
        keyed_item(
            title,
            Some(keys).filter(|keys| !builtin_keys::are_replaced(keys, cx)),
        )
    };
    let (before, after) = (item(before), item(after));
    menu.item(does(
        this,
        before.disabled(place.previous.is_none()),
        |this, _, cx| this.swap(false, cx),
    ))
    .item(does(
        this,
        after.disabled(place.next.is_none()),
        |this, _, cx| this.swap(true, cx),
    ))
}

/// Where the icon and the name go, by which the strip is dragged.
pub(super) fn header<V: OfChannel>(strip: &V, cx: &Context<V>) -> Stateful<Div> {
    let config = strip.config();
    let name = SharedString::from(config.name.clone());
    let dragged = DraggedStrip {
        id: config.id,
        name: name.clone(),
    };
    div()
        .id("header")
        .cursor(CursorStyle::OpenHand)
        .on_drag(dragged, |dragged, _, _, cx| {
            cx.new(|_| DragLabel(dragged.name.clone()))
        })
        .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
            if event.click_count() == 2 {
                this.rename(window, cx);
            }
        }))
        .steady_tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
}

/// The name of a channel.
pub(super) fn title(config: &ChannelConfig, is_quiet: bool, cx: &App) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_size(u(text::BODY))
        .text_color(match is_quiet {
            true => cx.tokens().text_tertiary,
            false => cx.tokens().text,
        })
        .child(SharedString::from(config.name.clone()))
}

/// The head of a strip that stands: its icon and the button for its menu, its name, and a line below. All
/// of them are of one height, so that the faders of all channels start together.
pub(super) fn tall_header(
    header: Stateful<Div>,
    icon: impl IntoElement,
    menu: impl IntoElement,
    title: Div,
    line: impl IntoElement,
) -> Stateful<Div> {
    header
        .flex()
        .flex_col()
        .child(
            div()
                .h(u(24.0))
                .flex()
                .items_center()
                .justify_between()
                .child(icon)
                .child(menu),
        )
        .child(
            div().h(u(36.0)).child(
                title
                    .w_full()
                    .line_height(u(18.0))
                    .line_clamp(2)
                    .text_ellipsis(),
            ),
        )
        .child(line)
}

/// The strip around its content: what has the keyboard, and where another strip can be dropped.
pub(super) fn frame<V: OfChannel>(
    strip: &V,
    cx: &Context<V>,
) -> impl Element + StatefulInteractiveElement + ParentElement + Styled + use<V> {
    let tokens = cx.tokens();
    let over = tokens.selected;
    let own = strip.config().id;
    div()
        .id(("strip", own.0))
        .role(Role::Group)
        .aria_label(strip.config().name.clone())
        .test_support()
        .track_focus(&strip.focus_handle(cx))
        // Tab goes through one strip after the other, behind the mixes.
        .tab_group()
        .tab_index((MixId::COUNT + strip.place().index) as isize)
        .map(|this| match strip.is_narrow() {
            true => this.w_full().px(u(12.0)).py(u(12.0)),
            false => this.size_full().px(u(INSET - 1.0)).py(u(11.0)),
        })
        .rounded(px(radius::CONTROL))
        .border_1()
        .border_color(tokens.accent.opacity(0.0))
        .focus_visible(|style| style.border_color(tokens.accent))
        .can_drop(move |dragged, _, _| {
            (dragged.downcast_ref::<DraggedStrip>()).is_some_and(|dragged| dragged.id != own)
        })
        .drag_over::<DraggedStrip>(move |style, _, _, _| style.bg(over))
        .on_drop(cx.listener(|this, dragged: &DraggedStrip, _, cx| {
            let (from, to) = (dragged.id, this.place().channel);
            this.act(cx, |mixer, _| mixer.move_channel(from, to));
            cx.emit(StripEvent::Rearranged);
        }))
}

/// How the faders of a strip lie.
pub(super) const fn axis_of(narrow: bool) -> Axis {
    match narrow {
        true => Axis::Horizontal,
        false => Axis::Vertical,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn stored_colors_are_accents_again() {
        for accent in Accent::presets() {
            for dark in [true, false] {
                assert_eq!(accent_of(accent.color(dark)), *accent);
            }
        }
        let own = Rgb::from_u32(0x123456);
        assert_eq!(accent_of(own), Accent::Custom(own));
    }

    /// The third channel is hidden, so the second one goes past it.
    #[test]
    fn neighbors_are_those_on_the_page() {
        let places = Place::of(&[0, 1, 3]);
        let of = |index: usize| (places[index].previous, places[index].next);
        assert_eq!(
            [of(0), of(1), of(2)],
            [(None, Some(1)), (Some(0), Some(3)), (Some(1), None),]
        );
        assert_eq!((places[2].index, places[2].channel), (2, 3));
        assert!(Place::of(&[]).is_empty());
    }
}
