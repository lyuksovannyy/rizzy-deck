//! The lists of what can be added to the scene and to its sound.
//!
//! Either takes the place of the list it adds to. It is one stop for Tab, the arrow keys go
//! through it, Enter adds, and Escape goes back.

use super::sources::{Place, is_voice};
use super::text::{kind_icon, source_icon};
use super::widgets::{
    Lead, Row, Tone, commands, copy_button, hint, icon_button, line, list_focus, note, reveal,
};
use super::{RecorderPage, Tab, View};
use crate::services::{Media, MediaSource, Request, Services};
use crate::system::permissions;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{SectionHeader, icon, step};
use deck_capture::PickTarget;
use deck_core::media::{SourceId, SourceKind};
use deck_core::settings::Section as _;
use deck_macos::Permission;
use deck_recorder::{FrameRate, SourceSpec, TestPattern, TextSource};
use deck_sunbird::protocol::{SourceType, TapState, parse_source_id};
use deck_sunbird::{Status, SunbirdSettings};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;

use super::widgets::Titled as _;

/// Installs the plugin. It is never run for the user.
pub const PLUGIN_COMMAND: &str = "sunbird-plugin/scripts/install.sh";

/// The keyboard in these lists.
pub struct Adder {
    /// The open list.
    pub list: FocusHandle,
    /// The buttons that open them.
    pub source_button: FocusHandle,
    pub audio_button: FocusHandle,
    /// The entry the keys are at; the first one if it is not there.
    at: Option<SharedString>,
    must_show: bool,
}

impl Adder {
    pub fn new(cx: &mut App) -> Self {
        Self {
            list: list_focus(cx),
            source_button: cx.focus_handle(),
            audio_button: cx.focus_handle(),
            at: None,
            must_show: false,
        }
    }
}

/// What an entry does.
#[derive(Clone)]
enum Add {
    /// Asks for a file.
    Image,
    Item(SourceSpec, String, Place),
    /// One that the user picks in a dialog of the desktop. Each needs an id of its own.
    Picked(PickTarget),
    Track(SourceId, String),
}

struct Entry {
    id: SharedString,
    row: Row,
    /// Tells a camera and a stream of the same person apart.
    kind: Option<&'static str>,
    add: Add,
}

impl Entry {
    fn new(
        id: impl Into<SharedString>,
        lead: Lead,
        title: impl Into<SharedString>,
        add: Add,
    ) -> Self {
        Self {
            id: id.into(),
            row: Row::new(lead, title),
            kind: None,
            add,
        }
    }

    fn about(mut self, about: impl Into<SharedString>) -> Self {
        self.row.about = about.into();
        self
    }
}

enum Line {
    Title(&'static str),
    Entry(Box<Entry>),
    Note(AnyElement),
}

impl From<Entry> for Line {
    fn from(entry: Entry) -> Self {
        Self::Entry(Box::new(entry))
    }
}

impl RecorderPage {
    /// Opens the page's list of things to add.
    pub fn open_add_source(&mut self, cx: &mut Context<Self>) {
        self.open_tab(Tab::Sources, cx);
        self.media().refresh();
        self.adding = true;
        self.start_adding(cx);
    }

    pub(super) fn open_add_audio(&mut self, cx: &mut Context<Self>) {
        self.audio.adding = true;
        self.start_adding(cx);
    }

    fn start_adding(&mut self, cx: &mut Context<Self>) {
        self.adder.at = None;
        self.adder.must_show = true;
        self.list_sources(cx);
        self.sync_stage(cx);
        let list = self.adder.list.clone();
        self.focus_on(&list, cx);
    }

    /// Goes back to the list without having added anything.
    pub(super) fn stop_adding(&mut self, cx: &mut Context<Self>) {
        let button = if self.audio.adding {
            self.adder.audio_button.clone()
        } else {
            self.adder.source_button.clone()
        };
        self.adding = false;
        self.audio.adding = false;
        self.sync_stage(cx);
        self.focus_on(&button, cx);
    }

    fn lines(&mut self, cx: &mut Context<Self>) -> Vec<Line> {
        if self.audio.adding {
            self.audio_lines(cx)
        } else {
            self.source_lines(cx)
        }
    }

