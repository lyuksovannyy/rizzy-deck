//! The effects of a channel or a mix: the chain as a list, and the settings of one effect.

use super::catalog_view::{CatalogEvent, CatalogView};
use super::graph::{EqCurve, Graph, GraphEvent, has_gain};
use super::reduction::{Reduction, has_reading};
use super::widgets::{IconToggle, Typing, note, report, text_button};
use crate::services::{
    AudioNews, ChainTarget, EFFECTS_DELAY_MS, RouteHealth, Services, Spectrum, VoiceChanger,
};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EmptyState, EntryMenu as _, EntryMenus as _, Removed, UndoBar, ask_name, confirm, does, icon,
    keyed_danger, keyed_item,
};
use crate::{bridge, builtin_keys};
use deck_audio::MixId;
use deck_dsp::presets::LoadedPresets;
use deck_dsp::{
    BandShape, ChainError, ChainHandle, ChainPreset, ChainSlot, EffectConfig, EffectKind, EqBand,
    GraphicPreset, MAX_BANDS, MAX_EFFECTS, NodeId, ParametricEqParams,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

/// Below this width of the page, in design pixels, the settings are under the list.
const NARROW: f32 = 560.0;
/// The width of the list, in design pixels.
const LIST: f32 = 284.0;
/// Where everything in the view starts, in design pixels.
pub(super) const EDGE: f32 = 20.0;
/// Most of an equalizer's gain, up and down.
const MAX_GAIN: f32 = 30.0;

/// The user is done.
pub struct Closed;

/// Something in the panel that has a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    /// The level of the channel before its effects.
    Input,
    /// A parameter by its key.
    Param(&'static str),
    /// The frequency of the band chosen.
    Frequency,
    /// The gain of the band chosen.
    Gain,
    /// The Q of the band chosen.
    Width,
}

/// One effect of the chain.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Node {
    pub id: NodeId,
    pub config: EffectConfig,
    pub bypassed: bool,
    /// Whether the voice changer put it there.
    pub is_voice: bool,
}

/// What is read from the services.
#[derive(Debug, Clone, Default, PartialEq)]
struct State {
    /// The channel or the mix still exists.
    exists: bool,
    name: SharedString,
    /// For channels.
    input_db: Option<f32>,
    nodes: Vec<Node>,
    enabled: bool,
    sample_rate: u32,
    delay_ms: f32,
    /// How many routes are heard without these effects, because those do not work on them.
    without: usize,
}

/// The effects of each channel and mix before a preset replaced them. The page keeps it, because the
/// view is a new one each time it is opened.
pub type Undo = Rc<RefCell<BTreeMap<ChainTarget, Vec<ChainSlot>>>>;

/// What can be brought back from the bar at the bottom.
enum Gone {
    /// One effect, with its place.
    One {
        at: usize,
        slot: ChainSlot,
        of_voice: bool,
    },
    /// All that were there before, which [`Undo`] keeps.
    All { emptied: bool },
}

/// An effect that is dragged to another place.
#[derive(Clone)]
struct DraggedEffect {
    id: NodeId,
    name: SharedString,
}

/// What is under the pointer meanwhile.
struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .px(u(12.0))
            .py(u(6.0))
            .rounded(px(radius::CONTROL))
            .bg(tokens.raised)
            .border_1()
            .border_color(tokens.outline)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.0.clone())
    }
}

