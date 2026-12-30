//! Which application plays where: what plays now and why it is there, and the devices that applications
//! see, each with the rules that lead to it.

mod cables;
mod defaults;
mod devices;
mod rule_editor;
mod tile;

use crate::bridge;
use crate::builtin_keys;
use crate::pages::mixer::widgets::{IconToggle, picker, report, why};
use crate::services::{Diagnostic, Routing, ServiceError, ServiceId, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{
    EmptyState, EntryMenu as _, ListRow, Removed, SectionHeader, UndoBar, Weight, does, page_action,
};
use deck_audio::DeviceSelection;
use deck_core::media::AudioFormat;
use deck_routing::{
    Capabilities, DeckDevice, DeviceRef, Direction, Graph, MatchField, MovedBy, Node, NodeId,
    RouteMode, RoutingConfig, RoutingRule, RuleKind, RuleOwner, StreamFamilies, Subject,
    default_rule, is_routable, launcher_of, strip_exe,
};
use devices::Section;
pub(crate) use devices::is_of_route;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::*;
use rule_editor::RuleEditor;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use tile::States;

/// The width of the button with the device of an application, in design pixels.
const PICKER: f32 = 168.0;
/// The same on a narrow page.
const NARROW_PICKER: f32 = 132.0;

/// Everything one application plays, or everything it records.
#[derive(Debug, Clone, PartialEq)]
pub struct AppStreams {
    /// What it is called, and what a rule for it says.
    pub name: SharedString,
    /// Playing or recording.
    pub direction: Direction,
    /// What it plays: titles, if it tells.
    pub detail: SharedString,
    /// Its streams.
    pub streams: Vec<NodeId>,
    /// Where it plays or records, or will when it goes on; or that this is to be chosen.
    pub target: SharedString,
    /// The same as a rule says it, if it is known.
    pub device: Option<DeviceRef>,
    /// Whether it is connected to nothing now.
    pub paused: bool,
    /// Whether a rule for just this application is kept.
    pub pinned: bool,
    /// What has put it there, if that is the same for all of its streams.
    pub reason: Option<Reason>,
    /// The launcher that has started it.
    pub launcher: Option<&'static str>,
    /// Its streams one by one, if they are at several devices. `device` is `None` then.
    pub parts: Vec<Part>,
}

/// One stream of an application that is at several devices at once.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The stream.
    pub stream: NodeId,
    /// What it plays.
    pub title: SharedString,
    /// Where, as [`AppStreams::target`] and [`AppStreams::device`] have it.
    pub target: SharedString,
    /// The same as a rule says it.
    pub device: Option<DeviceRef>,
    /// What has put it there.
    pub reason: Option<Reason>,
}

/// What has put a stream where it is. Without any it is the system, or the application itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// A rule, the user's or one that comes with the program.
    Rule(RuleOwner),
    /// A route that takes it from where it was.
    Route,
    /// Somebody has moved it.
    Hand,
}

impl AppStreams {
    /// One of its streams, as if the application had no other.
    fn alone(&self, part: &Part) -> Self {
        Self {
            streams: vec![part.stream],
            target: part.target.clone(),
            device: part.device.clone(),
            pinned: false,
            reason: part.reason,
            parts: Vec::new(),
            ..self.clone()
        }
    }
}

/// What the page knows of the audio system. All of it is asked for in the background, because the
/// router lets nobody else in while it changes devices, which may take seconds.
#[derive(Default)]
struct Known {
    graph: Arc<Graph>,
    /// The nodes of the deck's own devices.
    ours: BTreeMap<NodeId, DeckDevice>,
    /// The node behind each device of the deck, its own or one in its place.
    nodes: BTreeMap<DeckDevice, Node>,
    capabilities: Option<Capabilities>,
    /// What the applications were started by.
    families: StreamFamilies,
    /// The rules that decide, and what else does.
    why: BTreeMap<NodeId, RuleOwner>,
    moved: BTreeMap<NodeId, MovedBy>,
    /// The outputs of the cables that a route takes, by its id.
    routes: BTreeMap<String, Vec<NodeId>>,
    /// The output of the mixer that feeds the virtual microphone.
    feed: Option<DeviceSelection>,
}

impl Known {
    /// Asks the services. Blocks for as long as the router is busy.
    fn look(services: &Services) -> Self {
        let config = services.settings.get::<RoutingConfig>();
        let known = services.routing.with_router(|router| {
            let devices = [
                (DeckDevice::Microphone, Direction::Recording),
                (DeckDevice::MicrophoneFeed, Direction::Playback),
                (DeckDevice::Stream, Direction::Playback),
            ];
            let channels = (config.channels.iter())
                .map(|channel| (DeckDevice::Channel(channel.id.clone()), Direction::Playback));
            let nodes = devices.into_iter().chain(channels);
            Self {
                graph: router.backend().graph(),
                ours: (router.devices().into_iter())
                    .map(|(device, node)| (node.node, device))
                    .collect(),
                nodes: nodes
                    .filter_map(|(device, direction)| {
                        let node = router.resolve(&device.reference()?, direction)?;
                        Some((device, node))
                    })
                    .collect(),
                capabilities: Some(router.backend().capabilities()),
                families: router.families(),
                why: router.why(),
                moved: router.moved(),
                routes: (router.route_statuses().into_iter())
                    .filter(|(_, status)| !status.cables.is_empty())
                    .map(|(id, status)| (id, status.cables))
                    .collect(),
                feed: None,
            }
        });
        let mut known = known.unwrap_or_default();
        if let Some(feed) = known.nodes.get(&DeckDevice::MicrophoneFeed)
            && let Ok(mixer) = services.audio.mixer()
        {
            let devices = mixer.devices();
            known.feed = devices
                .of(deck_audio::Direction::Output)
                .find(|device| device.id.name() == feed.name || device.name == feed.description)
                .map(|device| DeviceSelection::Id(device.id.clone()));
        }
        known
    }

