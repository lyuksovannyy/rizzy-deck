//! The channels of the mixer, and in which of them the voice is on.

use super::SIDE;
use crate::bridge;
use crate::builtin_keys;
use crate::pages::Page as _;
use crate::pages::mixer::MixerPage;
use crate::pages::mixer::meter::MeterView;
use crate::pages::mixer::strip_parts::shown_color;
use crate::pages::mixer::widgets::{Name, note, report};
use crate::services::{ChannelVoice, Request, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{
    EntryMenu as _, EntryMenus as _, ROW_INSET, SectionHeader, SteadyTooltip as _, Switch, Weight,
    does, icon, keyed_item, page_action, row_frame,
};
use deck_audio::{ChannelConfig, ChannelId, Endpoint, MixId, SourceConfig, StreamState};
use deck_core::color::Rgb;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::time::Instant;

/// The channel of the applications in which others talk.
const VOICE_CHAT: &str = "voice-chat";

/// What a channel is, as far as a voice there means something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Microphone,
    Soundboard,
    /// People who talk to the user.
    Others,
    Other,
}

/// What has to be said of a channel in which the voice is on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hint {
    text: SharedString,
    /// The reason, if there is more to say.
    why: Option<SharedString>,
    /// The voice is not heard as the user may think.
    is_trouble: bool,
}

impl Hint {
    fn of(
        channel: &ChannelConfig,
        kind: Kind,
        stream: &StreamState,
        voice: &ChannelVoice,
    ) -> Option<Self> {
        let trouble = |text: String, why: Option<String>| Self {
            text: text.into(),
            why: why.map(Into::into),
            is_trouble: true,
        };
        let is_muted = |mix| channel.muted || channel.send(mix).muted;
        if voice.is_kept {
            let text = format!("Keeps {}: too many effects", voice.name);
            let why = "Remove some of its effects, and choose the voice again.";
            return Some(trouble(text, Some(why.into())));
        }
        if MixId::ALL.into_iter().all(is_muted) {
            return Some(trouble("Muted".into(), None));
        }
        if let StreamState::Waiting(reason) = stream {
            return Some(trouble("No signal".into(), Some(reason.clone())));
        }
        let text = match kind {
            Kind::Microphone if is_muted(MixId::Microphone) => {
                return Some(trouble("Calls do not hear it".into(), None));
            }
            Kind::Soundboard => "Changes what you and others hear",
            Kind::Others => "Changes how others sound to you",
            Kind::Microphone | Kind::Other => return None,
        };
        Some(Self {
            text: text.into(),
            why: None,
            is_trouble: false,
        })
    }
}

/// A channel, with what is shown of it.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: ChannelId,
    name: SharedString,
    icon: SharedString,
    color: Option<Rgb>,
    is_microphone: bool,
    is_on: bool,
    /// Nobody hears it.
    is_muted: bool,
    hint: Option<Hint>,
}

