//! Split mode: what is recorded apart, and how each file is doing.
//!
//! The main area has everything that can be ticked, pictures and sounds, with a filter above it. Every
//! group of it is one stop for Tab, with the arrow keys inside. The column at the left has what was
//! ticked with the name of its file, and while it is recorded the state of every file.

use super::RecorderPage;
use super::inspector::rate_options;
use super::meters::MeterView;
use super::output::free_name;
use super::sharing::Offer;
use super::sources::ask_tip;
use super::studio::{BAR, is_stacked, keyed_item, main_width};
use super::text::{
    bytes, clock, count, frames_lost, kind_icon, measured, sentence, skipped, source_icon,
};
use super::thumbs::Thumb;
use super::undo::Gone;
use super::widgets::{
    Align, FocusRows, Lead, PANEL_INSET, ROW_WITH_DETAIL, Row, Titled as _, bring, check_box,
    choice, hint, icon_button, list_focus,
};
use crate::builtin_keys;
use crate::services::{Audio, Media, MediaSource, Sharing, is_matched, split_source};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    DISABLED, EntryMenu as _, EntryMenus as _, ROW_INSET, SearchField, SectionHeader,
    SteadyTooltip as _, does, icon, keyed_danger,
};
use deck_capture::PickTarget;
use deck_core::media::{SourceId, SourceKind};
use deck_recorder::{
    IsoMedia, IsoSource, NameContext, RecorderMode, SplitRules, SplitSetup, TrackHealth,
    TrackSource, TrackState, expand_template,
};
use deck_sunbird::protocol::parse_source_id;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;

/// The least width of a card with a picture, in design pixels.
const CARD: f32 = 164.0;
/// The ring of the keyboard around a card, with the space between the two.
const RING: f32 = 4.0;
/// Space between the rings of two cards.
const GAP: f32 = 4.0;
/// What a card has below its picture, with its borders.
const CAPTION: f32 = 46.0;
/// The width of a meter in a row.
const METER: f32 = 72.0;

/// The two parts of the picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Video,
    Audio,
}

/// What stands together in the picker, and is one stop for Tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    /// Screens and windows that are chosen in a dialog of the desktop.
    Asked,
    Screens,
    Windows,
    Cameras,
    Applications,
    Inputs,
    Desktop,
    Mixes,
    Channels,
}

impl Group {
    const ALL: [Self; 9] = [
        Self::Asked,
        Self::Screens,
        Self::Windows,
        Self::Cameras,
        Self::Applications,
        Self::Inputs,
        Self::Desktop,
        Self::Mixes,
        Self::Channels,
    ];

    /// Where a source belongs.
    fn of(id: &SourceId, kind: SourceKind) -> Self {
        match kind {
            _ if Media::is_picker(id) => Self::Asked,
            SourceKind::Display => Self::Screens,
            SourceKind::Window => Self::Windows,
            SourceKind::Camera => Self::Cameras,
            _ if Audio::is_app(id) => Self::Applications,
            _ if Audio::is_apart(id) => Self::Inputs,
            _ if Media::is_desktop_sound(id) => Self::Desktop,
            _ if Audio::is_channel(id) => Self::Channels,
            _ => Self::Mixes,
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Asked => "Screens and windows",
            Self::Screens => "Screens",
            Self::Windows => "Windows",
            Self::Cameras => "Cameras",
            Self::Applications => "Applications",
            Self::Inputs => "Microphones and inputs",
            Self::Desktop => "Desktop",
            Self::Mixes => "Mixes",
            Self::Channels => "Mixer channels",
        }
    }

    const fn is_video(self) -> bool {
        matches!(
            self,
            Self::Asked | Self::Screens | Self::Windows | Self::Cameras
        )
    }
}

/// What this part of the page keeps between two frames.
pub struct Split {
    thumbs: HashMap<SourceId, Entity<Thumb>>,
    meters: HashMap<SourceId, Entity<MeterView>>,
    scroll: ScrollHandle,
    rows: FocusRows,
    filter: Entity<InputState>,
    groups: Vec<(Group, FocusHandle)>,
    /// Where the keys are in each group and in the list of what was ticked, for the menus there.
    current: HashMap<Group, FocusHandle>,
    current_chosen: FocusHandle,
    /// Where the keys are in each group; at the first one if it is not there.
    at: HashMap<Group, SourceId>,
    /// The group that had the keyboard when it was drawn last.
    had_keys: Option<Group>,
    /// Where the keys are has to come into view.
    reveal: bool,
    jump: Option<Part>,
    /// The list of what was ticked, and the row the keys are at.
    chosen: FocusHandle,
    chosen_at: usize,
    renaming: Option<SourceId>,
    name: Entity<InputState>,
    /// Gets a name as soon as it is drawn.
    pub(super) rename_next: Option<SourceId>,
}

impl Split {
    pub fn new(window: &mut Window, cx: &mut Context<RecorderPage>) -> Self {
        let filter = SearchField::state("sources", window, cx);
        cx.observe(&filter, |_, _, cx| cx.notify()).detach();
        let name = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe(&name, |page, field, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let name = field.read(cx).value().trim().to_owned();
                let is_done = page.split.renaming.is_some();
                page.finish_naming(Some(name), cx);
                if is_done && matches!(event, InputEvent::PressEnter { .. }) {
                    let list = page.split.chosen.clone();
                    page.focus_on(&list, cx);
                }
            }
        })
        .detach();
        Self {
            thumbs: HashMap::new(),
            meters: HashMap::new(),
            scroll: ScrollHandle::new(),
            rows: FocusRows::default(),
            filter,
            groups: Group::ALL.map(|group| (group, list_focus(cx))).into(),
            current: HashMap::from(Group::ALL.map(|group| (group, cx.focus_handle()))),
            current_chosen: cx.focus_handle(),
            at: HashMap::new(),
            had_keys: None,
            reveal: false,
            jump: None,
            chosen: list_focus(cx),
            chosen_at: 0,
            renaming: None,
            name,
            rename_next: None,
        }
    }

    fn focus_of(&self, group: Group) -> Option<&FocusHandle> {
        let mut groups = self.groups.iter();
        groups
            .find(|(other, _)| *other == group)
            .map(|(_, focus)| focus)
    }
}

/// A line of the picker.
enum Line {
    /// With buttons that Tab goes to.
    Controls(AnyElement),
    /// Something that looks after its own keys, or has none.
    Other(AnyElement),
}

/// Something that can have a file of its own.
#[derive(Debug, Clone, PartialEq)]
struct Pick {
    source: IsoSource,
    id: SourceId,
    kind: SourceKind,
    about: String,
    is_chosen: bool,
    /// A rule has it recorded without being chosen.
    is_matched: bool,
    /// It was chosen, and is not there now.
    is_missing: bool,
}

impl Pick {
    const fn is_on(&self) -> bool {
        self.is_chosen || self.is_matched
    }

    fn group(&self) -> Group {
        Group::of(&self.id, self.kind)
    }

    /// Whether it has this in its name, or in that of its application.
    fn fits(&self, filter: &str) -> bool {
        let has = |text: &str| text.to_lowercase().contains(filter);
        filter.is_empty() || has(&self.source.name) || has(&self.about)
    }
}

fn kind_of(source: &IsoSource) -> SourceKind {
    match &source.media {
        IsoMedia::Video { source, .. } => source.kind(),
        IsoMedia::Audio { kind, .. } => *kind,
    }
}

/// Everything that can be ticked, in the order of the list, and what was ticked and is not in it.
fn picks(listed: &[MediaSource], split: &SplitSetup) -> Vec<Pick> {
    let mut picks: Vec<Pick> = Vec::new();
    for media in listed {
        let id = &media.info.id;
        // Those are chosen in a dialog of the desktop, and voices of a call are for the other mode.
        if (media.video && Media::is_picker(id)) || parse_source_id(id.as_str()).is_some() {
            continue;
        }
        let Some(source) = split_source(media) else {
            continue;
        };
        let known = split.sources.iter().find(|other| other.id() == Some(id));
        picks.push(Pick {
            is_chosen: known.is_some_and(|known| !split.is_off(known)),
            // The name it was given then, which a window may have changed since.
            source: known.cloned().unwrap_or(source),
            id: id.clone(),
            kind: media.info.kind,
            about: media.info.detail.clone(),
            is_matched: is_matched(&split.rules, media),
            is_missing: false,
        });
    }
    for source in &split.sources {
        let Some(id) = source.id() else { continue };
        if picks.iter().any(|pick| pick.id == *id) {
            continue;
        }
        picks.push(Pick {
            source: source.clone(),
            id: id.clone(),
            kind: kind_of(source),
            about: String::new(),
            is_chosen: !split.is_off(source),
            is_matched: false,
            is_missing: !Media::is_picker(id),
        });
    }
    picks
}