    /// Whether nothing is new about the devices that is shown: their names, what makes a cable sound worse,
    /// and what stands for which of the deck's.
    fn has_same_devices(&self, other: &Self) -> bool {
        type Look<'a> = (NodeId, &'a str, Option<AudioFormat>, Option<&'a str>);
        fn looks(known: &Known) -> impl Iterator<Item = Look<'_>> {
            let directions = [Direction::Playback, Direction::Recording].into_iter();
            let devices = directions.flat_map(|direction| known.graph.devices(direction));
            devices.map(|node| {
                let driver = node.driver_version.as_deref();
                (node.id, node.label(), node.format, driver)
            })
        }
        fn places(known: &Known) -> impl Iterator<Item = (&DeckDevice, NodeId)> {
            known.nodes.iter().map(|(device, node)| (device, node.id))
        }
        looks(self).eq(looks(other))
            && places(self).eq(places(other))
            && self.routes == other.routes
    }

    /// The device that a node is, as a rule says it.
    fn reference_of(&self, node: &Node) -> DeviceRef {
        let ours = self.ours.get(&node.id).and_then(DeckDevice::reference);
        ours.unwrap_or_else(|| DeviceRef::Device(node.name.clone()))
    }

    /// Where a stream that is connected to nothing will go when it plays.
    fn pending(&self, stream: &Node) -> Option<&Node> {
        let target = stream.target.as_deref()?;
        let by_serial = || self.graph.node_by_serial(target.parse().ok()?);
        self.graph.node_by_name(target).or_else(by_serial)
    }

    /// Where a stream plays or records, or will when it goes on, and whether it does so now. Copies that
    /// rules make of it go to other devices as well.
    fn place_of(&self, stream: &Node) -> (Option<DeviceRef>, bool) {
        let pending = self.pending(stream);
        let devices = self.graph.devices_of(stream.id);
        let direction = stream.stream_direction().unwrap_or_default();
        let default = self.graph.default_device(direction);
        let is_there = |device: &&Node| devices.contains(&device.id);
        let now = (pending.filter(is_there))
            .or_else(|| default.filter(is_there))
            .or_else(|| devices.iter().find_map(|id| self.graph.node(*id)));
        let device = now.or(pending).map(|device| self.reference_of(device));
        (device, now.is_some())
    }

    /// Whether a rule could lead to this device now.
    fn has_device(&self, device: &DeviceRef, direction: Direction) -> bool {
        match device {
            DeviceRef::Default => true,
            DeviceRef::Device(name) => self.graph.device(direction, name).is_some(),
            // Those come and go while somebody records.
            DeviceRef::Desktop | DeviceRef::App(_) => true,
            _ => (self.nodes.keys()).any(|known| known.reference().as_ref() == Some(device)),
        }
    }

    /// What has put a stream where it is.
    fn reason_of(&self, stream: &Node, config: &RoutingConfig) -> Option<Reason> {
        match self.moved.get(&stream.id) {
            Some(MovedBy::Route) => return Some(Reason::Route),
            Some(MovedBy::Hand) => return Some(Reason::Hand),
            None => {}
        }
        let owner = *self.why.get(&stream.id)?;
        let subject = Subject::new(stream, &self.families);
        // The configuration may be newer than what the router says, and another rule at this place.
        let is_it = match owner {
            RuleOwner::User(index) => config.rules.get(index)?.matches(subject),
            RuleOwner::Default(id) => {
                let rule = default_rule(id)?;
                config.default_rules.is_on(rule) && rule.matches(subject)
            }
        };
        is_it.then_some(Reason::Rule(owner))
    }

    /// The name of the launcher that has started the application, unless it is that itself.
    fn launcher_of(&self, stream: &Node) -> Option<&'static str> {
        let family = self.families.get(&stream.id).map(|family| &**family);
        let launcher = launcher_of(&stream.app, family)?.name;
        let own = program_name(app_name(stream)).to_lowercase();
        (!launcher.to_lowercase().contains(&own)).then_some(launcher)
    }
}

/// The view.
pub struct Apps {
    services: Services,
    config: RoutingConfig,
    known: Known,
    /// Whether `known` was ever filled.
    is_known: bool,
    /// Somebody looks at it.
    live: bool,
    /// Something changed since `known` was asked for.
    stale: bool,
    /// It is being asked for.
    looking: bool,
    narrow: bool,
    down: Option<ServiceError>,
    problems: Vec<Diagnostic>,
    streams: Vec<AppStreams>,
    /// How the rules are doing.
    states: States,
    /// The devices with their rules, by what rules call them.
    sections: HashMap<DeviceRef, Section>,
    editor: Option<RuleEditor>,
    /// How many rules are beside each other.
    columns: usize,
    /// The cable that the user is about to mark.
    draft: cables::Draft,
    /// A rule that was removed a moment ago, and its place.
    removed: Option<Removed<(usize, RoutingRule)>>,
    scroll: ScrollHandle,
    /// What is scrolled to as soon as it is there.
    wanted: Option<Place>,
    _tasks: [Task<()>; 5],
}

/// Something in the list that can be scrolled to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// The row of a device.
    Device(DeviceRef),
    /// A rule, below its device.
    Rule(RuleOwner),
    /// What adds a rule to a device.
    Add(DeviceRef),
    /// The rule that is being edited.
    Editor,
}

/// The name a rule for this stream uses.
fn app_name(node: &Node) -> &str {
    match node.app.name.is_empty() {
        true => node.label(),
        false => &node.app.name,
    }
}

/// The name of an application as rules compare it, without ".exe".
fn program_name(name: &str) -> &str {
    strip_exe(name).unwrap_or(name.trim())
}

/// Whether a rule is about this one application and nothing else, as the pin makes it. One for a launcher
/// and its games is not.
fn is_pin(rule: &RoutingRule, name: &str, direction: Direction) -> bool {
    rule.direction == direction
        && rule.field == MatchField::App
        && rule.mode == RouteMode::Move
        && !rule.with_children
        && program_name(&rule.pattern).eq_ignore_ascii_case(program_name(name))
}