/// The list. The page tells it when the mixer or the voice changes.
pub struct UsedOn {
    services: Services,
    rows: Vec<Row>,
    /// Those of the channels where the voice is on.
    meters: HashMap<ChannelId, Entity<MeterView>>,
    /// Where the keyboard is.
    cursor: Option<ChannelId>,
    focus: FocusHandle,
    /// The row that the menu keys are for.
    current_row: FocusHandle,
    scroll: ScrollHandle,
    is_live: bool,
    /// Reads the levels meanwhile.
    levels: Option<Task<()>>,
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl UsedOn {
    /// The channels of the mixer as it is now.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            services: Services::global(cx).clone(),
            rows: Vec::new(),
            meters: HashMap::new(),
            cursor: None,
            focus: cx.focus_handle().tab_stop(true),
            current_row: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            is_live: false,
            levels: None,
            renders: 0,
        };
        this.refresh(cx);
        this
    }

    /// Whether there is no channel that could have a voice.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Whether one of them records a microphone.
    pub fn has_microphone(&self) -> bool {
        self.rows.iter().any(|row| row.is_microphone)
    }

    /// Whether the voice is on in a microphone.
    pub fn is_on_microphone(&self) -> bool {
        self.rows.iter().any(|row| row.is_microphone && row.is_on)
    }

    /// The names of the channels where the voice is on.
    pub fn on(&self) -> impl Iterator<Item = &SharedString> {
        let on = self.rows.iter().filter(|row| row.is_on);
        on.map(|row| &row.name)
    }

    /// The meter of a channel where the voice is on.
    pub fn meter(&self, id: ChannelId) -> Option<&Entity<MeterView>> {
        self.meters.get(&id)
    }

    /// Reads the mixer and the voices again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let config = self.services.audio.config().unwrap_or_default();
        let channels = config.channels.iter();
        let channels = channels.filter(|channel| !channel.source.is_outside());
        let rows: Vec<Row> = channels.map(|channel| self.read(channel)).collect();
        if self.rows == rows {
            return;
        }
        self.rows = rows;
        let on = self.rows.iter().filter(|row| row.is_on);
        let on: Vec<(ChannelId, bool)> = on.map(|row| (row.id, row.is_muted)).collect();
        self.meters
            .retain(|id, _| on.iter().any(|(channel, _)| channel == id));
        for (id, is_muted) in on {
            let meter = self.meters.entry(id);
            let meter = meter.or_insert_with(|| cx.new(|_| MeterView::new(Axis::Horizontal)));
            meter.update(cx, |meter, cx| meter.set_dimmed(is_muted, cx));
        }
        self.measure(cx);
        cx.notify();
    }

    fn read(&self, channel: &ChannelConfig) -> Row {
        let audio = &self.services.audio;
        let id = channel.id;
        let route = audio.app_channel(id);
        let kind = match &channel.source {
            source if source.is_split() => Kind::Soundboard,
            SourceConfig::Push { key } if key.starts_with("discord") => Kind::Others,
            _ if route.as_deref() == Some(VOICE_CHAT) => Kind::Others,
            _ if audio.is_microphone(id) => Kind::Microphone,
            _ => Kind::Other,
        };
        let voice = self.services.voice.voice_in(id);
        let hint = voice.as_ref().and_then(|voice| {
            let mixer = audio.mixer().ok();
            let stream = mixer.map(|mixer| mixer.stream_status(Endpoint::Channel(id)).state);
            Hint::of(channel, kind, &stream.unwrap_or_default(), voice)
        });
        Row {
            id,
            name: channel.name.clone().into(),
            icon: match &channel.icon {
                Some(icon) => icon.clone().into(),
                None => "audio-lines".into(),
            },
            color: channel.color,
            is_microphone: kind == Kind::Microphone,
            is_on: voice.is_some(),
            is_muted: channel.muted || MixId::ALL.iter().all(|mix| channel.send(*mix).muted),
            hint,
        }
    }

    /// Shows the levels from now on, or stops.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        self.is_live = live;
        self.measure(cx);
    }

    /// Reads the levels while somebody looks and there is something to show.
    fn measure(&mut self, cx: &mut Context<Self>) {
        if !self.is_live || self.meters.is_empty() {
            self.levels = None;
        } else if self.levels.is_none() {
            let levels = self.services.audio.subscribe_meters();
            self.levels = Some(bridge::deliver(levels, cx, |this, batch, cx| {
                let Some(levels) = batch.last() else { return };
                let now = Instant::now();
                for (id, meter) in &this.meters {
                    let level = levels.channels.iter().find(|(channel, _)| channel == id);
                    let level = level.map(|(_, level)| *level).unwrap_or_default();
                    meter.update(cx, |meter, cx| meter.follow(level, now, cx));
                }
            }));
        }
    }

    fn at(&self) -> usize {
        let at = |id| self.rows.iter().position(|row| row.id == id);
        self.cursor.and_then(at).unwrap_or_default()
    }

    /// Goes to a channel.
    pub fn select(&mut self, id: ChannelId, cx: &mut Context<Self>) {
        self.cursor = Some(id);
        cx.notify();
    }

    /// The same, and scrolls to it. Its name, or none if there is no such channel.
    pub fn show(&mut self, id: ChannelId, cx: &mut Context<Self>) -> Option<SharedString> {
        let at = self.rows.iter().position(|row| row.id == id)?;
        self.select(id, cx);
        self.scroll.scroll_to_item(at);
        Some(self.rows[at].name.clone())
    }

    /// Turns the voice on or off in a channel.
    fn toggle(&mut self, id: ChannelId, cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter().find(|row| row.id == id) else {
            return;
        };
        let result = self.services.voice.set_on(id, !row.is_on);
        report("The voice was not changed", result, &self.services);
        self.refresh(cx);
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let at = self.at();
        let Some(last) = self.rows.len().checked_sub(1) else {
            return;
        };
        let to = match stroke.key.as_str() {
            _ if builtin_keys::TOGGLE_VOICE_THERE.pressed(stroke) => None,
            _ if stroke.modifiers.modified() => return,
            "enter" | "space" => None,
            "up" => Some(at.saturating_sub(1)),
            "down" => Some((at + 1).min(last)),
            "home" => Some(0),
            "end" => Some(last),
            _ => return,
        };
        cx.stop_propagation();
        match to {
            Some(to) => {
                self.show(self.rows[to].id, cx);
            }
            // Once, however long it is held.
            None if event.is_held => {}
            None => self.toggle(self.rows[at].id, cx),
        }
    }

    fn menu(this: &Entity<Self>, menu: PopupMenu, id: ChannelId, cx: &App) -> PopupMenu {
        let is_on = (this.read(cx).rows.iter()).any(|row| row.id == id && row.is_on);
        let key = &builtin_keys::TOGGLE_VOICE_THERE;
        let voice = keyed_item(key.title, key.shown(cx)).checked(is_on);
        menu.item(does(this, voice, move |this, _, cx| this.toggle(id, cx)))
            .item(does(
                this,
                PopupMenuItem::new("Effects"),
                move |this, _, _| {
                    this.services.request(Request::OpenAt {
                        page: MixerPage::ID.into(),
                        part: format!("channel/{id}/effects"),
                    });
                },
            ))
    }

    fn render_row(
        &self,
        index: usize,
        has_keyboard: bool,
        shows_ring: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let row = &self.rows[index];
        let id = row.id;
        let is_current = index == self.at();
        let state = if row.is_on { "on" } else { "off" };
        let label = match &row.hint {
            Some(hint) => format!("{}, voice changer {state}. {}", row.name, hint.text),
            None => format!("{}, voice changer {state}", row.name),
        };
        let hint = row.hint.clone().map(|hint| {
            let color = match hint.is_trouble {
                true => tokens.danger,
                false => tokens.text_tertiary,
            };
            let line = note(hint.text, cx).text_color(color);
            div()
                .id("hint")
                .test_support()
                .when_some(hint.why, |this, why| {
                    this.steady_tooltip(move |window, cx| {
                        Tooltip::new(why.clone()).build(window, cx)
                    })
                })
                .child(line)
        });
        let color = match row.is_on {
            true => shown_color(row.color, cx),
            false => tokens.text_tertiary,
        };
        let content = div()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .h(u(24.0))
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(
                        div()
                            .map(|this| match row.is_on {
                                true => this.flex_none().max_w(relative(0.6)),
                                false => this.flex_1(),
                            })
                            .min_w_0()
                            .child(Name::new("name", row.name.clone())),
                    )
                    .children(
                        (self.meters.get(&id))
                            .map(|meter| div().flex_1().min_w(u(32.0)).child(meter.clone())),
                    ),
            )
            .children(hint);
        let ring = tokens.accent;
        row_frame(
            div()
                .id(("used-on", id.0))
                .role(Role::ListBoxOption)
                .aria_label(label)
                .aria_selected(is_current)
                .aria_position_in_set(index + 1)
                .aria_size_of_set(self.rows.len()),
            is_current && has_keyboard,
            tokens,
        )
        .test_support()
        .when(is_current && shows_ring, |this| this.border_color(ring))
        .w_full()
        .flex_none()
        .flex()
        .items_start()
        .gap(u(10.0))
        .px(u(ROW_INSET - 1.0))
        .py(u(5.0))
        .text_size(u(text::BODY))
        .line_height(u(20.0))
        .text_color(match row.is_on {
            true => tokens.text,
            false => tokens.text_secondary,
        })
        .child(
            Switch::new(("voice-of", id.0))
                .small()
                .checked(row.is_on)
                .tab_stop(false)
                .accessibility_label(format!("{}, voice changer", row.name))
                .on_click(cx.listener(move |this, _: &bool, window, cx| {
                    this.focus.focus(window, cx);
                    this.select(id, cx);
                    this.toggle(id, cx);
                })),
        )
        .child(
            div()
                .h(u(24.0))
                .flex_none()
                .flex()
                .items_center()
                .child(icon(&row.icon, 16.0, color)),
        )
        .child(content)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.focus.focus(window, cx);
            this.select(id, cx);
        }))
        .entry_menu_of(
            cx.weak_entity(),
            is_current.then_some(&self.current_row),
            move |this, window, cx| {
                this.focus.focus(window, cx);
                this.select(id, cx);
            },
            move |this, menu, _, cx| Self::menu(this, menu, id, cx),
        )
    }

    /// Where a microphone is missing, which most people want to change the voice of.
    fn render_missing(cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .items_start()
            .gap(u(8.0))
            .px(u(SIDE))
            .py(u(12.0))
            .border_t_1()
            .border_color(cx.tokens().separator)
            .child(note(
                "No channel records a microphone. Add yours in the Mixer to change your own voice.",
                cx,
            ))
            .child(open_mixer(Weight::Side, cx))
    }
}