/// The applications of these windows, each once, in the order of the list.
fn applications(windows: &[Pick]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for window in windows {
        if !window.about.is_empty() && !found.contains(&window.about) {
            found.push(window.about.clone());
        }
    }
    found
}

/// What the next recording will have, and whether that is nothing. What a rule has found is counted
/// with what was ticked: both have the same tick.
fn plan(videos: usize, sounds: usize, has_rules: bool) -> (String, bool) {
    let mut parts = Vec::new();
    if videos > 0 {
        parts.push(count(videos, "video"));
    }
    if sounds > 0 {
        parts.push(count(sounds, "sound"));
    }
    let parts = parts.join(" and ");
    match (parts.is_empty(), has_rules) {
        (true, false) => ("Nothing is ticked yet".into(), true),
        (true, true) => ("Records what your rules find".into(), false),
        (false, true) => (format!("Records {parts}, and new ones by rule"), false),
        (false, false) => (format!("Records {parts}"), false),
    }
}

/// How a file is doing, in a word.
const fn health(track: &TrackState) -> &'static str {
    match track.health {
        TrackHealth::Waiting => "Waiting",
        TrackHealth::Recording => "Recording",
        TrackHealth::Interrupted => "Ended",
        TrackHealth::Failed => "Failed",
    }
}

fn track_icon(track: &TrackState) -> &'static str {
    match &track.source {
        Some(TrackSource::Video { spec, .. }) => source_icon(spec),
        Some(TrackSource::Audio { .. }) => track
            .kind
            .map_or("volume-2", |kind| super::text::track_kind(kind).0),
        None => "clapperboard",
    }
}

impl RecorderPage {
    /// Whether the page is about split mode. A running recording keeps the mode it began in.
    pub(super) fn is_split(&self) -> bool {
        let mode = if self.is_recording() {
            self.state.mode
        } else {
            self.setup.mode
        };
        mode == RecorderMode::Split
    }

    /// Records scenes, or everything apart, from now on.
    pub fn set_mode(&mut self, mode: RecorderMode, cx: &mut Context<Self>) {
        if self.is_recording() || self.setup.mode == mode {
            return;
        }
        self.edit_setup(|setup| setup.mode = mode, cx);
        // Beside the column there is no such tab, and what is ticked is shown.
        self.tab = match mode {
            RecorderMode::Split => super::Tab::Choose,
            RecorderMode::Standard => super::Tab::Sources,
        };
        self.adding = false;
        self.audio.adding = false;
        self.output.is_choosing = false;
        self.side_scroll.set_offset(Point::default());
        self.media().refresh();
        self.follow_view(cx);
    }

    fn split_picks(&self) -> Vec<Pick> {
        picks(&self.listed, &self.setup.split)
    }

    /// What the next recording will have, and whether that is nothing.
    pub(super) fn split_plan(&self) -> (String, bool) {
        let on = self.split_picks().into_iter().filter(Pick::is_on);
        let (sounds, videos): (Vec<_>, Vec<_>) = on.partition(|pick| pick.kind.is_audio());
        let has_rules = self.setup.split.rules.is_any();
        plan(videos.len(), sounds.len(), has_rules)
    }

    /// The pixels and the frame rate of every video that is recorded; `None` if a size is not known yet, or
    /// if there is none.
    pub(super) fn split_sizes(&self, cx: &App) -> Option<Vec<(u64, f64)>> {
        let on = self.split_picks().into_iter().filter(Pick::is_on);
        let sizes = on.filter(|pick| !pick.kind.is_audio()).map(|pick| {
            let (width, height) = self.split.thumbs.get(&pick.id)?.read(cx).size?;
            let fps = match &pick.source.media {
                IsoMedia::Video { fps: Some(fps), .. } => *fps,
                _ => self.setup.split.fps,
            };
            Some((u64::from(width) * u64::from(height), fps.as_f64()))
        });
        let sizes: Option<Vec<_>> = sizes.collect();
        sizes.filter(|sizes| !sizes.is_empty())
    }

    /// What the filter leaves of a group, in the order of the page.
    fn picks_in(&self, group: Group, cx: &App) -> Vec<Pick> {
        let filter = self.filter_text(cx);
        let mut picks = self.split_picks();
        picks.retain(|pick| pick.group() == group && pick.fits(&filter));
        if group == Group::Windows {
            // Those of an application stand together.
            let order = applications(&picks);
            let place = |pick: &Pick| order.iter().position(|app| *app == pick.about);
            picks.sort_by_key(|pick| place(pick).unwrap_or(usize::MAX));
        }
        picks
    }

    fn filter_text(&self, cx: &App) -> String {
        self.split.filter.read(cx).value().trim().to_lowercase()
    }

    /// Whether the running recording has a file for this.
    fn is_recorded(&self, id: &SourceId) -> bool {
        self.is_recording()
            && self.state.tracks.iter().any(|track| match &track.source {
                Some(TrackSource::Video { spec, .. }) => {
                    IsoSource::video("", spec.clone()).id() == Some(id)
                }
                Some(TrackSource::Audio { id: other }) => other == id,
                None => false,
            })
    }

    /// Opens the pictures and meters that are on the screen, and closes the others.
    pub(super) fn follow_split(&mut self, cx: &mut Context<Self>) {
        let is_seen = self.is_shown && self.recorder.is_ok() && self.is_split();
        if !is_seen {
            self.split.thumbs.clear();
            self.split.meters.clear();
            return;
        }
        let picks = self.split_picks();
        let media = self.media().clone();
        let thumbs: Vec<(SourceId, bool)> = (picks.iter())
            .filter(|pick| {
                let is_quiet = match pick.kind {
                    // Its light would go on.
                    SourceKind::Camera => pick.is_on(),
                    SourceKind::Display | SourceKind::Window => true,
                    _ => return false,
                };
                let IsoMedia::Video { source, .. } = &pick.source.media else {
                    return false;
                };
                // Never one that is not shared, unless the user is being asked for it.
                let is_open = media.sharing(source) == Sharing::Ready || media.is_asking(source);
                is_quiet && !pick.is_missing && is_open
            })
            .map(|pick| (pick.id.clone(), pick.is_on()))
            .collect();
        self.split
            .thumbs
            .retain(|id, _| thumbs.iter().any(|(wanted, _)| wanted == id));
        for (id, is_live) in thumbs {
            let old = self.split.thumbs.get(&id).cloned();
            if old
                .as_ref()
                .is_some_and(|old| old.read(cx).is_live == is_live)
            {
                continue;
            }
            let thumb = cx.new(|cx| Thumb::new(&media, &id, is_live, cx));
            if let Some(old) = old {
                old.update(cx, |old, cx| {
                    thumb.update(cx, |thumb, _| thumb.inherit(old))
                });
            }
            // The size of the picture stands beside it.
            cx.observe(&thumb, |_, _, cx| cx.notify()).detach();
            self.split.thumbs.insert(id, thumb);
        }

        // To hear what the computer or one application plays takes a device of its own, so these are
        // heard only when they are ticked. The mixer has everything else at hand.
        let is_heard = |pick: &Pick| {
            pick.kind.is_audio()
                && !pick.is_missing
                && (pick.is_on()
                    || !(Audio::is_apart(&pick.id) || Media::is_desktop_sound(&pick.id)))
        };
        let heard: Vec<&Pick> = picks.iter().filter(|pick| is_heard(pick)).collect();
        self.split
            .meters
            .retain(|id, _| heard.iter().any(|pick| pick.id == *id));
        for pick in heard {
            if !self.split.meters.contains_key(&pick.id) {
                let name = pick.source.name.clone().into();
                let meter = cx.new(|cx| MeterView::new(&media, &pick.id, name, 1.0, cx).small());
                self.split.meters.insert(pick.id.clone(), meter);
            }
        }
    }