    fn add(&mut self, add: Add, cx: &mut Context<Self>) {
        match add {
            Add::Image => return self.add_image(cx),
            Add::Item(source, name, place) => self.add_item(source, &name, place, cx),
            Add::Picked(target) => {
                let id = Media::new_picker_id(target);
                let (source, name) = match target {
                    PickTarget::Window => {
                        let title = String::new();
                        (SourceSpec::Window { id, title }, "Window")
                    }
                    _ => (SourceSpec::Display { id }, "Screen"),
                };
                self.add_item(source, name, Place::Full, cx);
            }
            Add::Track(id, name) => return self.add_track(id, name, cx),
        }
        let items = self.items_focus.clone();
        self.focus_on(&items, cx);
    }

    fn adder_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.modified() {
            return;
        }
        if matches!(key, "escape" | "backspace") {
            cx.stop_propagation();
            self.stop_adding(cx);
            return;
        }
        let lines = self.lines(cx);
        let mut entries: Vec<Entry> = lines
            .into_iter()
            .filter_map(|line| match line {
                Line::Entry(entry) => Some(*entry),
                _ => None,
            })
            .collect();
        let at = &self.adder.at;
        let at = entries
            .iter()
            .position(|entry| Some(&entry.id) == at.as_ref());
        let at = at.unwrap_or(0);
        if matches!(key, "enter" | "space") && at < entries.len() {
            cx.stop_propagation();
            self.add(entries.swap_remove(at).add, cx);
        } else if !matches!(key, "left" | "right")
            && let Some(to) = step(key, Some(at), entries.len())
        {
            cx.stop_propagation();
            self.adder.at = Some(entries.swap_remove(to).id);
            self.adder.must_show = true;
            cx.notify();
        }
    }

