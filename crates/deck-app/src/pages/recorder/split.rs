//! Split mode: what is recorded apart, and how each file is doing.
//!
//! The main area has everything that can be ticked, pictures and sounds. The column at the left has
//! what was ticked, and while it is recorded the state of every file.

use super::inspector::rate_options;
use super::meters::MeterView;
use super::output::free_name;
use super::studio::{is_stacked, main_width};
use super::text::{bytes, clock, count, frames_lost, kind_icon, measured, sentence, source_icon};
use super::thumbs::Thumb;
use super::widgets::{
    FocusRows, Lead, PANEL_INSET, Row, Titled as _, check_box, choice, hint, icon_button,
};
use super::{RecorderPage, View};
use crate::services::{Audio, Media, MediaSource, is_matched, split_source};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{DISABLED, ROW_INSET, SectionHeader, icon};
use deck_capture::PickTarget;
use deck_core::media::{SourceId, SourceKind};
use deck_recorder::{
    IsoMedia, IsoSource, NameContext, RecorderMode, SourceSpec, SplitRules, TrackHealth,
    TrackSource, TrackState, expand_template,
};
use deck_sunbird::protocol::parse_source_id;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// The least width of a card with a picture, in design pixels.
const CARD: f32 = 164.0;
/// Space between the cards.
const GAP: f32 = 8.0;
/// The width of a meter in a row.
const METER: f32 = 72.0;

/// What this part of the page keeps between two frames.
#[derive(Default)]
pub struct Split {
    thumbs: HashMap<SourceId, Entity<Thumb>>,
    meters: HashMap<SourceId, Entity<MeterView>>,
    scroll: ScrollHandle,
    rows: FocusRows,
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
}

/// What a source is opened by.
pub fn media_id(source: &IsoSource) -> Option<&SourceId> {
    match &source.media {
        IsoMedia::Video { source, .. } => spec_id(source),
        IsoMedia::Audio { source, .. } => Some(source),
    }
}

fn spec_id(spec: &SourceSpec) -> Option<&SourceId> {
    match spec {
        SourceSpec::Display { id } | SourceSpec::Window { id, .. } | SourceSpec::Camera { id } => {
            Some(id)
        }
        _ => None,
    }
}

fn kind_of(source: &IsoSource) -> SourceKind {
    match &source.media {
        IsoMedia::Video { source, .. } => source.kind(),
        IsoMedia::Audio { kind, .. } => *kind,
    }
}