    /// Whether the card of this source has a picture, for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn has_thumb_picture(&self, id: &SourceId, cx: &App) -> bool {
        let thumb = self.split.thumbs.get(id);
        thumb.is_some_and(|thumb| thumb.read(cx).has_picture())
    }

    /// Starts the picture of a source over, which has given up when the source was refused.
    pub(super) fn renew_thumb(&mut self, id: &SourceId, cx: &mut Context<Self>) {
        self.split.thumbs.remove(id);
        self.follow_split(cx);
    }

    /// What to say about something that is not shared.
    fn offer_for(&self, pick: &Pick) -> Option<Offer> {
        match &pick.source.media {
            // Also one that is in no list: nothing is listed that the system does not allow.
            IsoMedia::Video { source, .. } => self.offer(source, &pick.source.name),
            IsoMedia::Audio { .. } => None,
        }
    }

    fn toggle_pick(&mut self, pick: &Pick, cx: &mut Context<Self>) {
        self.split.at.insert(pick.group(), pick.id.clone());
        if pick.is_matched || self.is_recorded(&pick.id) {
            cx.notify();
            return;
        }
        if pick.is_missing {
            // Its row goes away with it.
            self.remove_pick(&pick.id, cx);
            return;
        }
        let (id, is_on, is_asked) = (pick.id.clone(), pick.is_chosen, Media::is_picker(&pick.id));
        let mut source = pick.source.clone();
        self.edit_setup(
            |setup| {
                let split = &mut setup.split;
                split.off.retain(|other| *other != id);
                if is_asked {
                    // It stays, or the desktop would have to ask again.
                    if is_on {
                        split.off.push(id);
                    }
                    return;
                }
                split.sources.retain(|other| other.id() != Some(&id));
                if !is_on {
                    source.name = free_name(&source.name, &split.sources);
                    split.sources.push(source);
                }
            },
            cx,
        );
    }

    /// Takes something out of the list for good, and offers to bring it back. What the user picked in
    /// the dialog of the desktop is forgotten when there is no way back any more.
    fn remove_pick(&mut self, id: &SourceId, cx: &mut Context<Self>) {
        if self.is_recorded(id) {
            return;
        }
        let mut gone = None;
        self.edit_setup(
            |setup| {
                let split = &mut setup.split;
                let mut sources = split.sources.iter();
                if let Some(at) = sources.position(|source| source.id() == Some(id)) {
                    let source = Box::new(split.sources.remove(at));
                    let is_off = split.off.contains(id);
                    split.off.retain(|other| other != id);
                    let mut skips = false;
                    if let IsoMedia::Video { source, .. } = &source.media {
                        skips = setup.skips_unchanged(source);
                        setup.set_skips_unchanged(source, false);
                    }
                    gone = Some(Gone::Apart {
                        at,
                        source,
                        is_off,
                        skips,
                    });
                }
            },
            cx,
        );
        if let Some(gone) = gone {
            self.offer_undo(gone, cx);
        }
    }

    /// Takes a screen or window that the user has just picked in the dialog of the desktop. That does not
    /// say what it is, so the user can give it a name at once.
    pub(super) fn add_split_source(&mut self, mut source: IsoSource, cx: &mut Context<Self>) {
        self.split.rename_next = source.id().cloned();
        self.edit_setup(
            |setup| {
                source.name = free_name(&source.name, &setup.split.sources);
                setup.split.sources.push(source);
            },
            cx,
        );
    }

    /// Edits the name of something that was ticked, which is that of its file, too.
    fn name_pick(&mut self, id: &SourceId, window: &mut Window, cx: &mut Context<Self>) {
        let mut sources = self.setup.split.sources.iter();
        let Some(source) = sources.find(|source| source.id() == Some(id)) else {
            return;
        };
        let name = source.name.clone();
        self.split.renaming = Some(id.clone());
        let field = self.split.name.clone();
        field.update(cx, |field, cx| field.set_value(name, window, cx));
        window.defer(cx, move |window, cx| {
            field.update(cx, |field, cx| {
                field.focus(window, cx);
                field.select_all(window, cx);
            });
        });
        cx.notify();
    }

    fn finish_naming(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let Some(id) = self.split.renaming.take() else {
            return;
        };
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            self.edit_setup(
                |setup| {
                    let is_it = |source: &IsoSource| source.id() == Some(&id);
                    let (own, others): (Vec<_>, Vec<_>) =
                        setup.split.sources.iter().cloned().partition(is_it);
                    if own.iter().any(|own| own.name != name) {
                        let name = free_name(&name, &others);
                        let mut sources = setup.split.sources.iter_mut();
                        if let Some(source) = sources.find(|source| is_it(source)) {
                            source.name = name;
                        }
                    }
                },
                cx,
            );
        }
        cx.notify();
    }

    /// The keys of a group with this many in a row.
    fn pick_key(
        &mut self,
        group: Group,
        columns: usize,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let picks = self.picks_in(group, cx);
        let known = self.split.at.get(&group);
        let at = picks.iter().position(|pick| Some(&pick.id) == known);
        let at = at.unwrap_or(0);
        let Some(pick) = picks.get(at).cloned() else {
            return;
        };
        let last = picks.len() - 1;
        let next = match event.keystroke.key.as_str() {
            "up" => at.checked_sub(columns).unwrap_or(at),
            // From the last whole row to what there is of the next one.
            "down" if at / columns < last / columns => (at + columns).min(last),
            "down" => at,
            "left" if columns > 1 => at.saturating_sub(1),
            "right" if columns > 1 => (at + 1).min(last),
            "home" => 0,
            "end" => last,
            "space" | "enter" => {
                self.toggle_pick(&pick, cx);
                at
            }
            _ if builtin_keys::SHARE_AGAIN.pressed(&event.keystroke) => {
                if let IsoMedia::Video { source, .. } = &pick.source.media
                    && self.offer_for(&pick).is_some()
                {
                    self.ask_for(source, cx);
                }
                at
            }
            "delete" | "backspace" if group == Group::Asked => {
                self.remove_pick(&pick.id, cx);
                at.min(last.saturating_sub(1))
            }
            _ => return,
        };
        self.split.at.insert(group, picks[next].id.clone());
        self.split.reveal = true;
        cx.stop_propagation();
        cx.notify();
    }

    fn edit_rules(&mut self, change: impl FnOnce(&mut SplitRules), cx: &mut Context<Self>) {
        self.edit_setup(|setup| change(&mut setup.split.rules), cx);
    }

    /// Everything that can be ticked, with what filters it above and where it goes below.
    pub(super) fn render_split_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.split.rename_next.is_some() && self.tab != super::Tab::Sources {
            // Its name is in that list, and the list is drawn from this frame's state.
            self.tab = super::Tab::Sources;
            cx.notify();
        }
        let scroll = self.split.scroll.clone();
        let rows = self.render_picks(main_width(window), &scroll, window, cx);
        let bar = self.render_picker_bar(cx);
        let line = || super::widgets::line(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .child(line())
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("split-picker")
                            .role(Role::Group)
                            .aria_label("What to record apart")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .px(u(PANEL_INSET))
                            .pb(u(12.0))
                            .children(rows),
                    )
                    .vertical_scrollbar(&scroll),
            )
            .child(line())
            .child(self.render_place(cx))
            .into_any_element()
    }

    /// The filter, the way to each part, and the frame rate. It stays while the picker scrolls.
    pub(super) fn render_picker_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.split_picks().into_iter().filter(Pick::is_on);
        let (sounds, videos): (Vec<_>, Vec<_>) = on.partition(|pick| pick.kind.is_audio());
        let way = |id: &'static str, title: &'static str, on: usize, part: Part| {
            let text = match on {
                0 => title.to_owned(),
                on => format!("{title} {on}"),
            };
            Button::new(id)
                .ghost()
                .small()
                .title(text)
                .tooltip(format!("Go to {title}. {on} ticked"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.split.jump = Some(part);
                    cx.notify();
                }))
        };
        let fps = self.setup.split.fps;
        div()
            .h(u(BAR - 1.0))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .px(u(PANEL_INSET))
            .child(
                div()
                    .flex_1()
                    .min_w(u(80.0))
                    .max_w(u(280.0))
                    .child(SearchField::new(
                        "split-filter",
                        &self.split.filter,
                        "Filter what can be recorded",
                    )),
            )
            .child(way("split-to-video", "Video", videos.len(), Part::Video))
            .child(way("split-to-audio", "Audio", sounds.len(), Part::Audio))
            .child(div().flex_1())
            .child(choice(
                "split-fps",
                "Frame rate of the videos",
                rate_options(fps),
                &fps,
                |page, rate, cx| page.edit_setup(|setup| setup.split.fps = rate, cx),
                cx,
            ))
            .into_any_element()
    }

    /// The two parts of the picker, in a column of this width that `scroll` moves.
    pub(super) fn render_picks(
        &mut self,
        width: f32,
        scroll: &ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let has_keys = window.last_input_was_keyboard();
        let mut groups = self.split.groups.iter();
        let focused = groups.find(|(_, focus)| has_keys && focus.is_focused(window));
        let focused = focused.map(|(group, _)| *group);
        let must_show = std::mem::take(&mut self.split.reveal) || focused != self.split.had_keys;
        self.split.had_keys = focused;
        let shown = Shown {
            scroll: scroll.clone(),
            focused,
            must_show,
        };
        let jump = self.split.jump.take();
        let part = |title: &'static str, part: Part, cx: &App| {
            let title = div()
                .w_full()
                .h(u(36.0))
                .flex()
                .items_end()
                .pb(u(4.0))
                .px(u(ROW_INSET))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.tokens().text)
                .child(title);
            Line::Other(match jump == Some(part) {
                true => bring(title, scroll, Align::Top).into_any_element(),
                false => title.into_any_element(),
            })
        };
        let mut lines = vec![part("Video", Part::Video, cx)];
        lines.extend(self.render_videos(width, &shown, cx));
        lines.push(part("Audio", Part::Audio, cx));
        lines.extend(self.render_sounds(&shown, cx));

        // The controls among them come into view when Tab reaches them.
        let (mut controls, mut order) = (Vec::new(), Vec::new());
        for line in lines {
            order.push(match line {
                Line::Controls(line) => {
                    controls.push(line);
                    None
                }
                Line::Other(line) => Some(line),
            });
        }
        let mut controls = self
            .split
            .rows
            .wrap(controls, scroll, window, cx)
            .into_iter();
        let lines = order.into_iter();
        lines
            .filter_map(|line| line.or_else(|| controls.next()))
            .collect()
    }

    fn render_sounds(&self, shown: &Shown, cx: &mut Context<Self>) -> Vec<Line> {
        let is_filtered = !self.filter_text(cx).is_empty();
        let rules = &self.setup.split.rules;
        let mut lines = Vec::new();
        for group in Group::ALL.into_iter().filter(|group| !group.is_video()) {
            let picks = self.picks_in(group, cx);
            let is_apps = group == Group::Applications;
            let has_apps = rules.apps || cfg!(any(target_os = "linux", windows));
            if picks.is_empty() && (is_filtered || !is_apps || !has_apps) {
                continue;
            }
            if is_apps {
                let rule = self.render_rule(
                    "rule-apps",
                    "Every application, also those that start later",
                    rules.apps,
                    |rules, on| rules.apps = on,
                    cx,
                );
                lines.push(Line::Controls(group_title(group.title(), Some(rule))));
            } else {
                lines.push(Line::Other(group_title(group.title(), None)));
            }
            if picks.is_empty() {
                let why = match self.services.routing.can_copy_apps() {
                    true => "No application plays anything right now.",
                    false => {
                        "Applications can be recorded when the virtual audio devices run. Settings \
                         has them under Routing."
                    }
                };
                lines.push(Line::Other(hint(why, cx)));
                continue;
            }
            let at = self.at(group, &picks);
            let rows = picks.iter().map(|pick| {
                let is_at = shown.focused == Some(group) && at == Some(&pick.id);
                shown.place(self.render_sound(pick, is_at, cx), is_at)
            });
            let rows: Vec<AnyElement> = rows.collect();
            let list = div().w_full().flex().flex_col().children(rows);
            lines.push(Line::Other(self.framed(group, 1, list, cx)));
        }
        let has_mixer = self.split_picks().iter().any(|pick| {
            let group = pick.group();
            matches!(group, Group::Mixes | Group::Channels | Group::Desktop)
        });
        if !has_mixer {
            lines.push(Line::Other(hint(
                "The mixer does not run, so its channels cannot be recorded.",
                cx,
            )));
        } else if is_filtered && lines.is_empty() {
            lines.push(Line::Other(self.nothing_fits(cx)));
        }
        lines
    }

    fn nothing_fits(&self, cx: &App) -> AnyElement {
        let filter = self.split.filter.read(cx).value();
        hint(
            format!("Nothing here has \u{201c}{filter}\u{201d} in its name."),
            cx,
        )
    }

    fn render_videos(&self, width: f32, shown: &Shown, cx: &mut Context<Self>) -> Vec<Line> {
        let is_filtered = !self.filter_text(cx).is_empty();
        let rules = self.setup.split.rules.clone();
        let asks = |kind| {
            let mut listed = self.listed.iter();
            listed.any(|it| it.info.kind == kind && it.video && Media::is_picker(&it.info.id))
        };
        let (asks_screens, asks_windows) = (asks(SourceKind::Display), asks(SourceKind::Window));
        let mut lines = Vec::new();
        if self.media().screens_denied() {
            lines.push(Line::Controls(self.render_screen_permission(cx)));
        }
        for group in Group::ALL.into_iter().filter(|group| group.is_video()) {
            let picks = self.picks_in(group, cx);
            let can_ask = group == Group::Asked && (asks_screens || asks_windows);
            if picks.is_empty() && !can_ask {
                continue;
            }
            // Where the desktop asks for each, nobody can say what "every" is.
            let control = match group {
                Group::Asked => Some(self.render_ways((asks_screens, asks_windows), cx)),
                Group::Screens => Some(self.render_rule(
                    "rule-screens",
                    "Every screen",
                    rules.screens,
                    |rules, on| rules.screens = on,
                    cx,
                )),
                Group::Windows => self.render_window_rules(cx),
                _ => None,
            };
            lines.push(Line::Controls(group_title(group.title(), control)));
            if picks.is_empty() {
                if !is_filtered {
                    lines.push(Line::Other(hint(
                        "Your desktop asks which one, and remembers the answer.",
                        cx,
                    )));
                }
                continue;
            }
            lines.push(Line::Other(
                self.render_cards(group, width, &picks, shown, cx),
            ));
        }
        let is_skipping = |pick: &Pick| pick.is_on() && self.skips_unchanged(&pick.source);
        if self.split_picks().iter().any(is_skipping) {
            lines.push(Line::Other(hint(super::skipping::ABOUT, cx)));
        }
        if lines.is_empty() {
            lines.push(Line::Other(match is_filtered {
                true => self.nothing_fits(cx),
                false => hint("There is no screen, window or camera to record.", cx),
            }));
        }
        lines
    }

    /// The buttons that ask the desktop for one more screen or window.
    fn render_ways(&self, (screens, windows): (bool, bool), cx: &mut Context<Self>) -> AnyElement {
        let picking = self.output.picking();
        let ways = [
            (
                screens,
                PickTarget::Display,
                "split-pick-screen",
                "monitor",
                "Add a screen\u{2026}",
            ),
            (
                windows,
                PickTarget::Window,
                "split-pick-window",
                "app-window",
                "Add a window\u{2026}",
            ),
        ];
        let color = cx.tokens().text_secondary;
        let ways = ways.into_iter().filter(|way| way.0);
        let ways = ways.map(|(_, target, id, sign, title)| {
            let is_waiting = picking == Some(target);
            Button::new(id)
                .outline()
                .small()
                .icon(icon(sign, 14.0, color))
                .title(if is_waiting {
                    "Waiting for the dialog\u{2026}"
                } else {
                    title
                })
                .tooltip(match is_waiting {
                    true => "Your desktop has opened a dialog for it",
                    false => "Your desktop asks which one",
                })
                .disabled(picking.is_some())
                .on_click(cx.listener(move |this, _, _, cx| this.pick_file(target, cx)))
        });
        let ways: Vec<Button> = ways.collect();
        div()
            .flex()
            .flex_wrap()
            .gap(u(4.0))
            .children(ways)
            .into_any_element()
    }

    /// The applications whose windows are all recorded, also new ones, in a menu.
    fn render_window_rules(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let mut windows = self.split_picks();
        windows.retain(|pick| pick.group() == Group::Windows);
        let ruled = self.setup.split.rules.windows_of.clone();
        let mut apps: Vec<(String, usize)> = applications(&windows)
            .into_iter()
            .map(|app| {
                let own = windows.iter().filter(|window| window.about == app);
                let own = own.count();
                (app, own)
            })
            .collect();
        for app in &ruled {
            if !apps.iter().any(|(other, _)| other == app) {
                apps.push((app.clone(), 0));
            }
        }
        if apps.is_empty() {
            return None;
        }
        let title = match ruled.as_slice() {
            [] => "Every window of\u{2026}".to_owned(),
            [app] => format!("Every window of {app}"),
            many => format!("Every window of {} applications", many.len()),
        };
        let page = cx.weak_entity();
        let button = Button::new("rule-windows")
            .outline()
            .small()
            .title(title)
            .dropdown_caret(true)
            .tooltip("Records all windows of an application, also those it opens later")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                apps.iter().fold(menu, |menu, (app, own)| {
                    let is_on = ruled.contains(app);
                    let (page, name) = (page.clone(), app.clone());
                    let title = format!("{app}, {}", count(*own, "window"));
                    let item = PopupMenuItem::new(title).checked(is_on);
                    menu.item(item.on_click(move |_, _, cx| {
                        // Fails when the page is gone.
                        let _ = page.update(cx, |page, cx| {
                            page.edit_rules(
                                |rules| {
                                    rules.windows_of.retain(|other| *other != name);
                                    if !is_on {
                                        rules.windows_of.push(name.clone());
                                    }
                                },
                                cx,
                            );
                        });
                    }))
                })
            });
        Some(button.into_any_element())
    }

    /// A rule with its check box, which is as large as all the others.
    fn render_rule(
        &self,
        id: &'static str,
        title: &'static str,
        is_on: bool,
        set: impl Fn(&mut SplitRules, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        div()
            .id(id)
            .role(Role::CheckBox)
            .aria_label(title)
            .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
            .test_support()
            .tab_index(0)
            .h(u(24.0))
            // The end of the text is where the other controls end.
            .px(u(6.0))
            .mr(u(-7.0))
            .flex()
            .items_center()
            .gap(u(8.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .hover(|style| style.bg(tokens.hovered))
            .active(|style| style.bg(tokens.pressed))
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .child(check_box(is_on, cx))
            .child(title)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.edit_rules(|rules| set(rules, !is_on), cx);
            }))
            .into_any_element()
    }

    /// Where the keys are in a group.
    fn at<'a>(&self, group: Group, picks: &'a [Pick]) -> Option<&'a SourceId> {
        let known = self.split.at.get(&group);
        let at = picks.iter().find(|pick| Some(&pick.id) == known);
        at.or(picks.first()).map(|pick| &pick.id)
    }

    /// The frame of a group, which has the keyboard for everything in it.
    fn framed(&self, group: Group, columns: usize, content: Div, cx: &Context<Self>) -> AnyElement {
        div()
            .id(SharedString::from(format!("group-{group:?}")))
            .role(Role::Group)
            .aria_label(group.title())
            .test_support()
            .when_some(self.split.focus_of(group), |this, focus| {
                this.track_focus(focus)
            })
            .when_some(self.split.current.get(&group), |this, current| {
                this.entry_menus(current)
            })
            .w_full()
            .on_key_down(cx.listener(move |this, event, _, cx| {
                this.pick_key(group, columns, event, cx);
            }))
            .child(content)
            .into_any_element()
    }

    fn render_cards(
        &self,
        group: Group,
        width: f32,
        picks: &[Pick],
        shown: &Shown,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The picture begins where the titles do, and its ring is outside of that.
        let inset = ROW_INSET - RING;
        let room = width - 2.0 * (PANEL_INSET + inset);
        let least = CARD + 2.0 * RING;
        let columns = ((room + GAP) / (least + GAP)).floor().max(1.0);
        let card = ((room - GAP * (columns - 1.0)) / columns).floor() - 2.0 * RING;
        let card = card.min(260.0);
        let at = self.at(group, picks);
        let cards = picks.iter().map(|pick| {
            let is_at = shown.focused == Some(group) && at == Some(&pick.id);
            let current = (at == Some(&pick.id)).then(|| self.split.current.get(&group));
            shown.place(
                self.render_card(pick, card, is_at, current.flatten(), cx),
                is_at,
            )
        });
        let cards: Vec<AnyElement> = cards.collect();
        let grid = div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap(u(GAP))
            .px(u(inset))
            .children(cards);
        self.framed(group, columns as usize, grid, cx)
    }

    fn render_card(
        &self,
        pick: &Pick,
        width: f32,
        has_ring: bool,
        current: Option<&FocusHandle>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let skip = self.skip_button(&pick.source, &pick.source.name, cx);
        let tokens = cx.tokens();
        let is_on = pick.is_on();
        let is_recorded = self.is_recorded(&pick.id);
        let is_fixed = pick.is_matched || is_recorded;
        let name = SharedString::from(pick.source.name.clone());
        let thumb = self.split.thumbs.get(&pick.id);
        let seen = thumb.map(|thumb| thumb.read(cx));
        let error = seen.and_then(|thumb| thumb.error.clone());
        let offer = self.offer_for(pick);
        let has_picture = seen.is_some_and(Thumb::has_picture) && offer.is_none();
        let size = seen.and_then(|thumb| thumb.size);
        let about = if let Some(offer) = &offer {
            offer.state.to_owned()
        } else if pick.is_missing {
            "Not here now".to_owned()
        } else if let Some(error) = &error {
            error.clone()
        } else {
            let size = size.map(|(width, height)| format!("{width} \u{d7} {height}"));
            let own_rate = match &pick.source.media {
                IsoMedia::Video { fps: Some(fps), .. } => {
                    Some(format!("{} fps", crate::ui::number(fps.as_f64())))
                }
                _ => None,
            };
            let app = Some(pick.about.clone());
            let app = app.filter(|app| !app.is_empty() && pick.group() != Group::Screens);
            let skips = self.skips_unchanged(&pick.source) && is_on;
            let skips = skips.then(|| "skips unchanged frames".to_owned());
            let facts = [app, size, own_rate, skips];
            let facts: Vec<String> = facts.into_iter().flatten().collect();
            facts.join(", ")
        };
        let why = if pick.is_matched {
            Some("A rule has it recorded")
        } else if is_recorded {
            Some("It is recorded until the end of the recording")
        } else {
            None
        };
        let tip = match (why, &offer) {
            (_, Some(offer)) => format!("{name}. {}", ask_tip(&offer.reason, &offer.button, cx)),
            (Some(why), _) => format!("{name}. {why}."),
            _ if about.is_empty() => name.to_string(),
            _ => format!("{name}. {about}"),
        };
        let label = match &offer {
            Some(offer) => format!(
                "Record {name} into its own file, {}",
                offer.state.to_lowercase()
            ),
            None => format!("Record {name} into its own file"),
        };
        let ask = offer.map(|offer| {
            let source = pick.source.media.clone();
            Button::new("ask-again")
                .outline()
                .xsmall()
                // The key does the same.
                .tab_stop(false)
                .title(offer.short)
                .accessibility_label(offer.label)
                .disabled(offer.is_waiting)
                .on_click(cx.listener(move |this, _, _, cx| {
                    // The card has a tick of its own.
                    cx.stop_propagation();
                    if let IsoMedia::Video { source, .. } = &source {
                        this.ask_for(source, cx);
                    }
                }))
        });
        let height = (width * 9.0 / 16.0).round();
        let clicked = pick.clone();
        let (rest, hovered) = if is_on {
            (tokens.accent, tokens.accent)
        } else {
            (tokens.separator, tokens.outline)
        };
        let gone = pick.id.clone();
        let can_go = self.can_go(pick);
        let (on_right, of) = (pick.clone(), pick.clone());
        let remove = can_go.then(|| {
            div()
                .absolute()
                .top(u(4.0))
                .right(u(4.0))
                .rounded(px(radius::SMALL))
                .bg(tokens.panel)
                .child(
                    icon_button("remove", "x", format!("Remove {name}"), cx)
                        .xsmall()
                        // The Delete key does the same.
                        .tab_stop(false)
                        .tooltip(format!("Remove {name} (Delete)"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_pick(&gone, cx);
                        })),
                )
        });
        // Only for what is recorded: the others need no decision.
        let skip = skip.filter(|_| is_on).map(|button| {
            div()
                .absolute()
                .bottom(u(4.0))
                .right(u(4.0))
                .rounded(px(radius::SMALL))
                .bg(tokens.panel)
                // The menu of the card has it for the keyboard.
                .child(button.tab_stop(false))
        });
        let card = div()
            .w(u(width))
            .overflow_hidden()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(rest)
            .group_hover("card", |style| style.border_color(hovered))
            .bg(tokens.raised)
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(u(height))
                    .overflow_hidden()
                    .bg(tokens.window)
                    .when(!has_picture, |this| {
                        let sign = kind_icon(pick.kind);
                        this.flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(u(8.0))
                            .child(icon(sign, 24.0, tokens.text_tertiary))
                            .children(ask)
                    })
                    .children(thumb.filter(|_| has_picture).cloned())
                    .child(
                        div()
                            .absolute()
                            .top(u(8.0))
                            .left(u(8.0))
                            .rounded(px(4.0))
                            // On a picture of any color it needs a ground of its own.
                            .bg(tokens.panel)
                            .when(is_fixed, |this| this.opacity(DISABLED))
                            .child(check_box(is_on, cx)),
                    )
                    .children(remove)
                    .children(skip),
            )
            .child(
                div()
                    .h(u(CAPTION - 2.0))
                    .px(u(8.0))
                    .py(u(4.0))
                    .child(
                        div()
                            .truncate()
                            .line_height(u(20.0))
                            .when(pick.is_missing, |this| {
                                this.text_color(tokens.text_tertiary)
                            })
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .h(u(16.0))
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(if error.is_some() {
                                tokens.danger
                            } else {
                                tokens.text_secondary
                            })
                            .child(about),
                    ),
            );
        div()
            .id(SharedString::from(format!("split-{}", pick.id)))
            .group("card")
            .role(Role::CheckBox)
            .aria_label(label)
            .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
            .aria_disabled(is_fixed)
            .test_support()
            .flex_none()
            // The border of the card says whether it is ticked, so the keys have a ring of their own.
            .p(u(RING - 2.0))
            .rounded(px(radius::CONTROL + RING))
            .border_2()
            .border_color(tokens.accent.opacity(if has_ring { 1.0 } else { 0.0 }))
            .child(card)
            .steady_tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_pick(&clicked, cx)))
            .entry_menu_of(
                cx.weak_entity(),
                current,
                move |this, window, cx| {
                    let group = on_right.group();
                    this.split.at.insert(group, on_right.id.clone());
                    if let Some(focus) = this.split.focus_of(group) {
                        focus.focus(window, cx);
                    }
                    cx.notify();
                },
                move |page, menu, _, cx| card_menu(menu, page, &of, cx),
            )
            .into_any_element()
    }

    /// Whether something can be taken out of the cards for good.
    fn can_go(&self, pick: &Pick) -> bool {
        pick.group() == Group::Asked && !self.is_recorded(&pick.id)
    }

    /// A sound with its check box and its level.
    fn render_sound(&self, pick: &Pick, has_ring: bool, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let is_on = pick.is_on();
        let is_fixed = pick.is_matched || self.is_recorded(&pick.id);
        let name = SharedString::from(pick.source.name.clone());
        let about = match pick.group() {
            Group::Applications if pick.is_missing => "Plays nothing now",
            _ if pick.is_missing => "Not here now",
            _ if pick.is_matched => "Recorded by the rule",
            // The title of the group says it.
            Group::Applications | Group::Inputs | Group::Channels => "",
            _ => &pick.about,
        };
        let about = SharedString::from(about.to_owned());
        let meter = match self.split.meters.get(&pick.id) {
            Some(meter) => meter.clone().into_any_element(),
            // It has none that works, but not because something is broken.
            None => div()
                .id("meter-off")
                .w_full()
                .h(u(16.0))
                .flex()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .h(u(4.0))
                        .rounded_full()
                        .bg(tokens.separator)
                        .opacity(DISABLED),
                )
                .when(!pick.is_missing, |this| {
                    this.steady_tooltip(|window, cx| {
                        Tooltip::new("Tick it to see its level").build(window, cx)
                    })
                })
                .into_any_element(),
        };
        let clicked = pick.clone();
        div()
            .id(SharedString::from(format!("split-{}", pick.id)))
            .role(Role::CheckBox)
            .aria_label(format!("Record {name} into its own file"))
            .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
            .aria_disabled(is_fixed)
            .test_support()
            .h(u(32.0))
            .w_full()
            .flex()
            .items_center()
            .gap(u(12.0))
            .px(u(ROW_INSET - 1.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(if has_ring { 1.0 } else { 0.0 }))
            .hover(|style| style.bg(tokens.hovered))
            .active(|style| style.bg(tokens.pressed))
            .child(
                div()
                    .flex_none()
                    .when(is_fixed, |this| this.opacity(DISABLED))
                    .child(check_box(is_on, cx)),
            )
            .child(icon(kind_icon(pick.kind), 16.0, tokens.text_secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(div().flex_shrink(1.0).min_w_0().truncate().child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(u(text::SMALL))
                            .text_color(tokens.text_tertiary)
                            .child(about),
                    ),
            )
            .child(div().w(u(METER)).flex_none().child(meter))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_pick(&clicked, cx)))
            .into_any_element()
    }

    /// The folder of the next recording. The names of its files are in the list of what was ticked.
    pub(super) fn render_place(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let context = NameContext::of(RecorderMode::Split, "recording", None);
        let folder = expand_template(&self.settings.name_template, &context);
        let place = self.settings.output_folder().join(folder);
        let place = SharedString::from(place.display().to_string());
        let tip = place.clone();
        div()
            .id("split-place")
            .w_full()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(u(12.0))
            .gap_y(u(4.0))
            .px(u(PANEL_INSET + ROW_INSET))
            .py(u(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(u(200.0))
                    .flex()
                    .gap(u(8.0))
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .child(
                        div()
                            .flex_none()
                            .text_color(tokens.text_secondary)
                            .child("Folder"),
                    )
                    .child(
                        div()
                            .id("split-folder")
                            .role(Role::Label)
                            .aria_label(place.clone())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            // Its end is what is new about it.
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_start()
                            .steady_tooltip(move |window, cx| {
                                Tooltip::new(tip.clone()).build(window, cx)
                            })
                            .child(place),
                    ),
            )
            .child(self.render_folder_buttons(cx))
            .into_any_element()
    }

    /// What was ticked, or how every file of the running recording is doing.
    pub(super) fn render_split_files(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Vec<AnyElement>) {
        let is_running = self.is_recording();
        let title = if is_running {
            count(self.state.tracks.len(), "file")
        } else {
            "To record".to_owned()
        };
        let head = div()
            .h(u(40.0))
            .flex()
            .items_center()
            .pl(u(ROW_INSET))
            .text_color(cx.tokens().text_secondary)
            .child(title);
        let head = Some(head.into_any_element());
        if is_running {
            let tracks = self.state.tracks.iter();
            let mut rows: Vec<AnyElement> = tracks
                .enumerate()
                .map(|(index, track)| self.render_file(index, track, cx))
                .collect();
            if rows.is_empty() {
                rows.push(hint(
                    "Nothing is there yet. Files begin as soon as something that your rules are \
                     about appears.",
                    cx,
                ));
            }
            return (head, rows);
        }
        if self.setup.split.sources.is_empty() && !self.setup.split.rules.is_any() {
            let asks = self
                .listed
                .iter()
                .any(|source| source.video && Media::is_picker(&source.info.id));
            let what = match (is_stacked(window), asks) {
                (true, true) => "Add a screen or window, or tick a sound, under Choose",
                (true, false) => "Tick screens, windows and sounds under Choose",
                (false, true) => "Add a screen or window at the right, or tick a sound",
                (false, false) => "Tick screens, windows and sounds at the right",
            };
            let what = format!("{what}. Each gets a file of its own, all on one timeline.");
            return (head, vec![hint(what, cx)]);
        }
        if let Some(id) = self.split.rename_next.take() {
            self.name_pick(&id, window, cx);
        }
        let has_keys = self.split.chosen.is_focused(window) && window.last_input_was_keyboard();
        let chosen = self.chosen_rows();
        let at = self.split.chosen_at.min(chosen.len().saturating_sub(1));
        let scroll = self.panel_scroll();
        let rows: Vec<AnyElement> = chosen
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let is_current = index == at;
                let is_at = has_keys && is_current;
                let row = div()
                    .w_full()
                    .child(self.render_chosen(index, row, is_current, is_at, cx));
                match is_at {
                    true => bring(row, &scroll, Align::Near).into_any_element(),
                    false => row.into_any_element(),
                }
            })
            .collect();
        let list = div()
            .id("chosen")
            .role(Role::ListBox)
            .aria_label("To record")
            .test_support()
            .track_focus(&self.split.chosen)
            .entry_menus(&self.split.current_chosen)
            .w_full()
            .flex()
            .flex_col()
            .gap(u(2.0))
            .on_key_down(cx.listener(|this, event, window, cx| {
                this.chosen_key(event, window, cx);
            }))
            .children(rows);
        (head, vec![list.into_any_element()])
    }

    /// The rules, and then what was ticked.
    fn chosen_rows(&self) -> Vec<Chosen> {
        let rules = &self.setup.split.rules;
        let picks = self.split_picks();
        let found = |wanted: &dyn Fn(&Pick) -> bool| {
            let found = picks.iter().filter(|pick| pick.is_matched && wanted(pick));
            found.count()
        };
        let mut rows = Vec::new();
        if rules.screens {
            let now = found(&|pick| pick.kind == SourceKind::Display);
            rows.push(Chosen::Rule(Rule::Screens, now));
        }
        for app in &rules.windows_of {
            let now = found(&|pick| pick.kind == SourceKind::Window && pick.about == *app);
            rows.push(Chosen::Rule(Rule::WindowsOf(app.clone()), now));
        }
        if rules.apps {
            let now = found(&|pick| pick.group() == Group::Applications);
            rows.push(Chosen::Rule(Rule::Apps, now));
        }
        let ticked = picks.into_iter().filter(|pick| pick.is_chosen);
        rows.extend(ticked.map(|pick| Chosen::Pick(Box::new(pick))));
        rows
    }

    /// The keys of the list of what was ticked.
    fn chosen_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The name takes them while it is edited.
        if self.split.renaming.is_some() || event.keystroke.modifiers.modified() {
            return;
        }
        let rows = self.chosen_rows();
        let last = rows.len().saturating_sub(1);
        let at = self.split.chosen_at.min(last);
        let Some(row) = rows.get(at) else { return };
        match event.keystroke.key.as_str() {
            "up" => self.split.chosen_at = at.saturating_sub(1),
            "down" => self.split.chosen_at = (at + 1).min(last),
            "home" => self.split.chosen_at = 0,
            "end" => self.split.chosen_at = last,
            _ if builtin_keys::RENAME_FILE.pressed(&event.keystroke) => {
                if let Chosen::Pick(pick) = row {
                    self.name_pick(&pick.id, window, cx);
                }
            }
            "delete" | "backspace" => {
                self.split.chosen_at = at;
                self.drop_chosen(row, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Leaves something out of the next recording. A screen of the desktop's dialog stays among the
    /// cards.
    fn drop_chosen(&mut self, row: &Chosen, cx: &mut Context<Self>) {
        match row {
            Chosen::Rule(rule, _) => {
                let rule = rule.clone();
                self.edit_rules(move |rules| rule.end(rules), cx);
            }
            Chosen::Pick(pick) => {
                let pick = Pick {
                    is_matched: false,
                    ..(**pick).clone()
                };
                self.toggle_pick(&pick, cx);
            }
        }
    }

    fn render_chosen(
        &self,
        index: usize,
        chosen: Chosen,
        is_current: bool,
        has_ring: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, mut row) = match &chosen {
            Chosen::Rule(rule, now) => {
                let mut row = Row::new(Lead::Icon(rule.icon()), rule.title());
                row.detail = match now {
                    0 => "None now, new ones as they come".into(),
                    now => format!("{now} now, and new ones").into(),
                };
                (format!("ruled-{}", rule.key()), row)
            }
            Chosen::Pick(pick) => {
                let name = pick.source.name.clone();
                if self.split.renaming.as_ref() == Some(&pick.id) {
                    return self.render_naming(cx);
                }
                let mut row = Row::new(Lead::Icon(kind_icon(pick.kind)), name);
                row.is_quiet = pick.is_missing;
                if pick.is_missing {
                    row.about = match pick.group() {
                        Group::Applications => "Silent now",
                        _ => "Not here now",
                    }
                    .into();
                }
                let file = pick.source.file_path(self.sound_format());
                row.detail = file.display().to_string().into();
                (format!("chosen-{}", pick.id), row)
            }
        };
        row.has_ring = has_ring;
        let title = row.title.clone();
        let label = match &chosen {
            Chosen::Rule(..) => format!("{}: {title}", chosen.leave()),
            Chosen::Pick(_) => format!("{} {title}", chosen.leave()),
        };
        let of = chosen.clone();
        let renamed = match &chosen {
            Chosen::Pick(pick) => Some(pick.id.clone()),
            Chosen::Rule(..) => None,
        };
        let trailing = icon_button("remove", "x", label.clone(), cx)
            .xsmall()
            .tab_stop(false)
            .tooltip(format!("{label} (Delete)"))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.drop_chosen(&chosen, cx);
            }));
        let can_rename = renamed.is_some();
        row.render(
            SharedString::from(id),
            Some(trailing.into_any_element()),
            cx,
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            this.split.chosen_at = index;
            if let Some(id) = renamed.as_ref().filter(|_| event.click_count() == 2) {
                this.name_pick(id, window, cx);
            }
            cx.notify();
        }))
        .when(can_rename, |this| {
            this.steady_tooltip(|window, cx| Tooltip::new(how_to_rename(cx)).build(window, cx))
        })
        .entry_menu_of(
            cx.weak_entity(),
            is_current.then_some(&self.split.current_chosen),
            move |this, window, cx| {
                this.split.chosen_at = index;
                this.split.chosen.focus(window, cx);
                cx.notify();
            },
            move |page, menu, _, cx| {
                let menu = match &of {
                    Chosen::Pick(pick) => {
                        let id = pick.id.clone();
                        let rename = keyed_item("Rename", builtin_keys::RENAME_FILE.keys);
                        let menu = menu.item(does(page, rename, move |page, window, cx| {
                            page.name_pick(&id, window, cx);
                        }));
                        RecorderPage::skip_item(menu, page, &pick.source, cx).separator()
                    }
                    Chosen::Rule(..) => menu,
                };
                let (of, label) = (of.clone(), of.leave());
                let leave = keyed_danger(label, "Delete");
                menu.item(does(page, leave, move |page, _, cx| {
                    page.drop_chosen(&of, cx)
                }))
            },
        )
        .into_any_element()
    }

    /// The row of something whose name is edited.
    fn render_naming(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .h(u(ROW_WITH_DETAIL))
            .w_full()
            .flex()
            .items_center()
            .px(u(ROW_INSET - 1.0))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.finish_naming(None, cx);
                    let list = this.split.chosen.clone();
                    this.focus_on(&list, cx);
                }
            }))
            .child(
                Input::new(&self.split.name)
                    .id("split-name")
                    .aria_label("Name of the file")
                    .small()
                    .text_size(u(text::BODY)),
            )
            .into_any_element()
    }

    /// One file of the running recording.
    fn render_file(&self, index: usize, track: &TrackState, cx: &Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let quiet = tokens.text_secondary;
        let is_bad = track.health == TrackHealth::Failed;
        let (dot, color) = match track.health {
            TrackHealth::Waiting => (tokens.text_tertiary, quiet),
            TrackHealth::Recording => (tokens.accent, quiet),
            TrackHealth::Interrupted => (tokens.text_tertiary, quiet),
            TrackHealth::Failed => (tokens.danger, tokens.danger),
        };
        // Nothing has been written for one that waits.
        let is_there = track.health != TrackHealth::Waiting || track.bytes > 0;
        let mut facts: Vec<(String, Hsla)> = Vec::new();
        if is_there {
            // Not the time of the recording, in which it can have been there only for a while.
            facts.push((clock(track.recorded), quiet));
        }
        if let Some(frames) = track.frames.filter(|_| !is_bad) {
            let is_slow = frames.shortfall.is_some_and(|why| why.loses_frames());
            let color = if is_slow { tokens.danger } else { quiet };
            if let Some(rate) = measured(&frames, is_slow) {
                facts.push((rate, color));
            }
            if let Some(skipped) = skipped(&frames) {
                facts.push((skipped, quiet));
            }
            if frames.lost() > 0 {
                facts.push((frames_lost(frames.lost()), tokens.danger));
            }
        }
        if is_there {
            facts.push((bytes(track.bytes), quiet));
        }
        let slow = (track.frames)
            .and_then(|frames| frames.shortfall)
            .filter(|why| why.loses_frames() && !is_bad)
            .map(|why| why.to_string());
        let problem = track.problem.clone().or(slow);
        let problem = problem.map(|why| sentence(&why));
        let state = health(track);
        let spoken: Vec<&str> = facts.iter().map(|(fact, _)| fact.as_str()).collect();
        let mut label = format!("{}: {state}", track.name);
        for fact in spoken {
            label.push_str(", ");
            label.push_str(fact);
        }
        if let Some(why) = &problem {
            label.push_str(". ");
            label.push_str(why);
        }
        div()
            .id(("split-file", index))
            .role(Role::ListItem)
            .aria_label(label)
            .test_support()
            .w_full()
            .flex()
            .gap(u(12.0))
            .px(u(ROW_INSET))
            .py(u(6.0))
            .child(
                div()
                    .w(u(20.0))
                    .pt(u(2.0))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(icon(track_icon(track), 16.0, quiet)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(6.0))
                            .line_height(u(20.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(track.name.clone()),
                            )
                            .child(div().size(u(6.0)).flex_none().rounded_full().bg(dot))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(u(text::SMALL))
                                    .text_color(color)
                                    .child(state),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(u(8.0))
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .children(facts.into_iter().map(|(fact, color)| {
                                div().flex_none().text_color(color).child(fact)
                            })),
                    )
                    .children(problem.map(|problem| {
                        div()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(if is_bad { tokens.danger } else { quiet })
                            .child(problem)
                    })),
            )
            .into_any_element()
    }
}

