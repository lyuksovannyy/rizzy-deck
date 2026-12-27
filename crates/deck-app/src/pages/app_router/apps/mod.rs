//! Which application plays where: what plays now, the rules that are kept, and the devices that
//! applications see.

use crate::bridge;
use crate::pages::mixer::widgets::{
    IconToggle, ask_name, note, picker, problem_row, report, text_button, why,
};
use crate::services::{Diagnostic, Routing, ServiceError, ServiceId, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EmptyState, EntryMenu as _, ICON_GAP, ListRow, ROW_INSET, Removed, SectionHeader, UndoBar,
    confirm, does, icon,
};
use deck_audio::{ChannelId, DeviceSelection, MixId};
use deck_routing::{
    Capabilities, DEFAULT_NAMESPACE, DeckDevice, DeviceRef, Direction, Graph, MatchField, Node,
    NodeId, RouteMode, RoutingConfig, RoutingRule, RuleKind, StreamFamilies, Subject, VirtualCable,
    detect_cables, is_routable, strip_exe,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeMap;
use std::sync::Arc;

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
    /// What the applications were started by. Only asked for while there is a rule for a launcher.
    families: StreamFamilies,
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
                families: match config
                    .rules
                    .iter()
                    .any(|rule| rule.kind() == RuleKind::Launcher)
                {
                    true => router.families(),
                    false => StreamFamilies::new(),
                },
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
    /// A rule that was removed a moment ago, and its place.
    removed: Option<Removed<(usize, RoutingRule)>>,
    scroll: ScrollHandle,
    /// The device whose row is scrolled to as soon as it is there.
    wanted: Option<DeckDevice>,
    _tasks: [Task<()>; 5],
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
            // Where the first stream that is connected goes; most applications have one.
            let device = nodes
                .iter()
                .flat_map(|node| graph.devices_of(node.id))
                .find_map(|id| graph.node(id));
            let paused = device.is_none();
            let device = match device {
                Some(node) => Some(known.reference_of(node)),
                None => pin.map(|rule| rule.target.clone()).or_else(|| {
                    let pending = nodes.iter().find_map(|node| known.pending(node))?;
                    Some(known.reference_of(pending))
                }),
            };
            let target = match &device {
                Some(device) => name_of(device),
                None => "Choose channel".into(),
            };
            let mut titles: Vec<&str> = nodes.iter().map(|node| node.media_name.as_str()).collect();
            titles.retain(|title| !title.is_empty() && *title != name);
            titles.dedup();
            let detail = match (titles.as_slice(), nodes.len()) {
                ([one], _) => (*one).to_owned(),
                (_, 1) => String::new(),
                (_, count) => format!("{count} streams"),
            };
            let detail = match (paused, detail.is_empty()) {
                (true, true) => "Paused".into(),
                (true, false) => format!("Paused, {detail}"),
                (false, _) => detail,
            };
            apps.push(AppStreams {
                pinned: pin.is_some(),
                paused,
                name: name.into(),
                direction,
                detail: detail.into(),
                streams: nodes.iter().map(|node| node.id).collect(),
                target,
                device,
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
    let rules = config.effective_rules();
    let is_ruled = |stream: &NodeId| {
        graph.node(*stream).is_some_and(|node| {
            let subject = Subject::new(node, &known.families);
            (rules.iter()).any(|rule| rule.mode == RouteMode::Move && rule.matches(subject))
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

/// Which applications a rule is for.
fn title_of(rule: &RoutingRule) -> SharedString {
    match rule.pattern.trim() {
        "*" => "Every application".into(),
        launcher if rule.kind() == RuleKind::Launcher => {
            format!("{launcher} and what it starts").into()
        }
        pattern => pattern.to_owned().into(),
    }
}

/// What the choice of a device for one that cannot be made is called.
const INSTALLED: &str = "Installed device";

/// What the button at the end of the row of a device does.
enum DeviceAct {
    /// Removes the output with its channel, if that is known.
    Remove(Option<ChannelId>),
    /// Makes the output with this id.
    Create(String),
    /// Turns it on or off.
    Switch(Switched),
}

/// A device that is there or not.
#[derive(Clone, Copy)]
enum Switched {
    Stream,
    Microphone,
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

    /// Scrolls to the row of a device, once it is known. A device that is not the deck's has none.
    pub fn go_to(&mut self, device: DeviceRef, cx: &mut Context<Self>) {
        self.wanted = match device {
            DeviceRef::Channel(id) => Some(DeckDevice::Channel(id)),
            DeviceRef::Stream => Some(DeckDevice::Stream),
            DeviceRef::Microphone => Some(DeckDevice::Microphone),
            DeviceRef::Default | DeviceRef::Desktop | DeviceRef::App(_) | DeviceRef::Device(_) => {
                None
            }
        };
        cx.notify();
    }

    /// Lays the rows out for the width there is.
    pub fn set_narrow(&mut self, narrow: bool, cx: &mut Context<Self>) {
        if self.narrow != narrow {
            self.narrow = narrow;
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
            self.config = config;
            self.down = down;
            self.problems = problems;
            self.streams = self.collect();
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
        let names = |known: &Known| -> Vec<(NodeId, String)> {
            let devices = [Direction::Playback, Direction::Recording].into_iter();
            devices
                .flat_map(|direction| known.graph.devices(direction))
                .map(|node| (node.id, node.label().to_owned()))
                .collect()
        };
        let present = |known: &Known| -> Vec<DeckDevice> { known.nodes.keys().cloned().collect() };
        if !self.is_known
            || self.streams != streams
            || old.ours != self.known.ours
            || old.capabilities != self.known.capabilities
            || old.feed != self.known.feed
            || present(&old) != present(&self.known)
            || names(&old) != names(&self.known)
        {
            self.is_known = true;
            self.streams = streams;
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

    fn add_rule(&mut self, pattern: String, cx: &mut Context<Self>) {
        self.configure("The rule was not added", cx, |config| {
            let target = config.channels.first();
            let target = target.map_or(DeviceRef::Default, |c| DeviceRef::Channel(c.id.clone()));
            let rule = RoutingRule::playback(pattern, target);
            // Behind one for more applications it would never decide.
            config.rules.insert(rule.place_in(&config.rules), rule);
        });
    }

    /// Removes the rule at a place, if it is still this one, and offers the way back.
    fn remove_rule(&mut self, at: usize, rule: &RoutingRule, cx: &mut Context<Self>) {
        let mut gone = None;
        self.configure("The rule was not removed", cx, |config| {
            if config.rules.get(at) == Some(rule) {
                gone = Some((at, config.rules.remove(at)));
            }
        });
        if let Some(gone) = gone {
            self.removed = Some(Removed::new(gone, cx, |this, cx| {
                this.removed = None;
                cx.notify();
            }));
            cx.notify();
        }
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(removed) = self.removed.take() else {
            return;
        };
        let (at, rule) = removed.what;
        self.configure("The rule was not brought back", cx, |config| {
            let at = at.min(config.rules.len());
            config.rules.insert(at, rule);
        });
        cx.notify();
    }

    fn render_undo(&self, cx: &Context<Self>) -> Option<UndoBar> {
        let (_, rule) = &self.removed.as_ref()?.what;
        let title = format!("Removed the rule for {}", title_of(rule));
        let bar = UndoBar::titled(title, cx.listener(|this, _, _, cx| this.undo(cx)));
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
        choose: impl Fn(&mut Self, DeviceRef, &mut Context<Self>) + Clone + 'static,
    ) -> PopupMenu {
        let targets = this.read(cx).targets(direction, current);
        targets.into_iter().fold(
            menu.max_h(px(400.0)).scrollable(true),
            |menu, target| match target {
                None => menu.separator(),
                Some((name, device, checked)) => {
                    let choose = choose.clone();
                    let item = PopupMenuItem::new(name).checked(checked);
                    menu.item(does(this, item, move |this, _, cx| {
                        choose(this, device.clone(), cx);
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

    fn render_stream(&self, index: usize, app: &AppStreams, cx: &Context<Self>) -> AnyElement {
        let capabilities = self.known.capabilities.as_ref();
        let (can_move, icon_name) = match app.direction {
            Direction::Playback => (capabilities.is_some_and(|c| c.move_playback), "volume-2"),
            Direction::Recording => (capabilities.is_some_and(|c| c.move_recording), "mic"),
        };
        let this = cx.weak_entity();
        let (moved, pinned) = (app.clone(), app.clone());
        let can_pin = can_move && app.device.is_some();
        let pin_label = match app.pinned {
            _ if app.device.is_none() => "Choose a channel first".to_owned(),
            true => format!("Stop always using {} for {}", app.target, app.name),
            false => format!("Always use {} for {}", app.target, app.name),
        };
        let label = match app.direction {
            Direction::Playback => format!("Where {} plays", app.name),
            Direction::Recording => format!("What {} records", app.name),
        };
        let target = picker(
            "target",
            label.clone(),
            app.target.clone(),
            Some(self.picker_width()),
            match app.device {
                Some(_) => cx.tokens().text,
                None => cx.tokens().text_tertiary,
            },
            1,
            cx,
        )
        .disabled(!can_move)
        .dropdown_menu(move |menu, _, cx| match this.upgrade() {
            Some(this) => Self::stream_targets(&this, menu, &moved, cx),
            None => menu,
        });
        let of = app.clone();
        let (pin, choose) = (pin_label.clone(), label.clone());
        let row = ListRow::new(("app", index), app.name.clone())
            .icon(icon_name)
            .subtitle(app.detail.clone())
            .role(Role::ListItem)
            .trailing(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        IconToggle::new("pin", "pin", pin_label)
                            .on(app.pinned)
                            .disabled(!can_pin)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_pinned(&pinned, !pinned.pinned, cx);
                            })),
                    )
                    .child(target),
            );
        div()
            .id(("app-entry", index))
            .child(row)
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, menu, window, cx| {
                    if !can_move {
                        return menu;
                    }
                    let pinned = of.clone();
                    let item = PopupMenuItem::new(pin.clone()).disabled(!can_pin);
                    let item = does(this, item, move |this, _, cx| {
                        this.set_pinned(&pinned, !pinned.pinned, cx);
                    });
                    let (this, moved) = (this.clone(), of.clone());
                    menu.item(item)
                        .submenu(choose.clone(), window, cx, move |menu, _, cx| {
                            Self::stream_targets(&this, menu, &moved, cx)
                        })
                },
            )
            .into_any_element()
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
            move |this, device, cx| this.send_to(&moved, device, cx),
        )
    }

    fn render_streams(&self, direction: Direction, cx: &Context<Self>) -> Vec<AnyElement> {
        let (title, nothing) = match direction {
            Direction::Playback => (
                "Applications that play",
                "Nothing plays. Start a song or a game and choose its channel here.",
            ),
            Direction::Recording => ("Applications that record", ""),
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
        rows.extend(
            apps.into_iter()
                .map(|(index, app)| self.render_stream(index, app, cx)),
        );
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

    /// "Spotify always plays into Music", with the switch and the end of the rule at the edge. On a
    /// narrow page the second half is on a line of its own.
    fn render_rule(&self, index: usize, rule: &RoutingRule, cx: &Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let this = cx.weak_entity();
        let current = rule.target.clone();
        let title = title_of(rule);
        let what = match (rule.direction, rule.mode) {
            (Direction::Playback, RouteMode::Move) => "always plays into",
            (Direction::Playback, RouteMode::Copy) => "also plays into",
            (Direction::Recording, RouteMode::Move) => "always records",
            (Direction::Recording, RouteMode::Copy) => "also records",
        };
        let (removed, of) = (rule.clone(), rule.clone());
        let target = picker(
            "target",
            format!("Device for {title}"),
            name_in(&self.config, &self.known.graph, &current),
            (!self.narrow).then_some(PICKER),
            match rule.enabled {
                true => tokens.text,
                false => tokens.text_tertiary,
            },
            1,
            cx,
        )
        .dropdown_menu(move |menu, _, cx| match this.upgrade() {
            Some(this) => Self::rule_targets(&this, menu, index, cx),
            None => menu,
        });
        let switch = Switch::new("enabled")
            .small()
            .checked(rule.enabled)
            .accessibility_label(format!("Use the rule for {title}"))
            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                this.set_rule_enabled(index, *on, cx);
            }));
        let remove = IconToggle::new("remove", "x", format!("Remove the rule for {title}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.remove_rule(index, &removed, cx);
            }));
        let line = || div().flex().items_center().gap(u(8.0));
        let name = div()
            .min_w_0()
            .truncate()
            .text_color(match rule.enabled {
                true => tokens.text,
                false => tokens.text_tertiary,
            })
            .child(title.clone());
        let what = div()
            .flex_none()
            .text_color(tokens.text_tertiary)
            .child(what);
        let head = line()
            .gap(u(ICON_GAP))
            .child(icon("pin", 16.0, tokens.text_secondary));
        let edge = line().flex_none().child(switch).child(remove);
        div()
            .id(("rule", index))
            .role(Role::ListItem)
            .aria_label(title)
            .test_support()
            .px(u(ROW_INSET))
            .rounded(px(radius::CONTROL))
            .hover(|style| style.bg(tokens.hovered))
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .map(|row| match self.narrow {
                true => row
                    .py(u(6.0))
                    .child(head.child(name.flex_1()).child(edge))
                    .child(
                        line()
                            .pl(u(16.0 + ICON_GAP))
                            .pt(u(4.0))
                            .child(what)
                            .child(div().flex_1().min_w_0().child(target)),
                    ),
                false => row.h(u(ListRow::HEIGHT)).flex().items_center().child(
                    head.size_full()
                        .child(name.max_w(relative(0.4)))
                        .child(what)
                        .child(target)
                        .child(div().flex_1())
                        .child(edge),
                ),
            })
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, menu, window, cx| {
                    let (enabled, removed) = (of.enabled, of.clone());
                    let view = this.clone();
                    let used = PopupMenuItem::new("Use the rule").checked(enabled);
                    menu.item(does(this, used, move |this, _, cx| {
                        this.set_rule_enabled(index, !enabled, cx);
                    }))
                    .submenu("Device", window, cx, move |menu, _, cx| {
                        Self::rule_targets(&view, menu, index, cx)
                    })
                    .separator()
                    .item(does(
                        this,
                        PopupMenuItem::new("Remove the rule").danger(),
                        move |this, _, cx| this.remove_rule(index, &removed, cx),
                    ))
                },
            )
            .into_any_element()
    }

    /// The devices that a rule can be about.
    fn rule_targets(this: &Entity<Self>, menu: PopupMenu, index: usize, cx: &App) -> PopupMenu {
        let Some(rule) = this.read(cx).config.rules.get(index) else {
            return menu;
        };
        Self::target_menu(
            this,
            menu,
            rule.direction,
            Some(&rule.target),
            cx,
            move |this, device, cx| {
                this.configure("The rule was not changed", cx, |config| {
                    if let Some(rule) = config.rules.get_mut(index) {
                        rule.target = device;
                    }
                });
            },
        )
    }

    fn set_rule_enabled(&mut self, index: usize, on: bool, cx: &mut Context<Self>) {
        self.configure("The rule was not changed", cx, |config| {
            if let Some(rule) = config.rules.get_mut(index) {
                rule.enabled = on;
            }
        });
    }

    fn render_rules(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut rows = vec![SectionHeader::new("Rules").into_any_element()];
        if self.config.rules.is_empty() {
            rows.push(self.quiet(
                "No rules. Pin an application to keep it in its channel, or add a rule for one \
                 that does not run now.",
                cx,
            ));
        }
        rows.extend(
            (self.config.rules.iter().enumerate())
                .map(|(index, rule)| self.render_rule(index, rule, cx)),
        );
        let this = cx.weak_entity();
        rows.push(
            div()
                .px(u(12.0))
                .py(u(4.0))
                .flex()
                .child(
                    text_button("add-rule", Some("plus"), "Add rule", cx).on_click(
                        move |_, window, cx| {
                            let this = this.clone();
                            ask_name(
                                "New rule",
                                "The name of the application, such as Spotify. * stands for \
                                 anything: *chrom* also finds Google Chrome. Choose the channel in \
                                 the list afterwards.",
                                "Add rule",
                                "",
                                window,
                                cx,
                                move |pattern, _, cx| {
                                    // Fails only while the window is being closed.
                                    let _ = this.update(cx, |this, cx| this.add_rule(pattern, cx));
                                },
                            );
                        },
                    ),
                )
                .into_any_element(),
        );
        rows
    }

    /// A row for a device that applications see.
    fn render_device(
        &self,
        device: &DeckDevice,
        title: String,
        purpose: &'static str,
        wanted: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let can_create = self.capabilities_create(device);
        let node = self.known.nodes.get(device).filter(|_| wanted);
        let problem = (self.problems.iter())
            .find(|problem| wanted && about(problem, &self.config).as_ref() == Some(device));
        let subtitle = match node {
            // The problem stands below, where it has room.
            _ if problem.is_some() => String::new(),
            Some(node) if !can_create => format!("Uses {}", node.label()),
            Some(_) => purpose.to_owned(),
            None if wanted && !can_create => "No device chosen".to_owned(),
            None => String::new(),
        };
        let (status, dot) = match (node, problem, wanted) {
            (_, _, false) => ("Off", tokens.text_tertiary),
            (_, Some(_), _) => ("Not connected", tokens.danger),
            (Some(_), None, _) => ("Ready", tokens.accent),
            (None, None, _) if !self.is_known => ("", tokens.text_tertiary),
            (None, None, _) => ("Not there yet", tokens.text_tertiary),
        };
        let status_color = match problem {
            Some(_) => tokens.danger,
            None => tokens.text_tertiary,
        };
        let name = match device {
            DeckDevice::Channel(id) => format!("device-{id}"),
            DeckDevice::Stream => "device-stream".into(),
            DeckDevice::MicrophoneFeed | DeckDevice::Microphone => "device-microphone".into(),
            DeckDevice::Desktop
            | DeckDevice::App(_)
            | DeckDevice::Silence
            | DeckDevice::Route(_)
            | DeckDevice::RouteMicrophone(_) => "device-other".into(),
        };
        let act = self.act_of(device, wanted);
        let trailing = match &act {
            DeviceAct::Remove(channel) => {
                let channel = *channel;
                let text = SharedString::from(title.clone());
                IconToggle::new("remove", "x", format!("Remove {title}"))
                    .disabled(channel.is_none())
                    .on_click(cx.listener(move |_, _, window, cx| {
                        if let Some(channel) = channel {
                            Self::ask_to_remove(channel, &text, window, cx);
                        }
                    }))
                    .into_any_element()
            }
            DeviceAct::Create(id) => {
                let id = id.clone();
                text_button("create", None, "Create", cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.create_output(&id, cx)))
                    .into_any_element()
            }
            DeviceAct::Switch(which) => {
                let which = *which;
                Switch::new("exists")
                    .small()
                    .checked(wanted)
                    .accessibility_label(title.clone())
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        this.set_device(which, *on, cx);
                    }))
                    .into_any_element()
            }
        };
        let row_icon = match device {
            DeckDevice::Channel(_) => "speaker",
            DeckDevice::Stream => "radio",
            DeckDevice::MicrophoneFeed | DeckDevice::Microphone => "mic",
            DeckDevice::Desktop => "monitor",
            DeckDevice::App(_) => "app-window",
            DeckDevice::Silence | DeckDevice::Route(_) | DeckDevice::RouteMicrophone(_) => "route",
        };
        let device_picker = (wanted && !can_create).then(|| self.device_picker(device, cx));
        let (of, title) = (device.clone(), SharedString::from(title));
        let entry = SharedString::from(format!("{name}-entry"));
        let row = ListRow::new(SharedString::from(name), title.clone())
            .icon(row_icon)
            .icon_color(Some(dot))
            .subtitle(subtitle)
            .role(Role::ListItem)
            .trailing(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        div()
                            .flex_none()
                            .text_size(u(text::SMALL))
                            .text_color(status_color)
                            .child(status),
                    )
                    .children(device_picker)
                    .child(trailing),
            );
        let row = div().id(entry).child(row).entry_menu_of(
            cx.weak_entity(),
            None,
            |_, _, _| {},
            move |this, menu, window, cx| {
                Self::device_menu(this, menu, (&of, &title), wanted, window, cx)
            },
        );
        let Some(problem) = problem else {
            return row.into_any_element();
        };
        let (problem, fix) = explain(problem, &self.config);
        div()
            .child(row)
            .child(
                note(format!("{problem} {fix}"), cx)
                    .text_color(tokens.text_secondary)
                    .pl(u(ROW_INSET + 16.0 + ICON_GAP))
                    .pr(u(ROW_INSET))
                    .pb(u(8.0)),
            )
            .into_any_element()
    }

    fn capabilities_create(&self, device: &DeckDevice) -> bool {
        let Some(capabilities) = &self.known.capabilities else {
            return true;
        };
        match device {
            DeckDevice::Microphone
            | DeckDevice::MicrophoneFeed
            | DeckDevice::RouteMicrophone(_) => capabilities.virtual_sources,
            DeckDevice::Stream | DeckDevice::Desktop | DeckDevice::App(_) => {
                capabilities.virtual_sinks && !capabilities.private_sinks
            }
            DeckDevice::Channel(_) | DeckDevice::Silence | DeckDevice::Route(_) => {
                capabilities.virtual_sinks
            }
        }
    }

    /// Chooses an installed device where the system cannot make one.
    fn device_picker(&self, device: &DeckDevice, cx: &Context<Self>) -> AnyElement {
        let shown = self.installed(device).unwrap_or_else(|| "Automatic".into());
        let this = cx.weak_entity();
        let device = device.clone();
        picker(
            "device",
            INSTALLED,
            shown,
            Some(self.picker_width()),
            cx.tokens().text,
            1,
            cx,
        )
        .dropdown_menu(move |menu, _, cx| match this.upgrade() {
            Some(this) => Self::installed_menu(&this, menu, &device, cx),
            None => menu,
        })
        .into_any_element()
    }

    /// The installed device that was chosen for one of the deck's.
    fn installed(&self, device: &DeckDevice) -> Option<String> {
        let config = &self.config;
        match device {
            DeckDevice::Channel(id) => {
                let channel = config.channels.iter().find(|channel| channel.id == *id);
                channel.and_then(|channel| channel.device.clone())
            }
            DeckDevice::Stream => config.stream_endpoint.clone(),
            _ => config.microphone_sink.clone(),
        }
    }

    fn installed_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        device: &DeckDevice,
        cx: &App,
    ) -> PopupMenu {
        let view = this.read(cx);
        let (graph, current) = (&view.known.graph, view.installed(device));
        let cables = detect_cables(graph);
        let choose = |name: SharedString, choice: Option<String>| {
            let device = device.clone();
            let source = choice
                .as_ref()
                .and_then(|name| other_side(graph, &cables, name));
            let item = PopupMenuItem::new(name).checked(choice == current);
            does(this, item, move |this, _, cx| {
                let (choice, source) = (choice.clone(), source.clone());
                this.configure("The device was not changed", cx, |config| {
                    use_device(config, &device, choice, source);
                });
            })
        };
        let menu = menu
            .max_h(px(400.0))
            .scrollable(true)
            .item(choose("Automatic".into(), None))
            .separator();
        graph.devices(Direction::Playback).fold(menu, |menu, node| {
            let name = node.label().to_owned();
            menu.item(choose(name.clone().into(), Some(name)))
        })
    }

    /// What can be done with a device of the deck, for its row and its menu.
    fn act_of(&self, device: &DeckDevice, wanted: bool) -> DeviceAct {
        match device {
            DeckDevice::Channel(id) if wanted => {
                let audio = &self.services.audio;
                let channel = audio.config().ok().and_then(|config| {
                    let mut channels = config.channels.into_iter();
                    channels.find(|channel| audio.app_channel(channel.id).as_deref() == Some(id))
                });
                DeviceAct::Remove(channel.map(|channel| channel.id))
            }
            DeckDevice::Channel(id) => DeviceAct::Create(id.clone()),
            DeckDevice::Stream => DeviceAct::Switch(Switched::Stream),
            _ => DeviceAct::Switch(Switched::Microphone),
        }
    }

    fn create_output(&mut self, id: &str, cx: &mut Context<Self>) {
        self.configure("The output was not created", cx, |config| {
            for channel in config.channels.iter_mut().filter(|c| c.id == id) {
                channel.enabled = true;
            }
        });
    }

    fn set_device(&mut self, which: Switched, on: bool, cx: &mut Context<Self>) {
        self.configure("The device was not changed", cx, |config| match which {
            Switched::Stream => config.stream_device = on,
            Switched::Microphone => config.microphone_device = on,
        });
    }

    fn ask_to_remove(channel: ChannelId, title: &str, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        confirm(
            format!("Remove {title}?"),
            "The output disappears for other applications, and its channel with its levels and \
             effects goes with it.",
            "Remove",
            window,
            cx,
            move |_, cx| {
                // Fails only while the window is being closed.
                let _ = this.update(cx, |this, cx| {
                    let result = this.services.audio.remove_channel(channel);
                    report("The output was not removed", result, &this.services);
                    this.refresh(cx);
                });
            },
        );
    }

    /// The menu of the row of a device.
    fn device_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        (device, title): (&DeckDevice, &SharedString),
        wanted: bool,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let view = this.read(cx);
        let act = view.act_of(device, wanted);
        let can_choose = wanted && !view.capabilities_create(device);
        let menu = match can_choose {
            true => {
                let (this, device) = (this.clone(), device.clone());
                menu.submenu(INSTALLED, window, cx, move |menu, _, cx| {
                    Self::installed_menu(&this, menu, &device, cx)
                })
                .separator()
            }
            false => menu,
        };
        menu.item(match act {
            DeviceAct::Remove(channel) => {
                let title = title.clone();
                let item = PopupMenuItem::new("Remove\u{2026}")
                    .danger()
                    .disabled(channel.is_none());
                does(this, item, move |_, window, cx| {
                    if let Some(channel) = channel {
                        Self::ask_to_remove(channel, &title, window, cx);
                    }
                })
            }
            DeviceAct::Create(id) => {
                does(this, PopupMenuItem::new("Create"), move |this, _, cx| {
                    this.create_output(&id, cx)
                })
            }
            DeviceAct::Switch(which) => {
                let label = match wanted {
                    true => "Turn off",
                    false => "Turn on",
                };
                does(this, PopupMenuItem::new(label), move |this, _, cx| {
                    this.set_device(which, !wanted, cx);
                })
            }
        })
    }

    /// Says when nothing plays into the deck's microphone, and offers to change that.
    fn render_feed(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let mixer = self.services.audio.mixer().ok()?;
        let wanted = self.known.feed.clone()?;
        if mixer.config().microphone.device == wanted {
            return None;
        }
        Some(
            div()
                .pl(u(40.0))
                .pr(u(12.0))
                .pb(u(8.0))
                .flex()
                .items_center()
                .gap(u(12.0))
                .child(
                    note(
                        "The microphone is silent, because the microphone mix plays into another \
                         device.",
                        cx,
                    )
                    .flex_1()
                    .min_w_0(),
                )
                .child(
                    text_button("connect-microphone", None, "Connect", cx).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let result = mixer.select_output(MixId::Microphone, wanted.clone());
                            report("The microphone was not connected", result, &this.services);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
        )
    }

    /// Whether the device has a row that is on, which tells its problems.
    fn has_row(&self, device: &DeckDevice) -> bool {
        match device {
            DeckDevice::Channel(id) => {
                let mut channels = self.config.channels.iter();
                channels.any(|channel| channel.enabled && channel.id == *id)
            }
            DeckDevice::Stream => self.config.stream_device,
            DeckDevice::Microphone | DeckDevice::MicrophoneFeed => self.config.microphone_device,
            // It comes and goes by itself.
            DeckDevice::Desktop | DeckDevice::App(_) => false,
            // The view of the routes has those.
            DeckDevice::Silence | DeckDevice::Route(_) | DeckDevice::RouteMicrophone(_) => false,
        }
    }

    /// One switch for "everything through the mixer": the channel is the default output then.
    fn render_catch_all(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let channel = catch_all(&self.config)?;
        let on = is_catch_all(&self.config);
        let subtitle = match on {
            true => format!("What has no channel of its own plays into {}", channel.name),
            false => "Off: only applications with a channel are in the mixer".into(),
        };
        let target = DeviceRef::Channel(channel.id.clone());
        let label = "Send all applications through the mixer";
        let row = ListRow::new("send-all", label)
            .icon("sliders-vertical")
            .subtitle(subtitle)
            .role(Role::ListItem)
            .trailing(
                Switch::new("send-all-on")
                    .small()
                    .checked(on)
                    .accessibility_label(label)
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        let sink = on.then(|| target.clone());
                        this.configure("The default output was not changed", cx, |config| {
                            config.default_sink = sink;
                        });
                    })),
            );
        Some(row.into_any_element())
    }

    /// The rows of the devices, and which of them is for which device of the deck.
    fn render_devices(&self, cx: &Context<Self>) -> (Vec<AnyElement>, Vec<(DeckDevice, usize)>) {
        let mut places = Vec::new();
        let prefix = self.config.device_prefix.trim();
        let enabled = self.config.enabled;
        let mut rows = vec![SectionHeader::new("Devices that applications see").into_any_element()];
        rows.push(
            ListRow::new("devices-enabled", "Virtual audio devices")
                .icon("cable")
                .subtitle(match enabled {
                    true => "They exist while Rizzy Deck runs",
                    false => "Off: applications play straight to your outputs",
                })
                .role(Role::ListItem)
                .trailing(
                    Switch::new("enabled")
                        .small()
                        .checked(enabled)
                        .accessibility_label("Virtual audio devices")
                        .on_change(cx.listener(|this, on: &bool, _, cx| {
                            let on = *on;
                            this.configure("The devices were not changed", cx, |config| {
                                config.enabled = on;
                            });
                        })),
                )
                .into_any_element(),
        );
        // What no row below tells.
        rows.extend(
            (self.problems.iter())
                .filter(|problem| {
                    !enabled || !about(problem, &self.config).is_some_and(|d| self.has_row(&d))
                })
                .map(|problem| {
                    let (text, fix) = explain(problem, &self.config);
                    let told = Diagnostic::warning(ServiceId::Routing, problem.key.clone(), text);
                    let row = problem_row(&told.with_fix(fix), cx);
                    row.px(u(ROW_INSET)).into_any_element()
                }),
        );
        if !enabled {
            return (rows, places);
        }
        rows.extend(self.render_catch_all(cx));
        places.push((DeckDevice::Microphone, rows.len()));
        rows.push(self.render_device(
            &DeckDevice::Microphone,
            format!("{prefix} Microphone"),
            "Choose it as the microphone in a call or a game",
            self.config.microphone_device,
            cx,
        ));
        if self.config.microphone_device {
            rows.extend(self.render_feed(cx));
        }
        places.push((DeckDevice::Stream, rows.len()));
        rows.push(self.render_device(
            &DeckDevice::Stream,
            format!("{prefix} Stream"),
            "An output with the stream mix, for OBS to record",
            self.config.stream_device,
            cx,
        ));
        for channel in &self.config.channels {
            let device = DeckDevice::Channel(channel.id.clone());
            places.push((device.clone(), rows.len()));
            rows.push(self.render_device(
                &device,
                format!("{prefix}: {}", channel.name),
                "",
                channel.enabled,
                cx,
            ));
        }
        if let Some(capabilities) = &self.known.capabilities {
            rows.extend(capabilities.notes.iter().map(|text| {
                note(text.clone(), cx)
                    .px(u(12.0))
                    .py(u(4.0))
                    .into_any_element()
            }));
        }
        (rows, places)
    }
}