/// Everything that can be ticked, in the order of the list, and what was ticked and is not in it.
fn picks(listed: &[MediaSource], chosen: &[IsoSource], rules: &SplitRules) -> Vec<Pick> {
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
        let known = chosen.iter().find(|other| media_id(other) == Some(id));
        picks.push(Pick {
            // The name it was given then, which a window may have changed since.
            source: known.cloned().unwrap_or(source),
            id: id.clone(),
            kind: media.info.kind,
            about: media.info.detail.clone(),
            is_chosen: known.is_some(),
            is_matched: is_matched(rules, media),
            is_missing: false,
        });
    }
    for source in chosen {
        let Some(id) = media_id(source) else { continue };
        if picks.iter().any(|pick| pick.id == *id) {
            continue;
        }
        picks.push(Pick {
            source: source.clone(),
            id: id.clone(),
            kind: kind_of(source),
            about: String::new(),
            is_chosen: true,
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

/// What the next recording will have, and whether that is nothing.
pub fn plan(sources: &[IsoSource], rules: &SplitRules) -> (String, bool) {
    let videos = (sources.iter())
        .filter(|source| matches!(source.media, IsoMedia::Video { .. }))
        .count();
    let sounds = sources.len() - videos;
    let mut parts = Vec::new();
    if videos > 0 {
        parts.push(count(videos, "video"));
    }
    if sounds > 0 {
        parts.push(count(sounds, "sound"));
    }
    match (parts.is_empty(), rules.is_any()) {
        (true, false) => ("Nothing is ticked yet".into(), true),
        (true, true) => ("Records what your rules find".into(), false),
        (false, true) => (
            format!("Records {}, and what your rules find", parts.join(" and ")),
            false,
        ),
        (false, false) => (format!("Records {}", parts.join(" and ")), false),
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
        let split = &self.setup.split;
        picks(&self.listed, &split.sources, &split.rules)
    }

    /// Whether the running recording has a file for this.
    fn is_recorded(&self, id: &SourceId) -> bool {
        self.is_recording()
            && self.state.tracks.iter().any(|track| match &track.source {
                Some(TrackSource::Video { spec, .. }) => spec_id(spec) == Some(id),
                Some(TrackSource::Audio { id: other }) => other == id,
                None => false,
            })
    }

    /// Opens the pictures and meters that are on the screen, and closes the others.
    pub(super) fn follow_split(&mut self, cx: &mut Context<Self>) {
        let is_seen =
            self.is_shown && self.view == View::Studio && self.recorder.is_ok() && self.is_split();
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
                // Never one that would open a dialog.
                is_quiet
                    && !pick.is_missing
                    && media.remembers_choice(&pick.id)
                    && !media.is_withdrawn(&pick.id)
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

    fn toggle_pick(&mut self, pick: &Pick, cx: &mut Context<Self>) {
        if pick.is_matched || self.is_recorded(&pick.id) {
            return;
        }
        let (id, is_on) = (pick.id.clone(), pick.is_chosen);
        let mut source = pick.source.clone();
        self.edit_setup(
            |setup| {
                let sources = &mut setup.split.sources;
                sources.retain(|other| media_id(other) != Some(&id));
                if !is_on {
                    source.name = free_name(&source.name, sources);
                    sources.push(source);
                }
            },
            cx,
        );
        if is_on && let IsoMedia::Video { source, .. } = &pick.source.media {
            self.forget_choice(source);
        }
    }

    /// Takes a screen or window that the user has just picked in the dialog of the desktop.
    pub(super) fn add_split_source(&mut self, mut source: IsoSource, cx: &mut Context<Self>) {
        self.edit_setup(
            |setup| {
                source.name = free_name(&source.name, &setup.split.sources);
                setup.split.sources.push(source);
            },
            cx,
        );
    }

    fn edit_rules(&mut self, change: impl FnOnce(&mut SplitRules), cx: &mut Context<Self>) {
        self.edit_setup(|setup| change(&mut setup.split.rules), cx);
    }

    /// Everything that can be ticked, with where it goes below.
    pub(super) fn render_split_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.render_picks(main_width(window), cx);
        let scroll = self.split.scroll.clone();
        let rows = self.split.rows.wrap(rows, &scroll, window, cx);
        let separator = cx.tokens().separator;
        div()
            .size_full()
            .flex()
            .flex_col()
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
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(separator)
                    .child(self.render_place(cx)),
            )
            .into_any_element()
    }

    /// The two parts of the picker, in a column of this width.
    pub(super) fn render_picks(&self, width: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let picks = self.split_picks();
        let of = |wanted: fn(&Pick) -> bool| -> Vec<Pick> {
            picks.iter().filter(|pick| wanted(pick)).cloned().collect()
        };
        let mut rows = vec![self.render_part(
            "Video",
            "Each in its own size",
            Some(self.render_split_rate(cx)),
            cx,
        )];
        rows.extend(self.render_videos(width, &picks, cx));

        rows.push(self.render_part("Audio", "Each in its own file", None, cx));
        let rules = &self.setup.split.rules;
        let apps = of(|pick| pick.kind == SourceKind::AppAudio && Audio::is_apart(&pick.id));
        let inputs = of(|pick| pick.kind == SourceKind::Microphone && Audio::is_apart(&pick.id));
        let mixer = of(|pick| pick.kind.is_audio() && !Audio::is_apart(&pick.id));
        let has_apps = !apps.is_empty() || rules.apps || cfg!(any(target_os = "linux", windows));
        if has_apps {
            let rule = self.render_rule(
                "rule-apps",
                "Every application, also those that start later",
                rules.apps,
                |rules, on| rules.apps = on,
                cx,
            );
            rows.push(group_title("Applications", Some(rule), cx));
            if apps.is_empty() {
                let why = match self.services.routing.can_copy_apps() {
                    true => "No application plays anything right now.",
                    false => {
                        "Applications can be recorded when the virtual audio devices run. Settings \
                         has them under Routing."
                    }
                };
                rows.push(hint(why, cx));
            }
            rows.extend(apps.iter().map(|pick| self.render_sound(pick, cx)));
        }
        if !inputs.is_empty() {
            rows.push(group_title("Microphones and inputs", None, cx));
            rows.extend(inputs.iter().map(|pick| self.render_sound(pick, cx)));
        }
        rows.push(group_title("Computer and mixer", None, cx));
        if mixer.is_empty() {
            rows.push(hint(
                "The mixer does not run, so its channels cannot be recorded.",
                cx,
            ));
        }
        rows.extend(mixer.iter().map(|pick| self.render_sound(pick, cx)));
        rows
    }

    fn render_videos(&self, width: f32, picks: &[Pick], cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rules = &self.setup.split.rules;
        let of = |kind| -> Vec<Pick> {
            let picks = picks.iter().filter(|pick| pick.kind == kind);
            picks.cloned().collect()
        };
        let asks = |kind| {
            let mut listed = self.listed.iter();
            listed.any(|it| it.info.kind == kind && it.video && Media::is_picker(&it.info.id))
        };
        let mut rows = Vec::new();
        if self.media().screens_denied() {
            rows.push(self.render_screen_permission(cx));
        }

        let screens = of(SourceKind::Display);
        let picks_screens = asks(SourceKind::Display);
        if picks_screens || !screens.is_empty() {
            // Where the desktop asks for each, nobody can say what "every" is.
            let rule = (!picks_screens).then(|| {
                self.render_rule(
                    "rule-screens",
                    "Every screen",
                    rules.screens,
                    |rules, on| rules.screens = on,
                    cx,
                )
            });
            rows.push(group_title("Screens", rule, cx));
            let add = picks_screens.then_some(PickTarget::Display);
            rows.push(self.render_cards(width, &screens, add, cx));
        }

        let windows = of(SourceKind::Window);
        let picks_windows = asks(SourceKind::Window);
        if picks_windows {
            rows.push(group_title("Windows", None, cx));
            rows.push(self.render_cards(width, &windows, Some(PickTarget::Window), cx));
        } else {
            for app in applications(&windows) {
                let own: Vec<Pick> = (windows.iter())
                    .filter(|window| window.about == app)
                    .cloned()
                    .collect();
                let is_on = rules.windows_of.contains(&app);
                let title = format!("Windows of {app}");
                let name = app.clone();
                let rule = self.render_rule(
                    format!("rule-windows-{app}"),
                    "Every window, also new ones",
                    is_on,
                    move |rules, on| {
                        rules.windows_of.retain(|other| *other != name);
                        if on {
                            rules.windows_of.push(name.clone());
                        }
                    },
                    cx,
                );
                rows.push(group_title(title, Some(rule), cx));
                rows.push(self.render_cards(width, &own, None, cx));
            }
            let rest: Vec<Pick> = (windows.iter())
                .filter(|window| window.about.is_empty())
                .cloned()
                .collect();
            if !rest.is_empty() {
                rows.push(group_title("Windows", None, cx));
                rows.push(self.render_cards(width, &rest, None, cx));
            }
        }

        let cameras = of(SourceKind::Camera);
        if !cameras.is_empty() {
            rows.push(group_title("Cameras", None, cx));
            rows.push(self.render_cards(width, &cameras, None, cx));
        }
        if rows.is_empty() {
            rows.push(hint("There is no screen, window or camera to record.", cx));
        }
        rows
    }

    /// The title of one of the two parts.
    fn render_part(
        &self,
        title: &'static str,
        about: &'static str,
        control: Option<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let tokens = cx.tokens();
        div()
            .w_full()
            .min_h(u(40.0))
            .pt(u(8.0))
            .flex()
            .items_center()
            .gap(u(8.0))
            .px(u(ROW_INSET))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tokens.text)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(u(text::SMALL))
                    .text_color(tokens.text_secondary)
                    .child(about),
            )
            .children(control)
            .into_any_element()
    }

    fn render_split_rate(&self, cx: &Context<Self>) -> AnyElement {
        let fps = self.setup.split.fps;
        choice(
            "split-fps",
            "Frame rate of the videos",
            rate_options(fps),
            &fps,
            |page, rate, cx| page.edit_setup(|setup| setup.split.fps = rate, cx),
            cx,
        )
    }

    fn render_rule(
        &self,
        id: impl Into<SharedString>,
        title: &'static str,
        is_on: bool,
        set: impl Fn(&mut SplitRules, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Checkbox::new(id.into())
            .small()
            .text_size(u(text::SMALL))
            .label(title)
            .checked(is_on)
            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                this.edit_rules(|rules| set(rules, *on), cx);
            }))
            .into_any_element()
    }

    fn render_cards(
        &self,
        width: f32,
        picks: &[Pick],
        add: Option<PickTarget>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let room = width - 2.0 * (PANEL_INSET + GAP);
        let columns = ((room + GAP) / (CARD + GAP)).floor().max(1.0);
        let card = ((room - GAP * (columns - 1.0)) / columns)
            .floor()
            .min(260.0);
        let cards = picks.iter().map(|pick| self.render_card(pick, card, cx));
        let cards: Vec<AnyElement> = cards.collect();
        let add = add.map(|target| self.render_add_card(target, card, cx));
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap(u(GAP))
            .px(u(GAP))
            .py(u(4.0))
            .children(cards)
            .children(add)
            .into_any_element()
    }

    fn render_card(&self, pick: &Pick, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let is_on = pick.is_on();
        let is_fixed = pick.is_matched || self.is_recorded(&pick.id);
        let name = SharedString::from(pick.source.name.clone());
        let thumb = self.split.thumbs.get(&pick.id);
        let seen = thumb.map(|thumb| thumb.read(cx));
        let size = seen.and_then(|thumb| thumb.size);
        let error = seen.and_then(|thumb| thumb.error.clone());
        let has_picture = seen.is_some_and(Thumb::has_picture);
        let rate = match &pick.source.media {
            IsoMedia::Video { fps: Some(fps), .. } => *fps,
            _ => self.setup.split.fps,
        };
        let rate = format!("{} fps", crate::ui::number(rate.as_f64()));
        let about = if pick.is_missing {
            "Not here now".to_owned()
        } else if let Some(error) = &error {
            error.clone()
        } else {
            match size {
                Some((width, height)) if is_on => format!("{width} \u{d7} {height}, {rate}"),
                Some((width, height)) => format!("{width} \u{d7} {height}"),
                None if is_on => rate,
                None if pick.kind == SourceKind::Window => String::new(),
                None => pick.about.clone(),
            }
        };
        let why = if pick.is_matched {
            Some("A rule has it recorded")
        } else if is_fixed {
            Some("It is recorded until the end of the recording")
        } else {
            None
        };
        let tip = why.map_or_else(|| name.clone(), |why| format!("{name}. {why}.").into());
        let height = (width * 9.0 / 16.0).round();
        let clicked = pick.clone();
        let (rest, hovered) = if is_on {
            (tokens.accent, tokens.accent)
        } else {
            (tokens.separator, tokens.outline)
        };
        div()
            .id(SharedString::from(format!("split-{}", pick.id)))
            .role(Role::CheckBox)
            .aria_label(format!("Record {name} into its own file"))
            .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
            .aria_disabled(is_fixed)
            .test_support()
            .tab_index(0)
            .w(u(width))
            .flex_none()
            .overflow_hidden()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(rest)
            .bg(tokens.raised)
            .hover(|style| style.border_color(hovered))
            .focus_visible(|style| style.border_color(tokens.accent))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(u(height))
                    .overflow_hidden()
                    .bg(tokens.window)
                    .when(!has_picture, |this| {
                        let sign = kind_icon(pick.kind);
                        this.flex().items_center().justify_center().child(icon(
                            sign,
                            24.0,
                            tokens.text_tertiary,
                        ))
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
                    ),
            )
            .child(
                div()
                    .px(u(8.0))
                    .py(u(4.0))
                    .child(
                        div()
                            .truncate()
                            .line_height(u(20.0))
                            .when(pick.is_missing, |this| {
                                this.text_color(tokens.text_tertiary)
                            })
                            .child(name),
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
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_pick(&clicked, cx)))
            .into_any_element()
    }

    /// Asks the desktop for one more screen or window.
    fn render_add_card(
        &self,
        target: PickTarget,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let is_waiting = self.output.picking() == Some(target);
        let (id, sign, title) = match target {
            PickTarget::Window => ("split-pick-window", "app-window", "Add a window\u{2026}"),
            _ => ("split-pick-screen", "monitor", "Add a screen\u{2026}"),
        };
        let about = if is_waiting {
            "Waiting for the desktop\u{2019}s dialog\u{2026}"
        } else {
            "Your desktop asks which"
        };
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(title)
            .test_support()
            .tab_index(0)
            .w(u(width))
            // As high as a card with a picture.
            .h(u((width * 9.0 / 16.0).round() + 44.0))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(4.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_dashed()
            .border_color(tokens.text_tertiary)
            .hover(|style| style.bg(tokens.hovered))
            .active(|style| style.bg(tokens.pressed))
            .focus_visible(|style| style.border_color(tokens.accent))
            .child(icon(sign, 20.0, tokens.text_secondary))
            .child(div().child(title))
            .child(
                div()
                    .px(u(8.0))
                    .text_center()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_secondary)
                    .child(about),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.pick_file(target, cx)))
            .into_any_element()
    }

    /// A sound with its check box and its level.
    fn render_sound(&self, pick: &Pick, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let is_on = pick.is_on();
        let is_fixed = pick.is_matched || self.is_recorded(&pick.id);
        let name = SharedString::from(pick.source.name.clone());
        let about = match () {
            () if pick.is_missing && Audio::is_app(&pick.id) => "Plays nothing now",
            () if pick.is_missing => "Not here now",
            () if pick.is_matched => "Recorded by the rule",
            () if Audio::is_apart(&pick.id) => "",
            () => &pick.about,
        };
        let about = SharedString::from(about.to_owned());
        let meter = self.split.meters.get(&pick.id).cloned();
        let clicked = pick.clone();
        div()
            .id(SharedString::from(format!("split-{}", pick.id)))
            .role(Role::CheckBox)
            .aria_label(format!("Record {name} into its own file"))
            .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
            .aria_disabled(is_fixed)
            .test_support()
            .tab_index(0)
            .h(u(32.0))
            .w_full()
            .flex()
            .items_center()
            .gap(u(12.0))
            .px(u(ROW_INSET - 1.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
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
            .children(meter.map(|meter| div().w(u(METER)).flex_none().child(meter)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_pick(&clicked, cx)))
            .into_any_element()
    }

    /// Where the files go, with the name of one.
    pub(super) fn render_place(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let context = NameContext {
            unix_ms: now.unwrap_or_default().as_millis() as u64,
            kind: "recording".into(),
            scene: self
                .scene()
                .map(|scene| scene.name.clone())
                .unwrap_or_default(),
            title: String::new(),
        };
        let folder = expand_template(&self.settings.name_template, &context);
        let example = match self.setup.split.sources.first() {
            Some(first) => first.file_path(self.settings.audio_files),
            None => IsoSource::video("Screen", SourceSpec::Display { id: "".into() })
                .file_path(self.settings.audio_files),
        };
        let place = SharedString::from(self.settings.output_folder().display().to_string());
        let example = SharedString::from(folder.join(example).display().to_string());
        let line = |label: &'static str, value: SharedString, id: &'static str| {
            let tip = value.clone();
            div()
                .w_full()
                .flex()
                .gap(u(8.0))
                .child(
                    div()
                        .w(u(56.0))
                        .flex_none()
                        .text_color(tokens.text_secondary)
                        .child(label),
                )
                .child(
                    div()
                        .id(id)
                        .role(Role::Label)
                        .aria_label(value.clone())
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(value),
                )
        };
        div()
            .id("split-place")
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(8.0))
            .px(u(PANEL_INSET + ROW_INSET))
            .py(u(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(u(200.0))
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .child(line("Folder", place, "split-folder"))
                    .child(line("Example", example, "split-example")),
            )
            .child(
                Button::new("split-change-folder")
                    .outline()
                    .small()
                    .title("Change folder\u{2026}")
                    .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
            )
            .child(
                Button::new("split-naming")
                    .outline()
                    .small()
                    .title("Naming")
                    .on_click(|_, _, cx| super::output::open_naming(cx)),
            )
            .into_any_element()
    }

    /// What was ticked, or how every file of the running recording is doing.
    pub(super) fn render_split_files(
        &mut self,
        window: &Window,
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
        let mut rows: Vec<AnyElement> = Vec::new();
        let rules = self.setup.split.rules.clone();
        let mut rule = |id: String, sign, title: String, remove: Box<dyn Fn(&mut SplitRules)>| {
            let trailing = icon_button("remove", "x", format!("Remove the rule: {title}"), cx)
                .xsmall()
                .on_click(cx.listener(move |this, _, _, cx| this.edit_rules(&remove, cx)));
            let row = Row::new(Lead::Icon(sign), title);
            let row = row.render(
                SharedString::from(id),
                Some(trailing.into_any_element()),
                cx,
            );
            rows.push(row.into_any_element());
        };
        if rules.screens {
            let off = Box::new(|rules: &mut SplitRules| rules.screens = false);
            rule(
                "ruled-screens".into(),
                "monitor",
                "Every screen".into(),
                off,
            );
        }
        for app in rules.windows_of {
            let (title, id) = (format!("Every window of {app}"), format!("ruled-{app}"));
            let off = Box::new(move |rules: &mut SplitRules| {
                rules.windows_of.retain(|other| *other != app);
            });
            rule(id, "app-window", title, off);
        }
        if rules.apps {
            let off = Box::new(|rules: &mut SplitRules| rules.apps = false);
            rule(
                "ruled-apps".into(),
                "volume-2",
                "Every application".into(),
                off,
            );
        }
        for pick in self.split_picks().into_iter().filter(|pick| pick.is_chosen) {
            let name = pick.source.name.clone();
            let id = SharedString::from(format!("chosen-{}", pick.id));
            let mut row = Row::new(Lead::Icon(kind_icon(pick.kind)), name.clone());
            row.is_quiet = pick.is_missing;
            if pick.is_missing {
                let is_app = Audio::is_app(&pick.id);
                row.about = if is_app { "Silent now" } else { "Not here now" }.into();
            }
            let trailing = icon_button("remove", "x", format!("Remove {name}"), cx)
                .xsmall()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let pick = Pick {
                        is_matched: false,
                        ..pick.clone()
                    };
                    this.toggle_pick(&pick, cx);
                }));
            let row = row.render(id, Some(trailing.into_any_element()), cx);
            rows.push(row.into_any_element());
        }
        if rows.is_empty() {
            rows.push(hint(
                if is_stacked(window) {
                    "Nothing is ticked yet. Tick screens, windows and sounds under Choose; each gets \
                     a file of its own."
                } else {
                    "Nothing is ticked yet. Tick screens, windows and sounds at the right; each gets \
                     a file of its own."
                },
                cx,
            ));
        }
        (head, rows)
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
            facts.push((clock(self.state.elapsed), quiet));
        }
        if let Some(frames) = track.frames.filter(|_| !is_bad) {
            let is_slow = frames.shortfall.is_some_and(|why| why.loses_frames());
            let color = if is_slow { tokens.danger } else { quiet };
            if let Some(rate) = measured(&frames, is_slow) {
                facts.push((rate, color));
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

/// The title of a group, with the rule for everything in it at the right end.
fn group_title(title: impl Into<SharedString>, rule: Option<AnyElement>, _: &App) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_end()
        .justify_between()
        .gap_x(u(8.0))
        .child(
            div()
                .flex_none()
                .max_w_full()
                .child(SectionHeader::new(title)),
        )
        .children(rule.map(|rule| div().flex_none().px(u(ROW_INSET)).pb(u(4.0)).child(rule)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_core::media::SourceInfo;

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
        let picker = SourceSpec::Display {
            id: "portal:display:1".into(),
        };
        let chosen = [
            split_source(&window("Then")).unwrap(),
            IsoSource::video("Screen", picker),
            IsoSource::audio("Old", "mixer:channel:9", SourceKind::Microphone),
        ];
        let rules = SplitRules {
            apps: true,
            ..SplitRules::default()
        };
        let picks = picks(&sources, &chosen, &rules);
        let names: Vec<_> = (picks.iter())
            .map(|pick| (pick.source.name.as_str(), pick.is_chosen, pick.is_matched))
            .collect();
        // Its title has changed since, and it is still the same window.
        let expected = [
            ("Then", true, false),
            ("Firefox", false, true),
            ("Screen", true, false),
            ("Old", true, false),
        ];
        assert_eq!(names, expected);
        let missing: Vec<_> = picks.iter().map(|pick| pick.is_missing).collect();
        assert_eq!(missing, [false, false, false, true]);
        assert_eq!(applications(&picks), ["Kate"]);
    }

    #[test]
    fn the_plan_says_how_many_files_there_will_be() {
        let screen = SourceSpec::Display { id: "a".into() };
        let sources = [
            IsoSource::video("Screen", screen),
            IsoSource::audio("Mic", "mixer:channel:1", SourceKind::Microphone),
            IsoSource::audio("Music", "mixer:channel:2", SourceKind::AppAudio),
        ];
        let none = SplitRules::default();
        assert_eq!(plan(&sources, &none).0, "Records 1 video and 2 sounds");
        assert_eq!(plan(&sources[..1], &none).0, "Records 1 video");
        assert_eq!(plan(&[], &none), ("Nothing is ticked yet".into(), true));
        let rules = SplitRules {
            screens: true,
            ..none
        };
        assert!(!plan(&[], &rules).1);
    }
}