/// The streams of the applications in this graph, by application.
fn collect(
    known: &Known,
    config: &RoutingConfig,
    name_of: impl Fn(&DeviceRef) -> SharedString,
) -> Vec<AppStreams> {
    let graph = &known.graph;
    let mut apps: Vec<AppStreams> = Vec::new();
    for direction in [Direction::Playback, Direction::Recording] {
        let mut found: BTreeMap<String, Vec<&Node>> = BTreeMap::new();
        for node in graph.streams(direction) {
            if is_routable(node, std::process::id()) {
                found
                    .entry(app_name(node).to_owned())
                    .or_default()
                    .push(node);
            }
        }
        for (name, nodes) in found {
            let pin =
                (config.rules.iter()).find(|rule| rule.enabled && is_pin(rule, &name, direction));
            let places: Vec<_> = nodes.iter().map(|node| known.place_of(node)).collect();
            let mut now: Vec<&DeviceRef> = Vec::new();
            for (device, _) in places.iter().filter(|(_, is_now)| *is_now) {
                if let Some(device) = device.as_ref().filter(|device| !now.contains(device)) {
                    now.push(device);
                }
            }
            let paused = now.is_empty();
            let named = |device: &Option<DeviceRef>| match device {
                Some(device) => name_of(device),
                None => "Choose channel".into(),
            };
            let (device, target) = match now.as_slice() {
                [] => {
                    let pending = || places.iter().find_map(|(device, _)| device.clone());
                    let device = pin.map(|rule| rule.target.clone()).or_else(pending);
                    let target = named(&device);
                    (device, target)
                }
                [one] => (Some((*one).clone()), name_of(one)),
                many => (None, format!("{} devices", many.len()).into()),
            };
            let title_of = |node: &Node| {
                let title = node.media_name.trim();
                (!title.is_empty() && title != name).then(|| title.to_owned())
            };
            let reasons: Vec<_> = nodes.iter().map(|n| known.reason_of(n, config)).collect();
            let parts = match now.len() {
                0 | 1 => Vec::new(),
                _ => (nodes.iter().zip(&places).zip(&reasons).enumerate())
                    .map(|(index, ((node, (device, _)), reason))| Part {
                        stream: node.id,
                        title: title_of(node)
                            .unwrap_or_else(|| format!("Stream {}", index + 1))
                            .into(),
                        target: named(device),
                        device: device.clone(),
                        reason: *reason,
                    })
                    .collect(),
            };
            let mut titles: Vec<String> = nodes.iter().filter_map(|node| title_of(node)).collect();
            titles.dedup();
            let detail = match (titles.as_slice(), nodes.len()) {
                ([one], _) if parts.is_empty() => one.clone(),
                (_, 1) => String::new(),
                (_, count) => format!("{count} streams"),
            };
            let detail = match (paused, detail.is_empty()) {
                (true, true) => "Paused".into(),
                (true, false) => format!("Paused, {detail}"),
                (false, _) => detail,
            };
            // A rule of its own that another one goes before keeps nothing, and to change it would not help.
            let by_another = reasons.iter().any(|reason| match reason {
                Some(Reason::Rule(RuleOwner::User(index))) => {
                    !is_pin(&config.rules[*index], &name, direction)
                }
                Some(Reason::Rule(RuleOwner::Default(_))) => true,
                _ => false,
            });
            let is_same = reasons.iter().all(|reason| *reason == reasons[0]);
            apps.push(AppStreams {
                pinned: pin.is_some() && !by_another,
                paused,
                launcher: nodes.iter().find_map(|node| known.launcher_of(node)),
                reason: reasons[0].filter(|_| is_same),
                name: name.into(),
                direction,
                detail: detail.into(),
                streams: nodes.iter().map(|node| node.id).collect(),
                target,
                device,
                parts,
            });
        }
    }
    apps
}

/// Does something with the router that may take a while, away from the main thread.
fn in_background(
    what: &'static str,
    services: &Services,
    cx: &App,
    action: impl FnOnce(&Routing) -> Result<(), String> + Send + 'static,
) {
    let services = services.clone();
    cx.background_executor()
        .spawn(async move {
            report(what, action(&services.routing), &services);
        })
        .detach();
}

/// Where an application has to be put by hand to be at the default of the system, which only a rule
/// for many applications makes necessary.
fn by_default(known: &Known, config: &RoutingConfig, app: &AppStreams) -> Option<DeviceRef> {
    let graph = &known.graph;
    let (rules, defaults) = (config.effective_rules(), config.active_defaults());
    let is_ruled = |stream: &NodeId| {
        graph.node(*stream).is_some_and(|node| {
            let subject = Subject::new(node, &known.families);
            (rules.iter()).any(|rule| rule.mode == RouteMode::Move && rule.matches(subject))
                || defaults.iter().any(|active| active.rule.matches(subject))
        })
    };
    if !app.streams.iter().any(is_ruled) {
        return None;
    }
    let device = graph.default_device(app.direction)?;
    Some(DeviceRef::Device(device.name.clone()))
}