    /// The open list, with its title above it.
    pub(super) fn render_adder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Vec<AnyElement>) {
        let lines = self.lines(cx);
        let mut first = None;
        let mut is_there = false;
        for line in &lines {
            if let Line::Entry(entry) = line {
                first.get_or_insert_with(|| entry.id.clone());
                is_there |= Some(&entry.id) == self.adder.at.as_ref();
            }
        }
        if !is_there {
            self.adder.at = first;
        }
        let must_show = std::mem::take(&mut self.adder.must_show);
        let has_keys = self.adder.list.is_focused(window);
        let has_ring = has_keys && window.last_input_was_keyboard();
        let scroll = self.panel_scroll();
        let is_audio = self.audio.adding;
        let rows = lines.into_iter().map(|line| match line {
            Line::Title(title) => SectionHeader::new(title).into_any_element(),
            Line::Note(note) => div().pb(u(4.0)).child(note).into_any_element(),
            Line::Entry(entry) => {
                let Entry {
                    id,
                    mut row,
                    kind,
                    add,
                } = *entry;
                let is_at = self.adder.at.as_ref() == Some(&id);
                row.is_selected = is_at && has_keys;
                row.has_ring = is_at && has_ring;
                let color = cx.tokens().text_secondary;
                let kind = kind.map(|kind| icon(kind, 14.0, color).into_any_element());
                let row = row
                    .render(id, kind, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.add(add.clone(), cx)));
                if is_at && must_show {
                    reveal(row, &scroll).into_any_element()
                } else {
                    row.into_any_element()
                }
            }
        });
        let rows: Vec<AnyElement> = rows.collect();
        let (id, title, back) = if is_audio {
            ("add-audio-list", "Add audio", "Back to the tracks")
        } else {
            ("add-source-list", "Add a source", "Back to the sources")
        };
        let list = div()
            .id(id)
            .role(Role::ListBox)
            .aria_label(title)
            .test_support()
            .track_focus(&self.adder.list)
            .w_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event, _, cx| this.adder_key(event, cx)))
            .children(rows);
        let head = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(40.0))
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        icon_button("add-back", "arrow-left", back, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.stop_adding(cx))),
                    )
                    .child(title),
            )
            .child(line(cx));
        (Some(head.into_any_element()), vec![list.into_any_element()])
    }

    /// Everything that can be added to the scene.
    fn source_lines(&mut self, cx: &mut Context<Self>) -> Vec<Line> {
        let mut lines = Vec::new();
        if self.media().screens_denied() {
            lines.push(Line::Title("Screens and windows"));
            lines.push(Line::Note(self.render_screen_permission(cx)));
        }
        for (title, kind) in [
            ("Screens", SourceKind::Display),
            ("Windows", SourceKind::Window),
            ("Cameras", SourceKind::Camera),
        ] {
            let of_kind = self.listed.iter().filter(|source| source.info.kind == kind);
            let entries: Vec<Line> = of_kind.map(|source| capture(source).into()).collect();
            if entries.is_empty() && kind != SourceKind::Camera {
                continue;
            }
            lines.push(Line::Title(title));
            if entries.is_empty() {
                lines.push(Line::Note(hint("No camera is connected.", cx)));
            }
            lines.extend(entries);
        }
        lines.push(Line::Title("Discord"));
        self.add_people(&mut lines, cx);
        lines.push(Line::Title("Other"));
        let text = SourceSpec::Text(TextSource {
            text: "Text".into(),
            size: 96,
            ..TextSource::default()
        });
        let accent = crate::theme::to_rgb(cx.tokens().accent);
        let color = SourceSpec::Color { color: accent };
        let pattern = SourceSpec::TestPattern {
            pattern: TestPattern::Bars,
            width: 1280,
            height: 720,
            fps: FrameRate::FPS_30,
        };
        let other = |id: &'static str, source: SourceSpec, name: &'static str, place| {
            let lead = Lead::Icon(source_icon(&source));
            Entry::new(id, lead, name, Add::Item(source, name.into(), place))
        };
        lines.extend([
            Entry::new(
                "add-image",
                Lead::Icon("image"),
                "Image\u{2026}",
                Add::Image,
            )
            .about("PNG, JPEG, WebP")
            .into(),
            other("add-text", text, "Text", Place::Middle).into(),
            other("add-color", color, "Color", Place::Middle)
                .about("A plain area")
                .into(),
            other("add-pattern", pattern, "Test pattern", Place::Full)
                .about("Moving bars")
                .into(),
        ]);
        lines
    }

    /// How to get the screens and windows that macOS keeps from us.
    fn render_screen_permission(&self, cx: &mut Context<Self>) -> AnyElement {
        let allow = Button::new("allow-screens")
            .primary()
            .small()
            .title("Allow screen recording")
            .on_click(cx.listener(|this, _, _, cx| this.allow_screens(cx)));
        let restart = Button::new("restart-for-screens")
            .outline()
            .small()
            .title("Restart Rizzy Deck")
            .on_click(|_, _, cx| Services::global(cx).request(Request::Restart));
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(u(8.0))
            .child(allow)
            .child(restart);
        note(
            "screen-permission",
            Tone::Info,
            "macOS hides screens and windows until you allow Rizzy Deck to record them.",
            Some(
                "Turn on Rizzy Deck in the settings that open, then restart it. Until then macOS \
                 does not apply your choice."
                    .into(),
            ),
            Some(buttons.into_any_element()),
            cx,
        )
    }

    /// Asks macOS, which also enters the application into the list, and shows that list.
    fn allow_screens(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.media().request_screens() {
            let services = Services::global(cx);
            (services.notify).error("macOS was not asked for the permission", error);
            return;
        }
        permissions::open_settings(Permission::ScreenRecording, cx);
    }

    /// The cameras and streams of a call, or why there are none.
    fn add_people(&mut self, lines: &mut Vec<Line>, cx: &mut Context<Self>) {
        if let Some(explanation) = self.render_discord_problem(cx) {
            lines.push(Line::Note(explanation));
            return;
        }
        if self.call.is_none() {
            let text = "Join a voice call in Discord. Its cameras and streams are listed here.";
            lines.push(Line::Note(hint(text, cx)));
            return;
        }
        if let Ok(tap) = self.media().discord().tap() {
            let text = match tap.state {
                TapState::NeedsRestart => {
                    Some("Discord has to be restarted before its pictures can be shown.")
                }
                TapState::AudioOnly => Some("Only voices can be had from this version of Discord."),
                TapState::Unsupported => {
                    Some("This version of Discord is not supported by the plugin.")
                }
                _ => None,
            };
            if let Some(text) = text {
                let more = Some(SharedString::from(tap.message)).filter(|more| !more.is_empty());
                let note = note("discord-tap", Tone::Problem, text, more, None, cx);
                lines.push(Line::Note(note));
            }
        }
        let mut any = false;
        for person in self.people.clone() {
            for (kind, is_on) in [
                (SourceType::Camera, person.camera),
                (SourceType::Stream, person.streaming),
            ] {
                // The user's own camera and screen are better taken directly.
                if !is_on || person.is_self {
                    continue;
                }
                any = true;
                let user_id = person.user_id.clone();
                let (what, spec, place) = if kind == SourceType::Camera {
                    let spec = SourceSpec::DiscordCamera { user_id };
                    ("camera", spec, Place::Corner)
                } else {
                    let spec = SourceSpec::DiscordStream { user_id };
                    ("stream", spec, Place::Full)
                };
                let name = format!("{}\u{2019}s {what}", person.name);
                let picture = self.avatars.get(&person.avatar_url);
                let sign = source_icon(&spec);
                let mut entry = Entry::new(
                    format!("add-discord-{}-{what}", person.user_id),
                    Lead::Person(person.name.clone(), picture),
                    name.clone(),
                    Add::Item(spec, name, place),
                );
                entry.kind = Some(sign);
                lines.push(entry.into());
            }
        }
        if !any {
            let text = "Nobody in the call shares a camera or a screen right now.";
            lines.push(Line::Note(hint(text, cx)));
        }
    }

    /// The mixes, channels and voices that are not in the recording yet.
    fn audio_lines(&mut self, cx: &mut Context<Self>) -> Vec<Line> {
        let has = |id: &SourceId| self.setup.audio.iter().any(|track| track.source_id == *id);
        let free: Vec<_> = (self.listed.iter())
            .filter(|source| source.audio && !has(&source.info.id))
            .cloned()
            .collect();
        let mut lines = vec![Line::Title("Mixer")];
        for source in &free {
            let info = &source.info;
            if parse_source_id(info.id.as_str()).is_none() {
                let add = Add::Track(info.id.clone(), info.name.clone());
                let lead = Lead::Icon(kind_icon(info.kind));
                let entry = Entry::new(format!("add-{}", info.id), lead, info.name.clone(), add);
                lines.push(entry.about(info.detail.clone()).into());
            }
        }
        if lines.len() == 1 {
            let text = "Every mix and channel of the mixer is in the recording.";
            lines.push(Line::Note(hint(text, cx)));
        }
        lines.push(Line::Title("Discord"));
        if let Some(explanation) = self.render_discord_problem(cx) {
            lines.push(Line::Note(explanation));
            return lines;
        }
        if self.call.is_none() {
            let text = "Join a voice call in Discord. Everybody\u{2019}s voice is listed here.";
            lines.push(Line::Note(hint(text, cx)));
            return lines;
        }
        let before = lines.len();
        for source in &free {
            let id = &source.info.id;
            let Some((user, kind)) = parse_source_id(id.as_str()) else {
                continue;
            };
            let mut people = self.people.iter();
            let Some(person) = people.find(|person| person.user_id == user).cloned() else {
                continue;
            };
            if kind == SourceType::Stream && !person.streaming {
                continue;
            }
            let name = if is_voice(id.as_str()) {
                person.name.clone()
            } else {
                format!("{}\u{2019}s stream", person.name)
            };
            let picture = self.avatars.get(&person.avatar_url);
            let mut entry = Entry::new(
                format!("add-{id}"),
                Lead::Person(person.name, picture),
                name.clone(),
                Add::Track(id.clone(), name),
            );
            entry.kind = Some(kind_icon(source.info.kind));
            lines.push(entry.into());
        }
        if lines.len() == before {
            let text = "Every voice of the call is in the recording.";
            lines.push(Line::Note(hint(text, cx)));
        }
        lines
    }

    /// What keeps the sources of Discord away, if something does.
    fn render_discord_problem(&self, cx: &App) -> Option<AnyElement> {
        let id = "discord-problem";
        let explanation = match self.media().discord().status() {
            Ok(Status::Connected { .. }) => return None,
            Ok(Status::Incompatible { message }) => note(
                id,
                Tone::Problem,
                "The Sunbird plugin does not fit this version of rizzy-deck.",
                Some(message.into()),
                None,
                cx,
            ),
            Ok(Status::Searching { .. }) => note(
                id,
                Tone::Info,
                "Voices, cameras and streams of a call come from the Sunbird plugin, which is not \
                 connected.",
                None,
                Some(plugin_steps(cx)),
                cx,
            ),
            Err(crate::services::ServiceError::Off(_)) => {
                let open = Button::new("discord-settings")
                    .outline()
                    .small()
                    .title("Open Discord settings")
                    .on_click(|_, _, cx| {
                        let setting = format!("{}.enabled", SunbirdSettings::NAME);
                        Services::global(cx).request(Request::OpenSetting(Some(setting)));
                    });
                let open = div().flex().child(open).into_any_element();
                let text = "Discord sources are off.";
                note(id, Tone::Info, text, None, Some(open), cx)
            }
            Err(crate::services::ServiceError::Starting(_)) => {
                hint("Connecting to Discord\u{2026}", cx)
            }
            Err(crate::services::ServiceError::Unavailable { problem, fix, .. }) => {
                let fix = fix.map(SharedString::from);
                note(id, Tone::Problem, problem, fix, None, cx)
            }
            Err(crate::services::ServiceError::Stopped(_)) => hint(
                "Discord sources have stopped. Restart rizzy-deck to use them.",
                cx,
            ),
        };
        Some(explanation)
    }

    /// Whether the open list is about sound.
    pub(super) fn is_adding(&self) -> bool {
        self.view == View::Studio
            && match self.tab {
                Tab::Sources => self.adding,
                Tab::Audio => self.audio.adding,
                Tab::Output | Tab::Properties => false,
            }
    }
}