/// A rule of split mode.
#[derive(Debug, Clone, PartialEq)]
enum Rule {
    Screens,
    WindowsOf(String),
    Apps,
}

impl Rule {
    const fn icon(&self) -> &'static str {
        match self {
            Self::Screens => "monitor",
            Self::WindowsOf(_) => "app-window",
            Self::Apps => "volume-2",
        }
    }

    fn title(&self) -> String {
        match self {
            Self::Screens => "Every screen".into(),
            Self::WindowsOf(app) => format!("Every window of {app}"),
            Self::Apps => "Every application".into(),
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Screens => "screens",
            Self::WindowsOf(app) => app,
            Self::Apps => "apps",
        }
    }

    fn end(&self, rules: &mut SplitRules) {
        match self {
            Self::Screens => rules.screens = false,
            Self::WindowsOf(app) => rules.windows_of.retain(|other| other != app),
            Self::Apps => rules.apps = false,
        }
    }
}

/// A row of the list of what is to be recorded.
#[derive(Debug, Clone, PartialEq)]
enum Chosen {
    /// With how much it finds now.
    Rule(Rule, usize),
    Pick(Box<Pick>),
}

impl Chosen {
    /// What leaving it out is called.
    const fn leave(&self) -> &'static str {
        match self {
            Self::Rule(..) => "Remove the rule",
            Self::Pick(_) => "Do not record",
        }
    }
}