fn move_all(
    routing: &Routing,
    streams: &[NodeId],
    device: Option<&DeviceRef>,
) -> Result<(), String> {
    for stream in streams {
        routing
            .with_router(|router| router.move_stream(*stream, device))
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// A rule of either kind as one of the user's.
fn rule_in(config: &RoutingConfig, owner: RuleOwner) -> Option<RoutingRule> {
    match owner {
        RuleOwner::User(index) => config.rules.get(index).cloned(),
        RuleOwner::Default(id) => {
            let rule = default_rule(id)?;
            let known = &config.default_rules;
            Some(RoutingRule {
                enabled: known.is_on(rule),
                ..rule.as_rule(known.target_of(rule))
            })
        }
    }
}

/// What a rule of either kind is called.
fn title_in(config: &RoutingConfig, owner: RuleOwner) -> Option<SharedString> {
    Some(match owner {
        RuleOwner::User(index) => title_of(config.rules.get(index)?),
        RuleOwner::Default(id) => SharedString::from(default_rule(id)?.title.as_str()),
    })
}

/// Which applications a rule is for.
fn title_of(rule: &RoutingRule) -> SharedString {
    match rule.pattern.trim() {
        "*" => "Every application".into(),
        pattern => pattern.to_owned().into(),
    }
}

impl Apps {
    /// The view of the applications there are now.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let tasks = [
            bridge::deliver(services.routing.subscribe_graph(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
            bridge::deliver(services.routing.subscribe(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
            bridge::deliver(services.settings.subscribe(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
            bridge::deliver(services.diagnostics.subscribe(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
            bridge::deliver(services.changes(), cx, |this, _, cx| this.refresh(cx)),
        ];
        let mut this = Self {
            services,
            config: RoutingConfig::default(),
            known: Known::default(),
            is_known: false,
            live: false,
            stale: true,
            looking: false,
            narrow: false,
            down: None,
            problems: Vec::new(),
            streams: Vec::new(),
            states: States::default(),
            sections: HashMap::new(),
            editor: None,
            columns: 1,
            draft: cables::Draft::default(),
            removed: None,
            scroll: ScrollHandle::new(),
            wanted: None,
            _tasks: tasks,
        };
        this.refresh(cx);
        this
    }

    /// The applications that play or record.
    pub fn streams(&self) -> &[AppStreams] {
        &self.streams
    }

    /// Follows the audio system from now on, or stops.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        self.live = live;
        if live && self.stale {
            self.refresh(cx);
        }
    }

    /// Shows the rules of a device and gives its row the keyboard, once it is known.
    pub fn go_to(&mut self, device: DeviceRef, window: &mut Window, cx: &mut Context<Self>) {
        // Nothing leads to that side by its name.
        if !self.listed().contains(&device) && self.is_known {
            return;
        }
        let section = self.section(&device, cx);
        section.open = true;
        let row = section.row.clone();
        cx.defer_in(window, move |_, window, cx| row.focus(window, cx));
        self.wanted = Some(Place::Device(device));
        cx.notify();
    }

    /// Lays everything out for the width there is, in design pixels.
    pub fn set_width(&mut self, width: f32, narrow: bool, cx: &mut Context<Self>) {
        let columns = devices::columns(devices::grid_width(width, narrow));
        if (self.narrow, self.columns) != (narrow, columns) {
            (self.narrow, self.columns) = (narrow, columns);
            cx.notify();
        }
    }

    /// Shows what can be known at once, and asks for the rest in the background.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.stale = true;
        if !self.live {
            return;
        }
        let config = self.services.settings.get::<RoutingConfig>();
        let down = self.services.routing.status().err();
        let mut problems = self.services.diagnostics.of(ServiceId::Routing);
        // The view of the routes says those.
        problems.retain(|problem| !is_of_route(problem, &config));
        if self.config != config || self.down != down || self.problems != problems {
            let old = std::mem::replace(&mut self.config, config);
            if old != self.config {
                self.follow_edited(&old.rules, cx);
            }
            self.down = down;
            self.problems = problems;
            self.streams = self.collect();
            self.states = tile::states(&self.known, &self.config);
            cx.notify();
        }
        self.look(cx);
    }

    fn collect(&self) -> Vec<AppStreams> {
        let name_of = |device: &DeviceRef| name_in(&self.config, &self.known.graph, device);
        collect(&self.known, &self.config, name_of)
    }

    /// One job at a time; what changes meanwhile leads to one more after it.
    fn look(&mut self, cx: &mut Context<Self>) {
        if self.looking {
            return;
        }
        self.looking = true;
        self.stale = false;
        let services = self.services.clone();
        let job = cx
            .background_executor()
            .spawn(async move { Known::look(&services) });
        cx.spawn(async move |this, cx| {
            let known = job.await;
            // Fails only while the window is being closed.
            let _ = this.update(cx, |this, cx| {
                this.looking = false;
                this.take(known, cx);
                if this.stale && this.live {
                    this.look(cx);
                }
            });
        })
        .detach();
    }

    fn take(&mut self, known: Known, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.known, known);
        let streams = self.collect();
        let states = tile::states(&self.known, &self.config);
        if !self.is_known
            || self.streams != streams
            || self.states != states
            || self.editor.is_some()
            || old.ours != self.known.ours
            || old.capabilities != self.known.capabilities
            || old.feed != self.known.feed
            || !old.has_same_devices(&self.known)
        {
            self.is_known = true;
            self.streams = streams;
            self.states = states;
            cx.notify();
        }
    }

    fn configure(
        &mut self,
        what: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut RoutingConfig),
    ) {
        let result = self.services.settings.update::<RoutingConfig>(change);
        report(what, result, &self.services);
        self.refresh(cx);
    }

    /// Sends what an application plays to a device, now and, if it is pinned, always.
    pub fn send_to(&mut self, app: &AppStreams, device: DeviceRef, cx: &mut Context<Self>) {
        let (name, direction) = (app.name.clone(), app.direction);
        if app.pinned {
            self.configure("The rule was not changed", cx, |config| {
                for rule in &mut config.rules {
                    if is_pin(rule, &name, direction) {
                        rule.target = device.clone();
                    }
                }
            });
        }
        let streams = app.streams.clone();
        // Without a hand on it, the rules decide, or the system.
        let by_hand = match device {
            _ if app.pinned => None,
            DeviceRef::Default => by_default(&self.known, &self.config, app),
            device => Some(device),
        };
        in_background(
            "The application was not moved",
            &self.services,
            cx,
            move |routing| move_all(routing, &streams, by_hand.as_ref()),
        );
    }

    /// Keeps an application where it is from now on, or stops doing so.
    pub fn set_pinned(&mut self, app: &AppStreams, pinned: bool, cx: &mut Context<Self>) {
        let (name, direction) = (app.name.clone(), app.direction);
        // Without a device there is nothing to keep; the button is off then.
        let Some(device) = app.device.clone() else {
            return;
        };
        let target = device.clone();
        self.configure("The rule was not changed", cx, move |config| {
            config.rules.retain(|rule| !is_pin(rule, &name, direction));
            if pinned {
                let rule = match direction {
                    Direction::Playback => RoutingRule::playback(&*name, target),
                    Direction::Recording => RoutingRule::recording(&*name, target),
                };
                // In front of patterns that match many.
                config.rules.insert(0, rule);
            }
        });
        let streams = app.streams.clone();
        // It stays where it is, by the rule or without it.
        let by_hand = (!pinned && device != DeviceRef::Default).then_some(device);
        in_background(
            "The application was not moved",
            &self.services,
            cx,
            move |routing| move_all(routing, &streams, by_hand.as_ref()),
        );
    }

    /// Keeps everything that this launcher starts where the application is from now on.
    fn keep_launcher(
        &mut self,
        launcher: &'static str,
        device: DeviceRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut at = None;
        self.configure("The rule was not added", cx, |config| {
            let known = (config.rules.iter()).position(|rule| is_for_launcher(rule, launcher));
            at = Some(known.unwrap_or_else(|| {
                let rule = RoutingRule::playback(launcher, device.clone()).with_children();
                let at = rule.place_in(&config.rules);
                config.rules.insert(at, rule);
                at
            }));
            if let Some(rule) = at.and_then(|at| config.rules.get_mut(at)) {
                (rule.target, rule.enabled) = (device, true);
            }
        });
        if let Some(at) = at {
            self.show_rule(RuleOwner::User(at), window, cx);
        }
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(removed) = self.removed.take() else {
            return;
        };
        let (at, rule) = removed.what;
        let at = at.min(self.config.rules.len());
        self.configure("The rule was not brought back", cx, |config| {
            config.rules.insert(at.min(config.rules.len()), rule);
        });
        self.show_rule(RuleOwner::User(at), window, cx);
        cx.notify();
    }

    /// The button for the head of the page. While a rule is being made there is none.
    pub fn header_button(this: &Entity<Self>, compact: bool, cx: &mut App) -> Option<Button> {
        this.update(cx, |this, cx| {
            let can_add = this.down.is_none() && this.is_known && this.editor.is_none();
            can_add.then(|| {
                let title = builtin_keys::ADD_RULE.title;
                page_action("add-rule", title, Some("plus"), Weight::Main, compact, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx)))
            })
        })
    }

    fn render_undo(&self, cx: &Context<Self>) -> Option<UndoBar> {
        let (_, rule) = &self.removed.as_ref()?.what;
        let title = format!("Removed the rule for {}", title_of(rule));
        let bar = UndoBar::titled(
            title,
            cx.listener(|this, _, window, cx| this.undo(window, cx)),
        );
        Some(bar.on_close(cx.listener(|this, _, _, cx| {
            this.removed = None;
            cx.notify();
        })))
    }

    /// The devices an application can use, as entries of a menu.
    fn targets(
        &self,
        direction: Direction,
        current: Option<&DeviceRef>,
    ) -> Vec<Option<(SharedString, DeviceRef, bool)>> {
        let mut list = vec![Some((
            SharedString::from("System default"),
            DeviceRef::Default,
            current == Some(&DeviceRef::Default),
        ))];
        let mut offer = |device: DeviceRef| {
            let name = name_in(&self.config, &self.known.graph, &device);
            let checked = Some(&device) == current;
            list.push(Some((name, device, checked)));
        };
        if direction == Direction::Playback {
            for channel in self
                .config
                .channels
                .iter()
                .filter(|channel| channel.enabled)
            {
                offer(DeviceRef::Channel(channel.id.clone()));
            }
            offer(DeviceRef::Stream);
        }
        offer(DeviceRef::Microphone);
        list.push(None);
        for node in self.known.graph.devices(direction) {
            if self.known.ours.contains_key(&node.id) || node.owner.is_some() {
                continue;
            }
            let device = DeviceRef::Device(node.name.clone());
            let checked = Some(&device) == current;
            list.push(Some((node.label().to_owned().into(), device, checked)));
        }
        list
    }

    /// Fills a menu with devices.
    fn target_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        direction: Direction,
        current: Option<&DeviceRef>,
        cx: &App,
        choose: impl Fn(&mut Self, DeviceRef, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) -> PopupMenu {
        let targets = this.read(cx).targets(direction, current);
        targets.into_iter().fold(
            menu.max_h(px(400.0)).scrollable(true),
            |menu, target| match target {
                None => menu.separator(),
                Some((name, device, checked)) => {
                    let choose = choose.clone();
                    let item = PopupMenuItem::new(name).checked(checked);
                    menu.item(does(this, item, move |this, window, cx| {
                        choose(this, device.clone(), window, cx);
                    }))
                }
            },
        )
    }

    fn picker_width(&self) -> f32 {
        match self.narrow {
            true => NARROW_PICKER,
            false => PICKER,
        }
    }

    /// Whether the system can send this elsewhere.
    fn can_move(&self, direction: Direction) -> bool {
        let able = self.known.capabilities.as_ref();
        able.is_some_and(|able| match direction {
            Direction::Playback => able.move_playback,
            Direction::Recording => able.move_recording,
        })
    }

    /// Quiet text after the title, or below it on a narrow page.
    fn with_note(&self, row: ListRow, text: String) -> ListRow {
        match self.narrow {
            true if !text.is_empty() => row.detail(text),
            _ => row.subtitle(text),
        }
    }

    /// What has put it there, in words.
    fn reason_text(&self, reason: Option<Reason>) -> Option<String> {
        Some(match reason? {
            Reason::Rule(owner) => {
                let title = title_in(&self.config, owner)?;
                match owner {
                    RuleOwner::User(_) => format!("Rule: {title}"),
                    RuleOwner::Default(_) => format!("Default rule: {title}"),
                }
            }
            Reason::Route => "Sent by a route".into(),
            Reason::Hand => "Moved by hand, until it ends".into(),
        })
    }

    /// The button with the device of an application, or of one of its streams.
    fn target_button(&self, app: &AppStreams, name: &str, cx: &Context<Self>) -> impl IntoElement {
        let (this, moved) = (cx.weak_entity(), app.clone());
        let label = match app.direction {
            Direction::Playback => format!("Where {name} plays"),
            Direction::Recording => format!("What {name} records"),
        };
        picker(
            "target",
            label,
            app.target.clone(),
            Some(self.picker_width()),
            match app.device.is_some() || !app.parts.is_empty() {
                true => cx.tokens().text,
                false => cx.tokens().text_tertiary,
            },
            1,
            cx,
        )
        .disabled(!self.can_move(app.direction))
        .dropdown_menu(move |menu, _, cx| match this.upgrade() {
            Some(this) => Self::stream_targets(&this, menu, &moved, cx),
            None => menu,
        })
    }

    fn render_stream(&self, index: usize, app: &AppStreams, cx: &Context<Self>) -> AnyElement {
        let can_move = self.can_move(app.direction);
        let icon_name = match app.direction {
            Direction::Playback => "volume-2",
            Direction::Recording => "mic",
        };
        let pinned = app.clone();
        let can_pin = can_move && app.device.is_some();
        let launcher = (app.launcher).map(|launcher| format!("Started by {launcher}"));
        let reason = self.reason_text(app.reason);
        let detail = Some(app.detail.to_string()).filter(|detail| !detail.is_empty());
        let subtitle: Vec<_> = detail.into_iter().chain(launcher).chain(reason).collect();
        let row = ListRow::new(("app", index), app.name.clone())
            .icon(icon_name)
            .role(Role::ListItem)
            .trailing(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        IconToggle::new("pin", "pin", pin_label(app))
                            .on(app.pinned)
                            .disabled(!can_pin)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_pinned(&pinned, !pinned.pinned, cx);
                            })),
                    )
                    .child(self.target_button(app, &app.name, cx)),
            );
        let row = self.with_note(row, subtitle.join(" \u{b7} "));
        let of = app.clone();
        div()
            .id(("app-entry", index))
            .child(row)
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, menu, window, cx| Self::stream_menu(this, menu, &of, window, cx),
            )
            .into_any_element()
    }

    /// One stream of an application that is at several devices.
    fn render_part(&self, app: &AppStreams, part: &Part, cx: &Context<Self>) -> AnyElement {
        let alone = app.alone(part);
        let id = part.stream.0;
        let row = ListRow::new(("stream", id), part.title.clone())
            .role(Role::ListItem)
            .trailing(self.target_button(&alone, &part.title, cx));
        let row = self.with_note(row, self.reason_text(part.reason).unwrap_or_default());
        div()
            .id(("stream-entry", id))
            .pl(u(28.0))
            .child(row)
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, menu, window, cx| Self::stream_menu(this, menu, &alone, window, cx),
            )
            .into_any_element()
    }

    /// What can be done with an application, or with one of its streams.
    fn stream_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        app: &AppStreams,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let view = this.read(cx);
        let can_move = view.can_move(app.direction);
        let steered = (app.device.clone()).filter(|_| {
            let able = view.known.capabilities.as_ref();
            // Nobody has a launcher to record with.
            app.direction == Direction::Playback && able.is_some_and(|able| able.move_playback)
        });
        let launcher = app.launcher.zip(steered).map(|(launcher, device)| {
            let is_kept = view.config.rules.iter().any(|rule| {
                rule.enabled && is_for_launcher(rule, launcher) && rule.target == device
            }) || defaults::keeps(&view.config, launcher, &device);
            (launcher, device, is_kept)
        });
        let rule = match app.reason {
            Some(Reason::Rule(owner)) => Some(owner),
            _ => None,
        };
        let menu = match can_move {
            true => {
                let (this, moved) = (this.clone(), app.clone());
                let label = match app.direction {
                    Direction::Playback => "Plays into",
                    Direction::Recording => "Records",
                };
                let pinned = app.clone();
                let pin = PopupMenuItem::new(pin_label(app)).disabled(app.device.is_none());
                let pin = does(&this, pin, move |this, _, cx| {
                    this.set_pinned(&pinned, !pinned.pinned, cx);
                });
                menu.submenu(label, window, cx, move |menu, _, cx| {
                    Self::stream_targets(&this, menu, &moved, cx)
                })
                .item(pin)
            }
            false => menu,
        };
        let menu = match launcher {
            Some((launcher, device, is_kept)) => {
                let label = format!("Always play what {launcher} starts here");
                let item = PopupMenuItem::new(label).checked(is_kept).disabled(is_kept);
                menu.item(does(this, item, move |this, window, cx| {
                    this.keep_launcher(launcher, device.clone(), window, cx);
                }))
            }
            None => menu,
        };
        match rule {
            Some(owner) => menu.item(does(
                this,
                PopupMenuItem::new("Show its rule"),
                move |this, window, cx| this.show_rule(owner, window, cx),
            )),
            None => menu,
        }
    }

    /// Where an application can play, or what it can record.
    fn stream_targets(
        this: &Entity<Self>,
        menu: PopupMenu,
        app: &AppStreams,
        cx: &App,
    ) -> PopupMenu {
        let moved = app.clone();
        Self::target_menu(
            this,
            menu,
            app.direction,
            app.device.as_ref(),
            cx,
            move |this, device, _, cx| this.send_to(&moved, device, cx),
        )
    }

    fn render_streams(&self, direction: Direction, cx: &Context<Self>) -> Vec<AnyElement> {
        let (title, nothing) = match direction {
            Direction::Playback => (
                "Playing now",
                "Nothing plays. Start a song or a game and choose its channel here.",
            ),
            Direction::Recording => ("Recording now", ""),
        };
        let apps: Vec<_> = (self.streams.iter().enumerate())
            .filter(|(_, app)| app.direction == direction)
            .collect();
        if apps.is_empty() && nothing.is_empty() {
            return Vec::new();
        }
        let mut rows = vec![SectionHeader::new(title).into_any_element()];
        if apps.is_empty() {
            rows.push(self.quiet(nothing, cx));
        }
        for (index, app) in apps {
            rows.push(self.render_stream(index, app, cx));
            let parts = app.parts.iter();
            rows.extend(parts.map(|part| self.render_part(app, part, cx)));
        }
        rows
    }

    /// What a section says when it has no rows.
    fn quiet(&self, text: &'static str, cx: &App) -> AnyElement {
        div()
            .px(u(12.0))
            .py(u(8.0))
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .text_color(cx.tokens().text_tertiary)
            .child(text)
            .into_any_element()
    }
}