/// What the plugin cannot do on this system, to say it before the user installs it.
fn plugin_limit(os: &str, arch: &str) -> Option<&'static str> {
    // As in the module `tap` of deck-sunbird-native.
    if (os, arch) == ("linux", "x86_64") {
        return None;
    }
    Some(
        "On this system the plugin only tells who is in the call. It can pass on voices, cameras \
         and streams on 64-bit Linux PCs so far. To record a call here, add the window of Discord as \
         a source, and its sound through a channel of the mixer.",
    )
}

fn plugin_steps(cx: &App) -> AnyElement {
    let weak = cx.tokens().text_secondary;
    let limit = plugin_limit(std::env::consts::OS, std::env::consts::ARCH);
    let number = |number: &'static str, step: &'static str| {
        div()
            .w_full()
            .flex()
            .gap(u(8.0))
            .text_color(weak)
            .child(div().w(u(12.0)).flex_none().child(number))
            .child(div().flex_1().min_w_0().child(step))
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(u(8.0))
        .text_size(u(text::SMALL))
        .children(limit.map(|limit| div().w_full().child(limit)))
        .child(number("1.", "Run this in the folder of rizzy-deck."))
        .child(commands([PLUGIN_COMMAND.into()], cx))
        .child(div().flex().child(copy_button(
            "copy-plugin",
            "Copy command",
            PLUGIN_COMMAND.to_owned(),
            cx,
        )))
        .child(number("2.", "Reload the plugins in Discord."))
        .child(number(
            "3.",
            "Allow \u{201c}Rizzy Deck Passthrough\u{201d} to run native code.",
        ))
        .into_any_element()
}

/// A screen, window or camera.
fn capture(source: &MediaSource) -> Entry {
    let info = &source.info;
    let (id, name) = (info.id.clone(), info.name.clone());
    let entry_id = format!("add-{id}");
    let lead = Lead::Icon(kind_icon(info.kind));
    if Media::is_picker(&id) {
        // The list has only these two entries where the desktop does the choosing.
        let (title, target) = match info.kind {
            SourceKind::Window => ("Choose a window\u{2026}", PickTarget::Window),
            _ => ("Choose a screen\u{2026}", PickTarget::Display),
        };
        return Entry::new(entry_id, lead, title, Add::Picked(target));
    }
    let (spec, place) = match info.kind {
        SourceKind::Window => {
            let title = name.clone();
            (SourceSpec::Window { id, title }, Place::Full)
        }
        SourceKind::Camera => (SourceSpec::Camera { id }, Place::Corner),
        _ => (SourceSpec::Display { id }, Place::Full),
    };
    let add = Add::Item(spec, name.clone(), place);
    Entry::new(entry_id, lead, name, add).about(info.detail.clone())
}

#[cfg(test)]
mod tests {
    use super::plugin_limit;

    #[test]
    fn the_limits_of_the_plugin_are_told_before_it_is_installed() {
        assert_eq!(plugin_limit("linux", "x86_64"), None);
        for (os, arch) in [
            ("linux", "aarch64"),
            ("macos", "aarch64"),
            ("windows", "x86_64"),
        ] {
            assert!(plugin_limit(os, arch).is_some(), "{os} {arch}");
        }
    }
}