/// What can be done with something among the cards beside ticking it. Without that there is no menu.
fn card_menu(menu: PopupMenu, page: &Entity<RecorderPage>, pick: &Pick, cx: &App) -> PopupMenu {
    let this = page.read(cx);
    let offer = this.offer_for(pick).filter(|offer| !offer.is_waiting);
    let can_go = this.can_go(pick);
    let can_skip = pick.is_on() && !pick.kind.is_audio() && pick.kind != SourceKind::Camera;
    if offer.is_none() && !can_go && !can_skip {
        return menu;
    }
    let menu = match (offer, &pick.source.media) {
        (Some(offer), IsoMedia::Video { source, .. }) => {
            let source = source.clone();
            let ask = keyed_item(offer.button, builtin_keys::SHARE_AGAIN.keys);
            menu.item(does(page, ask, move |page, _, cx| {
                page.ask_for(&source, cx)
            }))
            .separator()
        }
        _ => menu,
    };
    let is_fixed = pick.is_matched || this.is_recorded(&pick.id);
    let ticked = pick.clone();
    let tick = keyed_item("Record into its own file", "Space")
        .checked(pick.is_on())
        .disabled(is_fixed);
    let menu = menu.item(does(page, tick, move |page, _, cx| {
        page.toggle_pick(&ticked, cx);
    }));
    let menu = match can_skip {
        true => RecorderPage::skip_item(menu, page, &pick.source, cx),
        false => menu,
    };
    if !can_go {
        return menu;
    }
    let gone = pick.id.clone();
    let remove = keyed_danger("Remove", "Delete");
    menu.separator()
        .item(does(page, remove, move |page, _, cx| {
            page.remove_pick(&gone, cx)
        }))
}