/// The name of a device for the user.
fn name_in(config: &RoutingConfig, graph: &Graph, device: &DeviceRef) -> SharedString {
    let prefix = config.device_prefix.trim();
    match device {
        DeviceRef::Default => "System default".into(),
        DeviceRef::Channel(id) => {
            let channel = config.channels.iter().find(|channel| channel.id == *id);
            channel.map_or_else(
                || format!("{id} (removed)").into(),
                |channel| channel.name.clone().into(),
            )
        }
        DeviceRef::Stream => format!("{prefix} Stream").into(),
        DeviceRef::Microphone => format!("{prefix} Microphone").into(),
        DeviceRef::Desktop => format!("{prefix} Desktop Audio").into(),
        DeviceRef::App(name) => format!("{prefix}: only {name}").into(),
        DeviceRef::Device(name) => match graph.node_by_name(name) {
            Some(node) => node.label().to_owned().into(),
            None => format!("{name} (not connected)").into(),
        },
    }
}

/// What the button and the menu of an application say about keeping it where it is.
fn pin_label(app: &AppStreams) -> String {
    let name = &app.name;
    match (app.pinned, app.direction) {
        _ if !app.parts.is_empty() => "Choose one device for all of it first".into(),
        _ if app.device.is_none() => "Choose a channel first".into(),
        (false, Direction::Playback) => format!("Always play {name} here"),
        (true, Direction::Playback) => format!("Stop always playing {name} here"),
        (false, Direction::Recording) => format!("Always record this with {name}"),
        (true, Direction::Recording) => format!("Stop always recording this with {name}"),
    }
}