/// The view.
pub struct EffectsView {
    pub(super) services: Services,
    voice: VoiceChanger,
    target: ChainTarget,
    state: State,
    /// The effect whose settings are shown; none for the input of the channel.
    selected: Option<NodeId>,
    /// The band of the equalizer that is chosen.
    pub(super) band: usize,
    /// The number that is being typed.
    pub(super) typing: Option<(Field, Typing)>,
    undo: Undo,
    /// The user's own presets, read when the view opened and after each change.
    presets: Arc<LoadedPresets>,
    /// What was removed or replaced a moment ago.
    removed: Option<Removed<Gone>>,
    catalog: Option<Entity<CatalogView>>,
    graph: Entity<Graph>,
    /// The small bars in the list.
    readings: HashMap<NodeId, Entity<Reduction>>,
    /// The bar above the settings.
    pub(super) reading: Entity<Reduction>,
    spectrum: Option<Spectrum>,
    last_tick: Instant,
    ticks: Option<Task<()>>,
    focus: FocusHandle,
    /// Where the selected effect is, for its menu.
    current_row: FocusHandle,
    /// The height that the picture keeps while the menu of an effect is open, which would not be at its
    /// effect any more otherwise: whether it is the high one.
    kept_height: Option<bool>,
    /// How often a right click opened the menu of an effect. One menu can replace another, and what
    /// closes the first is told only after that click.
    right_clicks: usize,
    list_scroll: ScrollHandle,
    pub(super) panel_scroll: ScrollHandle,
    pub(super) width: f32,
    _tasks: [Task<()>; 3],
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl EventEmitter<Closed> for EffectsView {}

impl EffectsView {
    /// The effects of `target`.
    pub fn new(
        target: ChainTarget,
        undo: Undo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let services = Services::global(cx).clone();
        let voice = services.voice.clone();
        let tasks = [
            bridge::deliver(
                services.audio.subscribe(),
                cx,
                |this: &mut Self, news, cx| {
                    let target = this.target;
                    let restarted = |news: &AudioNews| match news {
                        AudioNews::EngineRestarted => true,
                        AudioNews::ChainMoved(moved) => *moved == target,
                        _ => false,
                    };
                    if news.iter().any(restarted) && this.ticks.is_some() {
                        // The chain runs somewhere else now, with another analyzer.
                        this.spectrum = None;
                        this.spectrum = this.services.audio.spectrum(this.target).ok();
                    }
                    if (news.iter()).any(|news| !matches!(news, AudioNews::Engine(_))) {
                        this.refresh(cx);
                    }
                },
            ),
            bridge::deliver(voice.subscribe(), cx, |this, _, cx| this.refresh(cx)),
            bridge::deliver(services.routes.subscribe(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
        ];
        let view = cx.weak_entity();
        let graph = cx.new(|_| {
            Graph::new(move |menu, cx| match view.upgrade() {
                Some(view) => Self::band_menu(&view, menu, cx),
                None => menu,
            })
        });
        cx.subscribe(&graph, |this, _, event, cx| this.on_graph(*event, cx))
            .detach();
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        let mut this = Self {
            services,
            voice,
            target,
            state: State::default(),
            selected: None,
            band: 0,
            typing: None,
            undo,
            presets: Arc::default(),
            removed: None,
            catalog: None,
            graph,
            readings: HashMap::new(),
            reading: cx.new(|_| Reduction::new(EffectKind::Compressor)),
            spectrum: None,
            last_tick: Instant::now(),
            ticks: None,
            focus,
            current_row: cx.focus_handle(),
            kept_height: None,
            right_clicks: 0,
            list_scroll: ScrollHandle::new(),
            panel_scroll: ScrollHandle::new(),
            width: 0.0,
            _tasks: tasks,
            renders: 0,
        };
        this.read_presets(cx);
        this.refresh(cx);
        this.selected = this.state.nodes.first().map(|node| node.id);
        this.show_selected(cx);
        this
    }

    /// Whose effects these are.
    pub fn target(&self) -> ChainTarget {
        self.target
    }

    /// The effect whose settings are shown.
    pub fn selected(&self) -> Option<NodeId> {
        self.selected
    }

    /// The picture above the effects.
    pub fn graph(&self) -> &Entity<Graph> {
        &self.graph
    }

    /// The width of the page, in design pixels.
    pub fn set_width(&mut self, width: f32) {
        self.width = width;
    }

    pub(super) fn is_narrow(&self) -> bool {
        self.width < NARROW
    }

    /// Follows the sound from now on, or stops.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        if !live {
            self.ticks = None;
            self.spectrum = None;
        } else if self.ticks.is_none() {
            self.spectrum = self.services.audio.spectrum(self.target).ok();
            self.last_tick = Instant::now();
            // Comes thirty times a second, which is as often as the pictures need to change.
            let ticks = self.services.audio.subscribe_meters();
            self.ticks = Some(bridge::deliver(ticks, cx, |this, _, cx| this.tick(cx)));
        }
    }

    /// Hands what is measured to the pictures. Only those that change are drawn again.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_tick);
        self.last_tick = now;
        if let Some(spectrum) = &mut self.spectrum {
            let levels = spectrum.update(elapsed).to_vec();
            if let Some(analyzer) = spectrum.analyzer() {
                self.graph.update(cx, |graph, cx| {
                    graph.follow(&levels, |bin| analyzer.frequency(bin), cx);
                });
            }
        }
        if self.readings.is_empty() {
            return;
        }
        let ids: Vec<NodeId> = self.readings.keys().copied().collect();
        let measured = self.services.audio.with_chain(self.target, |chain| {
            (ids.into_iter())
                .filter_map(|id| Some((id, chain.telemetry(id).ok()?)))
                .collect::<Vec<_>>()
        });
        for (id, telemetry) in measured.unwrap_or_default() {
            if let Some(view) = self.readings.get(&id) {
                view.update(cx, |view, cx| view.follow(telemetry, cx));
            }
            if self.selected == Some(id) {
                (self.reading).update(cx, |view, cx| view.follow(telemetry, cx));
            }
        }
    }

    fn read(&self) -> State {
        let voice = self.voice.nodes(self.target);
        let config = self.services.audio.config().unwrap_or_default();
        let mut is_for_routes = false;
        let (exists, name, input_db) = match self.target {
            ChainTarget::Channel(id) => match config.channel(id) {
                // It has no input: each route has a volume of its own.
                Some(channel) if channel.source.is_outside() => {
                    is_for_routes = true;
                    (true, channel.name.clone(), None)
                }
                Some(channel) => (true, channel.name.clone(), Some(channel.input_gain_db)),
                None => (false, String::new(), None),
            },
            ChainTarget::Mix(MixId::Monitor) => (true, "Monitor mix".into(), None),
            ChainTarget::Mix(MixId::Stream) => (true, "Stream mix".into(), None),
            ChainTarget::Mix(MixId::Microphone) => (true, "Microphone mix".into(), None),
        };
        // Not while the chain is held: the routes ask for it, too.
        let (mut with, mut without) = (0, 0);
        if is_for_routes {
            for route in self.services.routes.list() {
                match route.effects_problem {
                    _ if route.health != RouteHealth::Active => {}
                    Some(_) => without += 1,
                    None => with += 1,
                }
            }
        }
        let state = self.services.audio.with_chain(self.target, |chain| {
            let sample_rate = chain.spec().sample_rate;
            let mut delay_ms = chain.latency_samples() as f32 * 1000.0 / sample_rate.max(1) as f32;
            let is_active = chain.is_enabled() && chain.nodes().iter().any(|node| !node.bypassed);
            // A route without effects is not late either.
            if is_for_routes && is_active && (with > 0 || without == 0) {
                delay_ms += EFFECTS_DELAY_MS.unwrap_or_default() as f32;
            }
            State {
                exists,
                name: name.into(),
                input_db,
                nodes: (chain.nodes().iter())
                    .map(|node| Node {
                        id: node.id,
                        config: node.config.clone(),
                        bypassed: node.bypassed,
                        is_voice: voice.contains(&node.id),
                    })
                    .collect(),
                enabled: chain.is_enabled(),
                sample_rate,
                delay_ms,
                without: if is_active { without } else { 0 },
            }
        });
        state.unwrap_or_default()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = self.read();
        if state == self.state {
            return;
        }
        if self.state.exists && !state.exists && self.services.audio.mixer().is_ok() {
            cx.emit(Closed);
        }
        let old = std::mem::replace(&mut self.state, state);
        if let Some(id) = self.selected
            && self.index_of(id).is_none()
        {
            // Goes to what took its place.
            let at = old.nodes.iter().position(|node| node.id == id);
            let at = at
                .unwrap_or_default()
                .min(self.state.nodes.len().saturating_sub(1));
            self.selected = self.state.nodes.get(at).map(|node| node.id);
            self.typing = None;
        }
        self.readings
            .retain(|id, _| self.state.nodes.iter().any(|node| node.id == *id));
        for node in &self.state.nodes {
            let kind = node.config.kind();
            if has_reading(kind) && !self.readings.contains_key(&node.id) {
                let view = cx.new(|_| Reduction::new(kind));
                self.readings.insert(node.id, view);
            }
        }
        self.show_selected(cx);
        cx.notify();
    }