/// The channel that gets what has none: the one that is the default output, "System", or the first.
fn catch_all(config: &RoutingConfig) -> Option<&deck_routing::ChannelConfig> {
    let find = |id: &str| {
        let mut channels = config.channels.iter();
        channels.find(|channel| channel.enabled && channel.id == id)
    };
    let chosen = match &config.default_sink {
        Some(DeviceRef::Channel(id)) => find(id),
        _ => None,
    };
    chosen
        .or_else(|| find("system"))
        .or_else(|| config.channels.iter().find(|channel| channel.enabled))
}

/// Whether every application plays into the mixer unless it is told otherwise.
fn is_catch_all(config: &RoutingConfig) -> bool {
    matches!(&config.default_sink, Some(DeviceRef::Channel(_)))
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

/// Whether a problem belongs to a route and not to an application or a device in this view.
pub(crate) fn is_of_route(problem: &Diagnostic, config: &RoutingConfig) -> bool {
    let action = problem.key.strip_prefix("failed:").unwrap_or_default();
    let device = about(problem, config);
    action.contains("audio route")
        || matches!(
            device,
            Some(DeckDevice::Silence | DeckDevice::Route(_) | DeckDevice::RouteMicrophone(_))
        )
}

/// The device of the deck that a problem is about, if it is one.
fn about(problem: &Diagnostic, config: &RoutingConfig) -> Option<DeckDevice> {
    let action = problem.key.strip_prefix("failed:")?;
    let own = match action {
        "connect the virtual microphone" => Some(DeckDevice::Microphone),
        _ => None,
    };
    own.or_else(|| {
        let specs = config.device_specs(DEFAULT_NAMESPACE).into_iter();
        let channels = (config.channels.iter()).map(|c| DeckDevice::Channel(c.id.clone()));
        let by_name = specs
            .filter(|(_, spec)| action.strip_suffix(spec.description.as_str()).is_some())
            .map(|(device, _)| device);
        let by_reference = channels
            .chain([DeckDevice::Stream, DeckDevice::Microphone])
            .filter(|device| {
                let reference = device.reference();
                reference.is_some_and(|name| action.starts_with(&format!("use {name} (")))
            });
        by_name.chain(by_reference).next()
    })
    .map(|device| match device {
        // One device to the user.
        DeckDevice::MicrophoneFeed => DeckDevice::Microphone,
        device => device,
    })
}

/// A problem of the routing and what to do, in words of the page. The log has those of the router,
/// with the numbers of nodes and ports.
fn explain(problem: &Diagnostic, config: &RoutingConfig) -> (String, String) {
    const AGAIN: &str = "Turn Virtual audio devices off and on again.";
    let fix = problem.fix.clone();
    let Some(action) = problem.key.strip_prefix("failed:") else {
        // It is no step of the router that failed, and says itself what it is about.
        return (problem.problem.clone(), fix.unwrap_or_default());
    };
    let text = match (action, about(problem, config)) {
        ("connect the virtual microphone", _) => "The virtual microphone is not connected.".into(),
        (action, Some(device)) if action.starts_with("use ") => {
            let name = device.reference();
            let name = name.map_or_else(SharedString::default, |device| {
                name_in(config, &Graph::default(), &device)
            });
            return (
                format!("The device chosen for {name} is not there."),
                fix.unwrap_or_else(|| "Connect it, or choose another one.".into()),
            );
        }
        (action, Some(_)) if action.starts_with("create ") => {
            "The system did not create this device.".into()
        }
        (action, Some(_)) if action.starts_with("remove ") => {
            "The system did not remove this device.".into()
        }
        (action, _) if action.starts_with("move ") => {
            return (
                "An application could not be moved to its device.".into(),
                fix.unwrap_or_else(|| "Choose the device again in the list above.".into()),
            );
        }
        ("set up the audio devices", _) => "The virtual audio devices are not complete.".into(),
        _ => "The audio system refused a change of the devices.".into(),
    };
    (text, fix.unwrap_or_else(|| AGAIN.into()))
}

/// The name of the side of a cable that applications record from.
fn other_side(graph: &Graph, cables: &[VirtualCable], sink: &str) -> Option<String> {
    let sink = graph.device(Direction::Playback, sink)?.id;
    let cable = cables.iter().find(|cable| cable.sink == Some(sink))?;
    Some(graph.node(cable.source?)?.label().to_owned())
}

/// Puts an installed device in the place of a virtual one.
fn use_device(
    config: &mut RoutingConfig,
    device: &DeckDevice,
    choice: Option<String>,
    source: Option<String>,
) {
    match device {
        DeckDevice::Channel(id) => {
            for channel in config
                .channels
                .iter_mut()
                .filter(|channel| channel.id == *id)
            {
                channel.device = choice.clone();
            }
        }
        DeckDevice::Stream => config.stream_endpoint = choice,
        DeckDevice::MicrophoneFeed | DeckDevice::Microphone => {
            config.microphone_sink = choice;
            config.microphone_source = source;
        }
        DeckDevice::Desktop
        | DeckDevice::App(_)
        | DeckDevice::Silence
        | DeckDevice::Route(_)
        | DeckDevice::RouteMicrophone(_) => {}
    }
}

impl Render for Apps {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let mut rows = self.render_streams(Direction::Playback, cx);
        rows.extend(self.render_streams(Direction::Recording, cx));
        rows.extend(self.render_rules(cx));
        let (devices, places) = self.render_devices(cx);
        if let Some(wanted) = self.wanted.take()
            && let Some((_, at)) = places.iter().find(|(device, _)| *device == wanted)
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

    fn node(id: u64, name: &str, description: &str, class: NodeClass) -> Node {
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
        };
        assert_eq!(by_default(&known, &config, &app), None);
        config.rules = vec![RoutingRule::playback("Spot*", DeviceRef::Stream)];
        let speakers = Some(DeviceRef::Device("alsa.speakers".into()));
        assert_eq!(by_default(&known, &config, &app), speakers);
        config.rules[0].enabled = false;
        assert_eq!(by_default(&known, &config, &app), None);
    }

    #[test]
    fn problems_belong_to_their_device_and_are_plain() {
        let config = RoutingConfig::default();
        let problem = |action: &str| {
            let text = format!("cannot {action}: audio node 57 was not found");
            Diagnostic::warning(ServiceId::Routing, format!("failed:{action}"), text)
        };
        for (action, device) in [
            (
                "connect the virtual microphone",
                Some(DeckDevice::Microphone),
            ),
            (
                "create Rizzy Deck Microphone Feed",
                Some(DeckDevice::Microphone),
            ),
            (
                "create Rizzy Deck: Music",
                Some(DeckDevice::Channel("music".into())),
            ),
            (
                "move Spotify to Rizzy Deck: Music",
                Some(DeckDevice::Channel("music".into())),
            ),
            ("set up the audio devices", None),
        ] {
            let problem = problem(action);
            assert_eq!(about(&problem, &config), device, "{action}");
            let (text, fix) = explain(&problem, &config);
            assert!(!text.contains("57") && text.ends_with('.'), "{text}");
            assert!(fix.ends_with('.'), "{fix}");
        }
        // One that is not of the router says what it is about.
        let words = "Rizzy Deck is not the system microphone";
        let other = Diagnostic::warning(ServiceId::Routing, "system-microphone", words);
        let other = other.with_fix("Clear Default input in the settings.");
        let (text, fix) = explain(&other, &config);
        assert!(text.contains("system microphone"), "{text}");
        assert_eq!(fix, "Clear Default input in the settings.");
    }

    #[test]
    fn everything_goes_to_the_system_channel_if_there_is_one() {
        let mut config = RoutingConfig::default();
        let name = |config: &RoutingConfig| catch_all(config).map(|channel| channel.id.clone());
        assert_eq!(name(&config).as_deref(), Some("system"));
        assert!(!is_catch_all(&config));
        config.default_sink = Some(DeviceRef::Channel("music".into()));
        assert_eq!(name(&config).as_deref(), Some("music"));
        assert!(is_catch_all(&config));
        config.default_sink = None;
        config.channels.retain(|channel| channel.id != "system");
        assert_eq!(name(&config).as_deref(), Some("game"));
        config.channels.clear();
        assert_eq!(name(&config), None);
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
        assert_eq!(title_of(&launcher), "Spotify and what it starts");
        let pattern = RoutingRule::playback("*", music);
        assert!(!is_pin(&pattern, "Spotify", Direction::Playback));
    }

    #[test]
    fn installed_devices_take_the_place_of_virtual_ones() {
        let mut config = RoutingConfig::default();
        let cable = Some("CABLE Input".to_owned());
        let output = Some("CABLE Output".to_owned());
        let music = DeckDevice::Channel("music".into());
        use_device(&mut config, &music, cable.clone(), None);
        let channel = config.channels.iter().find(|channel| channel.id == "music");
        assert_eq!(channel.and_then(|channel| channel.device.clone()), cable);
        use_device(
            &mut config,
            &DeckDevice::Microphone,
            cable.clone(),
            output.clone(),
        );
        assert_eq!(config.microphone_sink, cable);
        assert_eq!(config.microphone_source, output);
        use_device(&mut config, &DeckDevice::Microphone, None, None);
        assert_eq!(config.microphone_sink, None);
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