/// Where the keys are, and whether that has to come into view.
struct Shown {
    scroll: ScrollHandle,
    focused: Option<Group>,
    must_show: bool,
}

impl Shown {
    fn place(&self, element: AnyElement, is_at: bool) -> AnyElement {
        if is_at && self.must_show {
            bring(div().child(element), &self.scroll, Align::Near).into_any_element()
        } else {
            element
        }
    }
}

/// The title of a group, with a control for all of it at the right end.
fn group_title(title: &'static str, control: Option<AnyElement>) -> AnyElement {
    div()
        .w_full()
        .min_h(u(32.0))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x(u(8.0))
        .child(div().flex_none().child(SectionHeader::new(title)))
        .children(control.map(|control| {
            div()
                .flex_none()
                .max_w_full()
                .px(u(ROW_INSET))
                .py(u(4.0))
                .child(control)
        }))
        .into_any_element()
}

/// How the name of something in the list is edited, with the key unless a shortcut of the user has it.
fn how_to_rename(cx: &App) -> &'static str {
    match builtin_keys::are_replaced(builtin_keys::RENAME_FILE.keys, cx) {
        true => "Double-click to rename",
        false => "Double-click or F2 to rename",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use crate::services::headless::{Headless, settle};
    use core::prelude::v1::test;
    use deck_core::media::SourceInfo;
    use deck_recorder::SourceSpec;
    use gpui_kit::TestAppContext;

    fn listed(id: &str, kind: SourceKind, name: &str, detail: &str) -> MediaSource {
        MediaSource {
            info: SourceInfo::new(id, kind, name).with_detail(detail),
            video: !kind.is_audio(),
            audio: kind.is_audio(),
            live: true,
            note: String::new(),
        }
    }

    #[test]
    fn what_can_be_ticked_is_what_is_there_and_what_was_ticked() {
        let window = |title: &str| listed("w:1", SourceKind::Window, title, "Kate");
        let sources = [
            listed("portal:display", SourceKind::Display, "Display", ""),
            window("Now"),
            listed("discord:7:voice", SourceKind::DiscordUserAudio, "Ann", ""),
            listed("mixer:app:Firefox", SourceKind::AppAudio, "Firefox", ""),
        ];
        let picker = |id: &str| SourceSpec::Display { id: id.into() };
        let off = IsoSource::video("Other screen", picker("portal:display:2"));
        let chosen = vec![
            split_source(&window("Then")).unwrap(),
            IsoSource::video("Screen", picker("portal:display:1")),
            off.clone(),
            IsoSource::audio("Old", "mixer:channel:9", SourceKind::Microphone),
        ];
        let rules = SplitRules {
            apps: true,
            ..SplitRules::default()
        };
        let split = SplitSetup {
            sources: chosen,
            off: off.id().cloned().into_iter().collect(),
            rules,
            ..SplitSetup::default()
        };
        let picks = picks(&sources, &split);
        let names: Vec<_> = (picks.iter())
            .map(|pick| (pick.source.name.as_str(), pick.is_chosen, pick.is_matched))
            .collect();
        // Its title has changed since, and it is still the same window.
        let expected = [
            ("Then", true, false),
            ("Firefox", false, true),
            ("Screen", true, false),
            // Not ticked any more, and still there to be ticked again.
            ("Other screen", false, false),
            ("Old", true, false),
        ];
        assert_eq!(names, expected);
        let missing: Vec<_> = picks.iter().map(|pick| pick.is_missing).collect();
        assert_eq!(missing, [false, false, false, false, true]);
        assert_eq!(applications(&picks), ["Kate"]);
    }

    #[test]
    fn the_plan_says_how_many_files_there_will_be() {
        assert_eq!(plan(1, 2, false).0, "Records 1 video and 2 sounds");
        assert_eq!(plan(1, 0, false).0, "Records 1 video");
        assert_eq!(
            plan(4, 1, true).0,
            "Records 4 videos and 1 sound, and new ones by rule"
        );
        assert_eq!(
            plan(0, 0, false),
            ("Nothing is ticked yet".to_owned(), true)
        );
        assert!(!plan(0, 0, true).1);
    }

    #[gpui_kit::test]
    fn the_tooltip_leaves_out_a_replaced_key(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        let text = |cx: &mut TestAppContext| cx.update(|cx| how_to_rename(cx));
        assert_eq!(text(cx), "Double-click or F2 to rename");
        let owner = app.services.shortcuts.owner("test");
        let keys = "F2".parse().unwrap();
        owner.register("one", keys, "Something else").unwrap();
        settle(cx, "the shortcut", |_| {
            app.services.shortcuts.is_in_force(keys)
        });
        assert_eq!(text(cx), "Double-click to rename");
    }
}