    fn index_of(&self, id: NodeId) -> Option<usize> {
        self.state.nodes.iter().position(|node| node.id == id)
    }

    pub(super) fn current(&self) -> Option<&Node> {
        let id = self.selected?;
        self.state.nodes.iter().find(|node| node.id == id)
    }

    /// The equalizer whose settings are shown.
    pub(super) fn equalizer(&self) -> Option<&ParametricEqParams> {
        match &self.current()?.config {
            EffectConfig::ParametricEq(params) => Some(params),
            _ => None,
        }
    }

    pub(super) fn input_db(&self) -> Option<f32> {
        self.state.input_db
    }

    /// Shows the effect chosen in the picture and in the bar above the settings.
    fn show_selected(&mut self, cx: &mut Context<Self>) {
        let curve = self.equalizer().map(|params| EqCurve {
            params: params.clone(),
            selected: (!params.bands.is_empty()).then(|| self.band.min(params.bands.len() - 1)),
            active: self.state.enabled && self.current().is_some_and(|node| !node.bypassed),
            sample_rate: self.state.sample_rate,
        });
        if let Some(selected) = curve.as_ref().and_then(|curve| curve.selected) {
            self.band = selected;
        }
        self.graph.update(cx, |graph, cx| graph.set_eq(curve, cx));
        if let Some(kind) = self.current().map(|node| node.config.kind()) {
            self.reading.update(cx, |view, cx| view.set_kind(kind, cx));
        }
    }

    /// Shows the settings of another effect, or of the input.
    pub fn select(&mut self, id: Option<NodeId>, cx: &mut Context<Self>) {
        self.catalog = None;
        self.kept_height = None;
        if self.selected != id {
            self.selected = id;
            self.band = 0;
            self.typing = None;
            self.panel_scroll.set_offset(point(px(0.0), px(0.0)));
            self.show_selected(cx);
        }
        cx.notify();
    }

    /// Whether the picture has the curve of an equalizer, which needs more height.
    fn is_tall(&self) -> bool {
        self.equalizer().is_some() && self.catalog.is_none()
    }

    /// Whether the picture has that height now.
    fn shows_tall(&self) -> bool {
        self.kept_height.unwrap_or_else(|| self.is_tall())
    }

    /// Selects the effect below the pointer, whose menu opens then. Nothing moves until it is closed.
    fn right_click(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let (was_tall, offset) = (self.shows_tall(), self.panel_scroll.offset());
        self.focus.focus(window, cx);
        self.select(Some(id), cx);
        self.kept_height = Some(was_tall);
        self.right_clicks += 1;
        if self.is_narrow() {
            // The list is in there, too.
            self.panel_scroll.set_offset(offset);
        }
    }

    /// What can be done with an effect.
    fn node_menu(this: &Entity<Self>, menu: PopupMenu, id: NodeId, cx: &App) -> PopupMenu {
        let view = this.read(cx);
        let Some(at) = view.index_of(id) else {
            return menu;
        };
        let node = &view.state.nodes[at];
        let label = match node.bypassed {
            true => "Switch on",
            false => "Switch off",
        };
        // The effects of the voice changer come last and stay there.
        let last = view.place(usize::MAX).saturating_sub(1);
        let (up, down) = (
            &builtin_keys::MOVE_EFFECT_UP,
            &builtin_keys::MOVE_EFFECT_DOWN,
        );
        menu.item(does(
            this,
            keyed_item(label, "Space"),
            move |this, _, cx| {
                this.toggle(id, cx);
            },
        ))
        .separator()
        .item(does(
            this,
            keyed_item("Move up", up.shown(cx)).disabled(node.is_voice || at == 0),
            move |this, _, cx| this.move_to(id, at.saturating_sub(1), cx),
        ))
        .item(does(
            this,
            keyed_item("Move down", down.shown(cx)).disabled(node.is_voice || at >= last),
            move |this, _, cx| this.move_to(id, at + 1, cx),
        ))
        .separator()
        .item(does(
            this,
            keyed_danger("Remove", "Delete"),
            move |this, _, cx| this.remove(id, cx),
        ))
    }