/// Leads to where channels are added.
pub fn open_mixer(weight: Weight, cx: &App) -> impl IntoElement + use<> {
    page_action("open-mixer", "Open Mixer", None, weight, false, cx).on_click(|_, _, cx| {
        Services::global(cx).request(Request::OpenPage(MixerPage::ID.into()));
    })
}

impl Render for UsedOn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let has_keyboard = self.focus.is_focused(window);
        let shows_ring = has_keyboard && window.last_input_was_keyboard();
        let rows: Vec<_> = (0..self.rows.len())
            .map(|index| self.render_row(index, has_keyboard, shows_ring, cx))
            .collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .pt(u(4.0))
                    .px(u(SIDE - ROW_INSET))
                    .child(SectionHeader::new("Used on")),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("used-on")
                            .role(Role::ListBox)
                            .aria_label("Channels that use the voice")
                            .test_support()
                            .track_focus(&self.focus)
                            .entry_menus(&self.current_row)
                            .on_key_down(cx.listener(Self::on_key))
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(u(SIDE - ROW_INSET))
                            .pb(u(8.0))
                            .children(rows),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .when(!self.has_microphone(), |this| {
                this.child(Self::render_missing(cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_channel_says_only_what_matters() {
        let robot = ChannelVoice {
            name: "Robot".into(),
            is_kept: false,
        };
        let channel = ChannelConfig::new("Game", SourceConfig::default_input());
        let waiting = StreamState::Waiting("unplugged".into());
        let idle = StreamState::Idle;
        let text = |channel: &ChannelConfig, kind, stream: &StreamState, voice: &ChannelVoice| {
            let hint = Hint::of(channel, kind, stream, voice);
            hint.map(|hint| (hint.text.to_string(), hint.is_trouble))
        };
        let of = |kind| text(&channel, kind, &idle, &robot);
        assert_eq!(of(Kind::Other), None);
        let said = |text: &str, is_trouble| Some((text.to_owned(), is_trouble));
        assert_eq!(
            of(Kind::Soundboard),
            said("Changes what you and others hear", false)
        );
        assert_eq!(
            of(Kind::Others),
            said("Changes how others sound to you", false)
        );

        let mut own = channel.clone();
        own.to_microphone = true;
        assert_eq!(text(&own, Kind::Microphone, &idle, &robot), None);
        own.to_microphone = false;
        let alone = text(&own, Kind::Microphone, &idle, &robot);
        assert_eq!(alone, said("Calls do not hear it", true));
        // Of a game nobody expects it.
        assert_eq!(text(&own, Kind::Other, &idle, &robot), None);

        assert_eq!(
            text(&channel, Kind::Others, &waiting, &robot),
            said("No signal", true)
        );
        let mut muted = channel.clone();
        muted.muted = true;
        assert_eq!(
            text(&muted, Kind::Others, &waiting, &robot),
            said("Muted", true)
        );
        let ghost = ChannelVoice {
            name: "Ghost".into(),
            is_kept: true,
        };
        assert_eq!(
            text(&muted, Kind::Other, &idle, &ghost),
            said("Keeps Ghost: too many effects", true)
        );
    }
}