/// Whether a rule moves what this launcher starts, and nothing else.
fn is_for_launcher(rule: &RoutingRule, launcher: &str) -> bool {
    rule.kind() == RuleKind::Launcher
        && rule.direction == Direction::Playback
        && rule.mode == RouteMode::Move
        && rule.pattern.trim().eq_ignore_ascii_case(launcher)
}

impl Render for Apps {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.down.is_none() && !self.is_known {
            return EmptyState::new(
                "app-window",
                "Looking for applications\u{2026}",
                "The audio system is being asked what plays.",
            )
            .into_any_element();
        }
        if let Some(error) = &self.down {
            let (title, text) = match error {
                ServiceError::Starting(_) => (
                    "Looking for applications\u{2026}".into(),
                    "The audio system is being asked what plays.".into(),
                ),
                ServiceError::Off(_) => (
                    "Applications are not followed".into(),
                    "Virtual audio devices are not part of this run. The channels, the effects and \
                     the voice changer work without them."
                        .into(),
                ),
                other => why(other),
            };
            return EmptyState::new("app-window", title, text).into_any_element();
        }
        let mut rows: Vec<AnyElement> = self.render_offer(cx).into_iter().collect();
        rows.extend(self.render_streams(Direction::Playback, cx));
        rows.extend(self.render_streams(Direction::Recording, cx));
        for device in self.listed() {
            self.section(&device, cx);
        }
        let (devices, places) = self.render_devices(window, cx);
        if let Some(wanted) = self.wanted.take()
            && let Some((_, at)) = places.iter().find(|(place, _)| *place == wanted)
        {
            self.scroll.scroll_to_item(rows.len() + at);
        }
        rows.extend(devices);
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("apps-list")
                    .role(Role::List)
                    .aria_label("Applications and devices")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(8.0))
                    .pt(u(4.0))
                    .pb(u(16.0))
                    .children(rows),
            )
            .vertical_scrollbar(&self.scroll)
            .children(self.render_undo(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use deck_routing::{AppInfo, NodeClass, NodeState};

    pub(super) fn node(id: u64, name: &str, description: &str, class: NodeClass) -> Node {
        Node {
            id: NodeId(id),
            serial: id + 100,
            name: name.into(),
            description: description.into(),
            class,
            app: AppInfo {
                name: name.into(),
                ..AppInfo::default()
            },
            media_name: String::new(),
            media_role: String::new(),
            state: NodeState::Running,
            volume: None,
            is_virtual: false,
            is_filter: false,
            captures_monitor: false,
            attached_to: None,
            target: None,
            link_group: None,
            owner: None,
            priority: 0,
            format: None,
            driver_version: None,
        }
    }

    fn graph(nodes: impl IntoIterator<Item = Node>) -> Graph {
        Graph {
            nodes: nodes.into_iter().map(|node| (node.id, node)).collect(),
            ..Graph::default()
        }
    }

    /// Spotify, and the channel for music.
    fn known(spotify: impl FnOnce(&mut Node)) -> Known {
        let mut stream = node(1, "Spotify", "Spotify", NodeClass::PlaybackStream);
        spotify(&mut stream);
        let music = node(2, "deck.music", "Rizzy Deck: Music", NodeClass::Sink);
        Known {
            graph: Arc::new(graph([stream, music])),
            ours: [(NodeId(2), DeckDevice::Channel("music".into()))].into(),
            ..Known::default()
        }
    }

    fn only(known: &Known, config: &RoutingConfig) -> AppStreams {
        let name_of = |device: &DeviceRef| name_in(config, &known.graph, device);
        let mut apps = collect(known, config, name_of);
        assert_eq!(apps.len(), 1);
        apps.remove(0)
    }

    /// Otherwise the page is not drawn again, and says what was before.
    #[test]
    fn what_is_said_of_a_cable_is_news() {
        let with = |change: &dyn Fn(&mut Node)| {
            let mut cable = node(2, "play", "Play", NodeClass::Sink);
            change(&mut cable);
            let nodes = [(DeckDevice::Stream, cable.clone())].into();
            Known {
                graph: Arc::new(graph([cable, node(3, "other", "Other", NodeClass::Sink)])),
                nodes,
                ..Known::default()
            }
        };
        let old = with(&|_| {});
        assert!(old.has_same_devices(&with(&|_| {})));
        // The level is not shown.
        assert!(old.has_same_devices(&with(&|node| node.priority = 7)));
        let format = AudioFormat::STEREO_48K;
        assert!(!old.has_same_devices(&with(&|node| node.format = Some(format))));
        let version = || Some("3.3.1.7".to_owned());
        assert!(!old.has_same_devices(&with(&|node| node.driver_version = version())));
        // Another one takes its place, and a route takes one.
        let mut other = with(&|_| {});
        let place = other.nodes.get_mut(&DeckDevice::Stream).unwrap();
        place.id = NodeId(3);
        assert!(!old.has_same_devices(&other));
        let mut routed = with(&|_| {});
        routed.routes = [("1".to_owned(), vec![NodeId(2)])].into();
        assert!(!old.has_same_devices(&routed));
    }

    #[test]
    fn a_paused_application_is_nowhere_unless_that_is_known() {
        let mut config = RoutingConfig::default();
        let music = DeviceRef::Channel("music".into());
        let app = only(&known(|_| {}), &config);
        assert_eq!((app.device, app.target.as_ref()), (None, "Choose channel"));
        assert_eq!(app.detail, "Paused");
        // It was sent there, by the serial of the device or by its name.
        for target in ["102", "deck.music"] {
            let known = known(|stream| stream.target = Some(target.into()));
            assert_eq!(only(&known, &config).device, Some(music.clone()));
        }
        let nowhere = known(|stream| stream.target = Some("-1".into()));
        assert_eq!(only(&nowhere, &config).device, None);
        // A rule says where it will go.
        config.rules = vec![RoutingRule::playback("Spotify", DeviceRef::Stream)];
        let app = only(&known(|_| {}), &config);
        assert_eq!(app.target, "Rizzy Deck Stream");
        assert!(app.pinned && app.paused);
    }

    #[test]
    fn a_rule_that_is_off_pins_nothing() {
        let mut config = RoutingConfig::default();
        let mut rule = RoutingRule::playback("Spotify", DeviceRef::Stream);
        rule.enabled = false;
        config.rules = vec![rule];
        let app = only(&known(|s| s.attached_to = Some(NodeId(2))), &config);
        assert!(!app.pinned);
        assert_eq!(app.target, "Music");
    }

    #[test]
    fn the_default_is_chosen_by_hand_where_a_rule_would_go_first() {
        let mut graph = graph([
            node(1, "Spotify", "Spotify", NodeClass::PlaybackStream),
            node(7, "alsa.speakers", "Desk Speakers", NodeClass::Sink),
        ]);
        graph.defaults.sink = Some("alsa.speakers".into());
        let known = Known {
            graph: graph.into(),
            ..Known::default()
        };
        let mut config = RoutingConfig::default();
        let app = AppStreams {
            name: "Spotify".into(),
            direction: Direction::Playback,
            detail: "".into(),
            streams: vec![NodeId(1)],
            target: "".into(),
            device: None,
            paused: false,
            pinned: false,
            reason: None,
            launcher: None,
            parts: Vec::new(),
        };
        assert_eq!(by_default(&known, &config, &app), None);
        config.rules = vec![RoutingRule::playback("Spot*", DeviceRef::Stream)];
        let speakers = Some(DeviceRef::Device("alsa.speakers".into()));
        assert_eq!(by_default(&known, &config, &app), speakers);
        config.rules[0].enabled = false;
        assert_eq!(by_default(&known, &config, &app), None);
    }

    #[test]
    fn a_pin_is_a_rule_for_one_application() {
        let music = DeviceRef::Channel("music".into());
        let rule = RoutingRule::playback("Spotify", music.clone());
        assert!(is_pin(&rule, "spotify", Direction::Playback));
        assert!(!is_pin(&rule, "Spotify", Direction::Recording));
        assert!(!is_pin(&rule, "Firefox", Direction::Playback));
        assert!(!is_pin(
            &rule.clone().copying(),
            "Spotify",
            Direction::Playback
        ));
        // A game in Wine, and the name as its user types it.
        let game = RoutingRule::playback("PEAK", music.clone());
        assert!(is_pin(&game, "PEAK.exe", Direction::Playback));
        let game = RoutingRule::playback("peak.EXE", music.clone());
        assert!(is_pin(&game, "PEAK", Direction::Playback));
        let launcher = rule.with_children();
        assert!(!is_pin(&launcher, "Spotify", Direction::Playback));
        assert_eq!(title_of(&launcher), "Spotify");
        let pattern = RoutingRule::playback("*", music);
        assert!(!is_pin(&pattern, "Spotify", Direction::Playback));
    }

    #[test]
    fn devices_have_names() {
        let config = RoutingConfig::default();
        let speakers = node(7, "alsa.speakers", "Desk Speakers", NodeClass::Sink);
        let graph = graph([speakers]);
        let name = |device| name_in(&config, &graph, &device);
        assert_eq!(name(DeviceRef::Microphone), "Rizzy Deck Microphone");
        assert_eq!(
            name(DeviceRef::Device("alsa.speakers".into())),
            "Desk Speakers"
        );
        let gone = DeviceRef::Device("alsa.headset".into());
        assert_eq!(name(gone), "alsa.headset (not connected)");
        assert_eq!(name(DeviceRef::Channel("voice-chat".into())), "Voice Chat");
        assert_eq!(name(DeviceRef::Channel("gone".into())), "gone (removed)");
        assert_eq!(name(DeviceRef::Default), "System default");
    }
}