    /// Changes the chain, and says so if that did not work.
    fn edit<T>(
        &mut self,
        what: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ChainHandle) -> Result<T, ChainError>,
    ) -> Option<T> {
        let result = self.services.audio.with_chain(self.target, change);
        let result = report(what, result, &self.services)
            .and_then(|result| report(what, result, &self.services));
        self.refresh(cx);
        result
    }

    pub(super) fn set_config(&mut self, config: EffectConfig, cx: &mut Context<Self>) {
        if let Some(id) = self.selected {
            self.set_config_of(id, config, cx);
        }
    }

    pub(super) fn set_config_of(
        &mut self,
        id: NodeId,
        config: EffectConfig,
        cx: &mut Context<Self>,
    ) {
        self.edit("The effect was not changed", cx, |chain| {
            chain.set_config(id, config)
        });
    }

    /// The settings of an effect as they are now.
    pub(super) fn config_of(&self, id: NodeId) -> Option<EffectConfig> {
        let config = self.services.audio.with_chain(self.target, |chain| {
            let node = chain.nodes().iter().find(|node| node.id == id);
            node.map(|node| node.config.clone())
        });
        config.ok().flatten()
    }

    /// Where an effect may go: the ones of the voice stay together at the end.
    fn place(&self, wanted: usize) -> usize {
        let voice = self.state.nodes.iter().position(|node| node.is_voice);
        match voice {
            Some(first) => wanted.min(first),
            None => wanted.min(self.state.nodes.len()),
        }
    }

    /// Adds an effect after the one chosen.
    pub fn add(&mut self, kind: EffectKind, cx: &mut Context<Self>) {
        let after = self.selected.and_then(|id| self.index_of(id));
        let index = self.place(match (after, self.state.nodes.is_empty()) {
            (Some(after), _) => after + 1,
            (None, _) => usize::MAX,
        });
        let config = initial_config(kind);
        let added = self.edit("The effect was not added", cx, |chain| {
            chain.insert(index, config)
        });
        if let Some(id) = added {
            self.select(Some(id), cx);
        }
    }

    /// Takes an effect out.
    pub fn remove(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let gone = self.index_of(id).map(|at| {
            let node = &self.state.nodes[at];
            Gone::One {
                at,
                slot: ChainSlot {
                    effect: node.config.clone(),
                    bypassed: node.bypassed,
                },
                of_voice: node.is_voice,
            }
        });
        let done = self.edit("The effect was not removed", cx, |chain| chain.remove(id));
        if let (Some(()), Some(gone)) = (done, gone) {
            self.offer_undo(gone, cx);
        }
    }

    fn offer_undo(&mut self, gone: Gone, cx: &mut Context<Self>) {
        self.removed = Some(Removed::new(gone, cx, |this, cx| {
            this.removed = None;
            cx.notify();
        }));
        cx.notify();
    }

    /// Brings back what was removed or replaced last.
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(removed) = self.removed.take() else {
            return;
        };
        match removed.what {
            Gone::One { at, slot, of_voice } => {
                let back = self.voice.put_back(self.target, at, slot, of_voice);
                let back = report("The effect was not brought back", back, &self.services);
                self.refresh(cx);
                if back.is_some() {
                    self.select(back, cx);
                }
            }
            Gone::All { .. } => {
                let before = self.undo.borrow().get(&self.target).cloned();
                if let Some(before) = before {
                    self.load(&before, cx);
                    self.removed = None;
                }
            }
        }
        // The button that had the keyboard is gone.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn render_undo(&self, cx: &Context<Self>) -> Option<UndoBar> {
        let undo = cx.listener(|this, _, window, cx| this.undo(window, cx));
        let bar = match &self.removed.as_ref()?.what {
            Gone::One { slot, .. } => UndoBar::new(slot.effect.kind().name(), "the effect", undo),
            Gone::All { emptied: true } => UndoBar::titled("Removed all effects", undo),
            Gone::All { emptied: false } => UndoBar::titled("Replaced the effects", undo),
        };
        Some(bar.on_close(cx.listener(|this, _, _, cx| {
            this.removed = None;
            cx.notify();
        })))
    }

    /// Switches an effect off, or on again.
    pub fn toggle(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let bypassed = !self.state.nodes[index].bypassed;
        self.edit("The effect was not switched", cx, |chain| {
            chain.set_bypassed(id, bypassed)
        });
    }

    /// Moves an effect to a place in the list.
    pub fn move_to(&mut self, id: NodeId, index: usize, cx: &mut Context<Self>) {
        let Some(from) = self.index_of(id) else {
            return;
        };
        if self.state.nodes[from].is_voice {
            return;
        }
        // The effect leaves its place before it takes the new one.
        let movable = self.place(usize::MAX);
        let index = index.min(movable.saturating_sub(1));
        if index != from {
            self.edit("The effect was not moved", cx, |chain| {
                chain.move_to(id, index)
            });
        }
    }

    fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.edit("The effects were not switched", cx, |chain| {
            chain.set_enabled(enabled);
            Ok(())
        });
    }

    /// Changes a number in the panel.
    pub(super) fn set(&mut self, field: Field, value: f32, cx: &mut Context<Self>) {
        match field {
            Field::Input => {
                let ChainTarget::Channel(id) = self.target else {
                    return;
                };
                let result = match self.services.audio.mixer() {
                    Ok(mixer) => (mixer.set_input_gain(id, value)).map_err(|e| e.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                report("The level was not changed", result, &self.services);
                self.refresh(cx);
            }
            Field::Param(key) => {
                if let Some(id) = self.selected {
                    self.edit("The effect was not changed", cx, |chain| {
                        chain.set_param(id, key, value)
                    });
                }
            }
            Field::Frequency => self.edit_band(cx, |band| band.freq_hz = value),
            Field::Gain => self.edit_band(cx, |band| band.gain_db = value),
            Field::Width => self.edit_band(cx, |band| band.q = value),
        }
    }

    /// Changes the equalizer that is shown.
    pub(super) fn edit_eq(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ParametricEqParams),
    ) {
        if let Some(mut params) = self.equalizer().cloned() {
            change(&mut params);
            self.set_config(EffectConfig::ParametricEq(params), cx);
        }
    }

    /// Changes the band that is chosen.
    pub(super) fn edit_band(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut EqBand)) {
        let index = self.band;
        self.edit_eq(cx, |params| {
            if let Some(band) = params.bands.get_mut(index) {
                change(band);
            }
        });
    }

    pub(super) fn select_band(&mut self, band: usize, cx: &mut Context<Self>) {
        self.band = band;
        self.typing = None;
        self.show_selected(cx);
        cx.notify();
    }

    pub(super) fn add_band(&mut self, hz: f32, db: f32, cx: &mut Context<Self>) {
        let Some(count) = self.equalizer().map(|params| params.bands.len()) else {
            return;
        };
        if count >= MAX_BANDS {
            return;
        }
        self.band = count;
        self.edit_eq(cx, |params| params.bands.push(EqBand::bell(hz, db, 1.0)));
    }

    pub(super) fn remove_band(&mut self, band: usize, cx: &mut Context<Self>) {
        self.edit_eq(cx, |params| {
            if band < params.bands.len() {
                params.bands.remove(band);
            }
        });
    }

    fn on_graph(&mut self, event: GraphEvent, cx: &mut Context<Self>) {
        match event {
            GraphEvent::Select(band) => self.select_band(band, cx),
            GraphEvent::Move { band, hz, db } => {
                self.select_band(band, cx);
                self.edit_band(cx, |band| {
                    band.freq_hz = hz;
                    if has_gain(band.shape) {
                        band.gain_db = db.clamp(-MAX_GAIN, MAX_GAIN);
                    }
                });
            }
            GraphEvent::Width { band, q } => {
                self.select_band(band, cx);
                self.edit_band(cx, |band| band.q = q);
            }
            GraphEvent::Add { hz, db } => self.add_band(hz, db, cx),
            GraphEvent::Remove(band) => self.remove_band(band, cx),
        }
    }

    /// Lets the user type a number, starting with `text`.
    pub(super) fn type_into(
        &mut self,
        field: Field,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typing = Typing::open(
            text,
            window,
            cx,
            |this: &Self| this.typing.as_ref().map(|(_, typing)| typing),
            move |this, typed, enter, window, cx| {
                this.typing = None;
                // The text is rounded, so one that was left as it was must not be read back.
                if let Some(value) = typed.and_then(|typed| super::values::parse(&typed)) {
                    this.set(field, value, cx);
                }
                if enter {
                    this.focus.focus(window, cx);
                }
            },
        );
        self.typing = Some((field, typing));
        cx.notify();
    }

    /// Opens the list of effects to add one.
    pub fn open_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.nodes.len() >= MAX_EFFECTS {
            return;
        }
        let catalog = cx.new(|cx| CatalogView::new(window, cx));
        cx.subscribe_in(&catalog, window, |this, _, event, window, cx| {
            this.close_catalog(window, cx);
            if let CatalogEvent::Chosen(kind) = event {
                this.add(*kind, cx);
            }
        })
        .detach();
        self.catalog = Some(catalog);
        cx.notify();
    }

    fn close_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.catalog = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Replaces the effects, except those of the voice.
    pub fn load(&mut self, slots: &[ChainSlot], cx: &mut Context<Self>) {
        let old = self.own_slots();
        let result = self.voice.replace_others(self.target, slots);
        if report("The effects were not changed", result, &self.services).is_some() {
            let is_worth_it = !old.is_empty();
            self.undo.borrow_mut().insert(self.target, old);
            if is_worth_it {
                let emptied = slots.is_empty();
                self.offer_undo(Gone::All { emptied }, cx);
            }
        }
        self.catalog = None;
        self.refresh(cx);
        self.select(self.state.nodes.first().map(|node| node.id), cx);
    }

    /// The effects without those of the voice.
    fn own_slots(&self) -> Vec<ChainSlot> {
        (self.state.nodes.iter())
            .filter(|node| !node.is_voice)
            .map(|node| ChainSlot {
                effect: node.config.clone(),
                bypassed: node.bypassed,
            })
            .collect()
    }

    /// Reads the user's presets in the background.
    fn read_presets(&self, cx: &mut Context<Self>) {
        let folder = self.services.audio.presets_dir().to_owned();
        let read = (cx.background_executor())
            .spawn(async move { deck_dsp::load_presets(&folder).map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            // Fails only when the view was closed.
            let _ = this.update(cx, |this, cx| {
                let what = "Your presets could not be read";
                if let Some(presets) = report(what, read, &this.services) {
                    for error in &presets.errors {
                        log::warn!("a preset is left out: {error}");
                    }
                    this.presets = Arc::new(presets);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Changes the files of the presets in the background, which goes on when the view is closed.
    fn change_presets(
        &self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&Services) + Send + 'static,
    ) {
        let services = self.services.clone();
        let changed = cx
            .background_executor()
            .spawn(async move { change(&services) });
        let this = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            changed.await;
            // Fails only when the view was closed.
            let _ = this.update(cx, |this, cx| this.read_presets(cx));
        })
        .detach();
    }

    /// Saves the effects as a preset of the user's.
    pub fn save_as(&mut self, name: &str, cx: &mut Context<Self>) {
        let preset = ChainPreset::new(name, self.own_slots());
        self.change_presets(cx, move |services| {
            let result = preset.save(services.audio.presets_dir());
            if report("The preset was not saved", result, services).is_some() {
                let title = format!("Saved \u{201c}{}\u{201d}", preset.name);
                let text = "It is in the Presets menu of every channel and mix.";
                services.notify.success(title, text);
            }
        });
    }

    fn ask_to_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        ask_name(
            "Save effects as preset",
            "A preset of yours with the same name is replaced.",
            "Save preset",
            "",
            window,
            cx,
            move |name, _, cx| {
                // Fails only when the view was closed.
                let _ = this.update(cx, |this, cx| this.save_as(&name, cx));
            },
        );
    }

    fn ask_to_delete(
        &mut self,
        path: PathBuf,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        confirm(
            format!("Delete the preset \u{201c}{name}\u{201d}?"),
            "Channels that use its effects keep them.",
            "Delete",
            window,
            cx,
            move |_, cx| {
                let path = path.clone();
                // Fails only when the view was closed.
                let _ = this.update(cx, |this, cx| {
                    this.change_presets(cx, move |services| {
                        let result = deck_dsp::delete_preset(&path);
                        report("The preset was not deleted", result, services);
                    });
                });
            },
        );
    }

    fn presets_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        fn does(
            this: &Entity<EffectsView>,
            item: PopupMenuItem,
            action: impl Fn(&mut EffectsView, &mut Window, &mut Context<EffectsView>) + 'static,
        ) -> PopupMenuItem {
            let this = this.downgrade();
            item.on_click(move |_, window, cx| {
                // Fails only when the view was closed.
                let _ = this.update(cx, |this, cx| action(this, window, cx));
            })
        }
        let view = this.read(cx);
        let empty = view.own_slots().is_empty();
        let own = view.presets.clone();
        let mut menu = menu.max_h(px(440.0)).scrollable(true);
        let before = view.undo.borrow().get(&view.target).cloned();
        if let Some(before) = before {
            let item = PopupMenuItem::new("Bring back the effects from before");
            menu = menu
                .item(does(this, item, move |this, _, cx| this.load(&before, cx)))
                .separator();
        }
        if matches!(view.target, ChainTarget::Channel(_)) {
            menu = menu.label("Microphone");
            for preset in deck_dsp::microphone_presets() {
                let item = PopupMenuItem::new(preset.name.clone());
                menu = menu.item(does(this, item, move |this, _, cx| {
                    this.load(&preset.effects, cx);
                }));
            }
            menu = menu.separator();
        }
        if !own.presets.is_empty() {
            menu = menu.label("Yours");
            for (_, preset) in own.presets.clone() {
                let item = PopupMenuItem::new(preset.name.clone());
                menu = menu.item(does(this, item, move |this, _, cx| {
                    this.load(&preset.effects, cx);
                }));
            }
            menu = menu.separator();
        }
        let save = PopupMenuItem::new("Save as preset\u{2026}").disabled(empty);
        menu = menu.item(does(this, save, |this, window, cx| {
            this.ask_to_save(window, cx);
        }));
        if !own.presets.is_empty() {
            let view = this.clone();
            menu = menu.submenu("Delete preset", window, cx, move |menu, _, _| {
                let menu = menu.max_h(px(360.0)).scrollable(true);
                (own.presets.iter()).fold(menu, |menu, (path, preset)| {
                    let (path, name) = (path.clone(), preset.name.clone());
                    let item = PopupMenuItem::new(name.clone());
                    menu.item(does(&view, item, move |this, window, cx| {
                        this.ask_to_delete(path.clone(), &name, window, cx);
                    }))
                })
            });
        }
        let clear = PopupMenuItem::new("Remove all effects").disabled(empty);
        menu.item(does(this, clear, |this, _, cx| this.load(&[], cx)))
    }

    /// Goes through the list, from the input to the last effect.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let input = usize::from(self.state.input_db.is_some());
        let count = self.state.nodes.len() + input;
        if count == 0 {
            return;
        }
        let at = match self.selected.and_then(|id| self.index_of(id)) {
            Some(at) => at + input,
            None => 0,
        };
        let to = at.saturating_add_signed(by).min(count - 1);
        self.list_scroll.scroll_to_item(to);
        let id = (to >= input).then(|| self.state.nodes[to - input].id);
        self.select(id, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.function || modifiers.shift {
            return;
        }
        let at = self.selected.and_then(|id| Some((id, self.index_of(id)?)));
        match (stroke.key.as_str(), modifiers.alt, at) {
            ("up", false, _) => self.step(-1, cx),
            ("down", false, _) => self.step(1, cx),
            (_, _, Some((id, at))) if builtin_keys::MOVE_EFFECT_UP.pressed(stroke) => {
                self.move_to(id, at.saturating_sub(1), cx)
            }
            (_, _, Some((id, at))) if builtin_keys::MOVE_EFFECT_DOWN.pressed(stroke) => {
                self.move_to(id, at + 1, cx)
            }
            ("delete" | "backspace", false, Some((id, _))) => self.remove(id, cx),
            ("space", false, Some((id, _))) => self.toggle(id, cx),
            ("a" | "insert", false, _) => self.open_catalog(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_header(&self, cx: &Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let this = cx.weak_entity();
        div()
            .flex_none()
            .h(u(44.0))
            .flex()
            .items_center()
            .gap(u(8.0))
            .px(u(EDGE))
            .border_b_1()
            .border_color(tokens.separator)
            .child(
                // The icon is on the line of everything below, and not the area around it.
                div().ml(u(-(IconToggle::SIZE - 14.0) / 2.0)).child(
                    IconToggle::new("back", "arrow-left", "Back to the channels")
                        .key("Esc")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.text)
                    .child(match self.is_narrow() {
                        true => self.state.name.clone(),
                        false => format!("{} effects", self.state.name).into(),
                    }),
            )
            .when(self.state.without > 0 && !self.is_narrow(), |this| {
                let text = match self.state.without {
                    1 => "1 route is heard without them".to_owned(),
                    count => format!("{count} routes are heard without them"),
                };
                this.child(
                    note(text.clone(), cx)
                        .id("without-effects")
                        .role(Role::Status)
                        .aria_label(text)
                        .test_support()
                        .flex_none()
                        .text_color(tokens.warning),
                )
            })
            .when(self.state.delay_ms >= 0.5 && !self.is_narrow(), |this| {
                this.child(note(format!("{:.0} ms delay", self.state.delay_ms), cx).flex_none())
            })
            .child(text_button("presets", None, "Presets", cx).dropdown_menu(
                move |menu, window, cx| match this.upgrade() {
                    Some(this) => Self::presets_menu(&this, menu, window, cx),
                    None => menu,
                },
            ))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        div()
                            .text_color(tokens.text_secondary)
                            .child(match self.is_narrow() {
                                true => "On",
                                false => "Effects on",
                            }),
                    )
                    .child(
                        Switch::new("enabled")
                            .small()
                            .checked(self.state.enabled)
                            .accessibility_label("Effects on")
                            .tooltip(match self.state.enabled {
                                true => "Switch all effects off",
                                false => "Switch the effects on",
                            })
                            .on_change(
                                cx.listener(|this, on: &bool, _, cx| this.set_enabled(*on, cx)),
                            ),
                    ),
            )
    }

    /// What all rows of the list have in common.
    fn row(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: bool,
        keyboard: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let tokens = cx.tokens();
        let (rest, hovered, pressed) = match selected {
            true => (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            ),
            false => (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed),
        };
        div()
            .id(id)
            .role(Role::ListBoxOption)
            .aria_label(label)
            .aria_selected(selected)
            .h(u(36.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(8.0))
            .pl(u(8.0))
            .pr(u(4.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(match selected && keyboard {
                true => tokens.accent,
                false => tokens.accent.opacity(0.0),
            })
            .bg(rest)
            .hover(move |style| style.bg(hovered))
            .active(move |style| style.bg(pressed))
    }

    fn render_node(&self, index: usize, keyboard: bool, cx: &Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let node = &self.state.nodes[index];
        let id = node.id;
        let name = SharedString::from(node.config.kind().name());
        let active = self.state.enabled && !node.bypassed;
        let label = match (node.bypassed, node.is_voice) {
            (true, _) => format!("{name}, off"),
            (false, true) => format!("{name}, voice changer"),
            (false, false) => name.to_string(),
        };
        let over = tokens.accent;
        let dragged = DraggedEffect {
            id,
            name: name.clone(),
        };
        self.row(
            ("node", index),
            label,
            self.selected == Some(id),
            keyboard,
            cx,
        )
        .test_support()
        .when(!node.is_voice, |this| {
            this.on_drag(dragged, |dragged, _, _, cx| {
                cx.new(|_| DragLabel(dragged.name.clone()))
            })
            .can_drop(move |dragged, _, _| {
                (dragged.downcast_ref::<DraggedEffect>()).is_some_and(|dragged| dragged.id != id)
            })
            .drag_over::<DraggedEffect>(move |style, _, _, _| style.border_color(over))
            .on_drop(cx.listener(move |this, dragged: &DraggedEffect, _, cx| {
                this.move_to(dragged.id, index, cx);
            }))
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.focus.focus(window, cx);
            this.select(Some(id), cx);
        }))
        .child(div().w(u(14.0)).flex_none().child(icon(
            match node.is_voice {
                true => "mic-vocal",
                false => "grip-vertical",
            },
            14.0,
            tokens.text_tertiary,
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(match active {
                    true => tokens.text,
                    false => tokens.text_tertiary,
                })
                .child(name),
        )
        .children(
            (self.readings.get(&id).filter(|_| active))
                .map(|view| div().w(u(32.0)).flex_none().child(view.clone())),
        )
        .child(
            IconToggle::new(
                ("bypass", index),
                "power",
                match node.bypassed {
                    true => "Switch on",
                    false => "Switch off",
                },
            )
            .key("Space")
            .on(!node.bypassed)
            .plain()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx))),
        )
        .child(
            IconToggle::new(("remove", index), "x", "Remove")
                .key("Del")
                .plain()
                .on_click(cx.listener(move |this, _, _, cx| this.remove(id, cx))),
        )
        .entry_menu_of(
            cx.weak_entity(),
            (self.selected == Some(id)).then_some(&self.current_row),
            move |this, window, cx| this.right_click(id, window, cx),
            move |this, menu, _, cx| {
                let popup = cx.entity();
                this.update(cx, |this, cx| {
                    let opened_by = this.right_clicks;
                    let closed = cx.subscribe(&popup, move |this, _, _: &DismissEvent, cx| {
                        if this.right_clicks == opened_by {
                            this.kept_height = None;
                            cx.notify();
                        }
                    });
                    closed.detach();
                });
                Self::node_menu(this, menu, id, cx)
            },
        )
    }

    fn render_list(&self, keyboard: bool, cx: &Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let input = self.state.input_db.map(|db| {
            self.row("input", "Input", self.selected.is_none(), keyboard, cx)
                .test_support()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.select(None, cx);
                }))
                .child(
                    div()
                        .w(u(14.0))
                        .flex_none()
                        .child(icon("mic", 14.0, tokens.text_tertiary)),
                )
                .child(div().flex_1().text_color(tokens.text).child("Input"))
                .child(note(format!("{} dB", super::level::decibels(db)), cx).pr(u(8.0)))
        });
        let rows: Vec<_> = (0..self.state.nodes.len())
            .map(|index| self.render_node(index, keyboard, cx).into_any_element())
            .collect();
        // The other side says it while there is nothing to choose.
        let empty = rows.is_empty() && self.state.input_db.is_some();
        div()
            .id("chain")
            .role(Role::ListBox)
            .aria_label("Effects in the order of the sound")
            .when(!self.is_narrow(), |this| {
                this.size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
            })
            .test_support()
            .track_focus(&self.focus)
            .entry_menus(&self.current_row)
            .on_key_down(cx.listener(Self::on_key))
            .flex()
            .flex_col()
            .p(u(8.0))
            .children(input)
            .children(rows)
            .when(empty, |this| {
                this.child(
                    note("No effects yet. The sound passes as it is.", cx)
                        .px(u(8.0))
                        .py(u(8.0)),
                )
            })
            .into_any_element()
    }

    fn render_add(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let full = self.state.nodes.len() >= MAX_EFFECTS;
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(8.0))
            .px(u(EDGE))
            .py(u(8.0))
            .border_t_1()
            .border_color(cx.tokens().separator)
            .map(|this| match full {
                true => this.child(note(format!("{MAX_EFFECTS} effects are the most."), cx)),
                false => this.child(
                    text_button("add-effect", Some("plus"), "Add effect", cx)
                        .on_click(cx.listener(|this, _, window, cx| this.open_catalog(window, cx))),
                ),
            })
    }

    fn render_right(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(catalog) = &self.catalog {
            return catalog.clone().into_any_element();
        }
        if self.selected.is_none() && self.state.input_db.is_none() {
            return EmptyState::new(
                "audio-waveform",
                "No effects",
                "What you add here changes everything in this mix.",
            )
            .action(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        text_button("add-first", Some("plus"), "Add effect", cx).on_click(
                            cx.listener(|this, _, window, cx| this.open_catalog(window, cx)),
                        ),
                    )
                    .child(note("or press A", cx)),
            )
            .into_any_element();
        }
        self.render_panel(window, cx)
    }
}

/// The settings of a new effect, which "Reset all settings" brings back.
pub(super) fn initial_config(kind: EffectKind) -> EffectConfig {
    let mut config = kind.default_config();
    if let EffectConfig::ParametricEq(params) = &mut config {
        params.bands = starting_bands();
    }
    config
}

/// The bands of a new equalizer, to be dragged where they are needed. They change nothing yet.
fn starting_bands() -> Vec<EqBand> {
    vec![
        EqBand::low_shelf(100.0, 0.0),
        EqBand::bell(400.0, 0.0, 1.0),
        EqBand::bell(2500.0, 0.0, 1.0),
        EqBand::high_shelf(8000.0, 0.0),
    ]
}

/// The equalizer curves there are, with the settings of each.
pub(super) fn curves() -> impl Iterator<Item = (&'static str, ParametricEqParams)> {
    (GraphicPreset::ALL.iter()).map(|curve| (curve.label(), curve.params()))
}

/// The shapes a band can have.
pub(super) fn shapes() -> impl Iterator<Item = (BandShape, &'static str)> {
    BandShape::ALL.iter().map(|shape| (*shape, shape.label()))
}

impl Render for EffectsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let keyboard = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let line = cx.tokens().separator;
        let narrow = self.is_narrow();
        let tall = self.shows_tall();
        let graph = div()
            .flex_none()
            .h(u(match (narrow, tall) {
                (true, false) => 88.0,
                (true, true) => 160.0,
                (false, false) => 128.0,
                (false, true) => 216.0,
            }))
            .border_b_1()
            .border_color(line)
            .child(self.graph.clone());
        let list = self.render_list(keyboard, cx);
        let is_bare = self.state.nodes.is_empty() && self.state.input_db.is_none();
        let add = (!is_bare).then(|| self.render_add(cx));
        let choosing = self.catalog.is_some();
        let right = self.render_right(window, cx);
        let content = match narrow {
            true if choosing => div().flex_1().min_h_0().child(right).into_any_element(),
            // There is no list, so what is here takes its keys.
            _ if is_bare => div()
                .flex_1()
                .min_h_0()
                .when(!choosing, |this| {
                    this.track_focus(&self.focus)
                        .on_key_down(cx.listener(Self::on_key))
                })
                .child(right)
                .into_any_element(),
            true => div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("all")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.panel_scroll)
                        .child(list)
                        .children(add)
                        .child(div().border_t_1().border_color(line).child(right)),
                )
                .vertical_scrollbar(&self.panel_scroll)
                .into_any_element(),
            false => div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(
                    div()
                        .w(u(LIST))
                        .h_full()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .border_r_1()
                        .border_color(line)
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .child(list)
                                .vertical_scrollbar(&self.list_scroll),
                        )
                        .children(add),
                )
                .child(div().flex_1().min_w_0().h_full().child(right))
                .into_any_element(),
        };
        div()
            .id("effects")
            .role(Role::Group)
            .aria_label(format!("Effects of {}", self.state.name))
            .test_support()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if builtin_keys::UNDO_EFFECT.pressed(&event.keystroke) && this.removed.is_some() {
                    cx.stop_propagation();
                    this.undo(window, cx);
                    return;
                }
                if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() {
                    return;
                }
                cx.stop_propagation();
                if this.typing.take().is_some() {
                    this.focus.focus(window, cx);
                    cx.notify();
                } else {
                    cx.emit(Closed);
                }
            }))
            .child(self.render_header(cx))
            .child(graph)
            .child(content)
            .children(self.render_undo(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_new_equalizer_has_bands_that_change_nothing() {
        let EffectConfig::ParametricEq(params) = initial_config(EffectKind::ParametricEq) else {
            panic!("not an equalizer");
        };
        assert_eq!(params.bands.len(), starting_bands().len());
        assert!(params.bands.iter().all(|band| band.gain_db == 0.0));
        let gate = EffectKind::Gate;
        assert_eq!(initial_config(gate), gate.default_config());
    }
}
