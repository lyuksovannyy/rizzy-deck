//! Which application plays where: what plays now, the rules that are kept, and the devices that
//! applications see.

use super::widgets::{
    IconToggle, ask_name, confirm, note, picker, problem_row, report, text_button, why,
};
use crate::bridge;
use crate::services::{Diagnostic, Routing, ServiceError, ServiceId, Services};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{EmptyState, ListRow, SectionHeader};
use deck_audio::{DeviceSelection, MixId};
use deck_routing::{
    Capabilities, DEFAULT_NAMESPACE, DeckDevice, DeviceRef, Direction, Graph, MatchField, Node,
    NodeId, RouteMode, RoutingConfig, RoutingRule, VirtualCable, detect_cables, is_routable,
};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The width of the button with the device of an application, in design pixels.
const PICKER: f32 = 132.0;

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
    /// Where it plays or records.
    pub target: SharedString,
    /// The same as a rule says it, if it is a device of the deck or the default.
    pub device: DeviceRef,
    /// Whether a rule for just this application is kept.
    pub pinned: bool,
}

/// What the page knows of the audio system.
#[derive(Default)]
struct Known {
    graph: Arc<Graph>,
    /// The nodes of the deck's own devices.
    ours: BTreeMap<NodeId, DeckDevice>,
    capabilities: Option<Capabilities>,
}

/// The view.
pub struct Apps {
    services: Services,
    config: RoutingConfig,
    known: Known,
    down: Option<ServiceError>,
    problems: Vec<Diagnostic>,
    streams: Vec<AppStreams>,
    scroll: ScrollHandle,
    _tasks: [Task<()>; 5],
}

/// The name a rule for this stream uses.
fn app_name(node: &Node) -> &str {
    match node.app.name.is_empty() {
        true => node.label(),
        false => &node.app.name,
    }
}

/// Whether a rule is about this one application and nothing else, as the pin makes it.
fn is_pin(rule: &RoutingRule, name: &str, direction: Direction) -> bool {
    rule.direction == direction
        && rule.field == MatchField::App
        && rule.mode == RouteMode::Move
        && rule.pattern.eq_ignore_ascii_case(name)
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
            // Where the first stream that is connected goes; most applications have one.
            let device = nodes
                .iter()
                .flat_map(|node| graph.devices_of(node.id))
                .find_map(|id| graph.node(id));
            let (device, target) = match device {
                None => (DeviceRef::Default, "Paused".into()),
                Some(node) => match known.ours.get(&node.id) {
                    Some(ours) => (ours.reference(), name_of(&ours.reference())),
                    None => (
                        DeviceRef::Device(node.name.clone()),
                        SharedString::from(node.label().to_owned()),
                    ),
                },
            };
            let mut titles: Vec<&str> = nodes.iter().map(|node| node.media_name.as_str()).collect();
            titles.retain(|title| !title.is_empty() && *title != name);
            titles.dedup();
            let detail = match (titles.as_slice(), nodes.len()) {
                ([one], _) => (*one).to_owned(),
                (_, 1) => String::new(),
                (_, count) => format!("{count} streams"),
            };
            apps.push(AppStreams {
                pinned: config
                    .rules
                    .iter()
                    .any(|rule| is_pin(rule, &name, direction)),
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
            down: None,
            problems: Vec::new(),
            streams: Vec::new(),
            scroll: ScrollHandle::new(),
            _tasks: tasks,
        };
        this.refresh(cx);
        this
    }

    /// The applications that play or record.
    pub fn streams(&self) -> &[AppStreams] {
        &self.streams
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let routing = &self.services.routing;
        let config = self.services.settings.get::<RoutingConfig>();
        let down = routing.status().err();
        let known = routing.with_router(|router| Known {
            graph: router.backend().graph(),
            ours: router
                .devices()
                .into_iter()
                .map(|(device, node)| (node.node, device))
                .collect(),
            capabilities: Some(router.backend().capabilities()),
        });
        let known = known.unwrap_or_default();
        let streams = collect(&known, &config, |device| name_in(&config, device));
        let problems = self.services.diagnostics.of(ServiceId::Routing);
        let same = self.config == config
            && self.down == down
            && self.streams == streams
            && self.problems == problems
            && self.known.ours == known.ours
            && self.known.capabilities == known.capabilities
            && self.known.graph.nodes.len() == known.graph.nodes.len();
        self.config = config;
        self.known = known;
        self.down = down;
        self.streams = streams;
        self.problems = problems;
        if !same {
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
        let by_hand = (!app.pinned && device != DeviceRef::Default).then_some(device);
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
        let device = app.device.clone();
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
            config.rules.push(RoutingRule::playback(pattern, target));
        });
    }

    /// The devices an application can use, as entries of a menu.
    fn targets(
        &self,
        direction: Direction,
        current: &DeviceRef,
    ) -> Vec<Option<(SharedString, DeviceRef, bool)>> {
        let mut list = vec![Some((
            SharedString::from("System default"),
            DeviceRef::Default,
            *current == DeviceRef::Default,
        ))];
        let mut offer = |device: DeviceRef| {
            let name = name_in(&self.config, &device);
            let checked = device == *current;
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
            let checked = device == *current;
            list.push(Some((node.label().to_owned().into(), device, checked)));
        }
        list
    }

    /// Fills a menu with devices.
    fn target_menu(
        this: &WeakEntity<Self>,
        menu: PopupMenu,
        direction: Direction,
        current: &DeviceRef,
        cx: &mut Context<PopupMenu>,
        choose: impl Fn(&mut Self, DeviceRef, &mut Context<Self>) + Clone + 'static,
    ) -> PopupMenu {
        let Some(view) = this.upgrade() else {
            return menu;
        };
        let targets = view.read(cx).targets(direction, current);
        targets.into_iter().fold(
            menu.max_h(px(400.0)).scrollable(true),
            |menu, target| match target {
                None => menu.separator(),
                Some((name, device, checked)) => {
                    let (this, choose) = (this.clone(), choose.clone());
                    menu.item(PopupMenuItem::new(name).checked(checked).on_click(
                        move |_, _, cx| {
                            let device = device.clone();
                            // Fails only while the window is being closed.
                            let _ = this.update(cx, |this, cx| choose(this, device, cx));
                        },
                    ))
                }
            },
        )
    }

    fn render_stream(&self, index: usize, app: &AppStreams, cx: &Context<Self>) -> ListRow {
        let capabilities = self.known.capabilities.as_ref();
        let (can_move, icon_name) = match app.direction {
            Direction::Playback => (capabilities.is_some_and(|c| c.move_playback), "volume-2"),
            Direction::Recording => (capabilities.is_some_and(|c| c.move_recording), "mic"),
        };
        let this = cx.weak_entity();
        let (moved, pinned) = (app.clone(), app.clone());
        let pin_label = match app.pinned {
            true => format!("Stop always using {} for {}", app.target, app.name),
            false => format!("Always use {} for {}", app.target, app.name),
        };
        let label = match app.direction {
            Direction::Playback => format!("Where {} plays", app.name),
            Direction::Recording => format!("What {} records", app.name),
        };
        let target = picker(
            "target",
            label,
            app.target.clone(),
            Some(PICKER),
            cx.tokens().text,
            cx,
        )
        .disabled(!can_move)
        .dropdown_menu(move |menu, _, cx| {
            let app = moved.clone();
            Self::target_menu(
                &this,
                menu,
                app.direction,
                &app.device.clone(),
                cx,
                move |this, device, cx| this.send_to(&app, device, cx),
            )
        });
        ListRow::new(("app", index), app.name.clone())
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
                            .disabled(!can_move)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_pinned(&pinned, !pinned.pinned, cx);
                            })),
                    )
                    .child(target),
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
                .map(|(index, app)| self.render_stream(index, app, cx).into_any_element()),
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

    fn render_rule(&self, index: usize, rule: &RoutingRule, cx: &Context<Self>) -> ListRow {
        let this = cx.weak_entity();
        let current = rule.target.clone();
        let direction = rule.direction;
        let title = match rule.pattern.trim() {
            "*" => "Every application".to_owned(),
            pattern => pattern.to_owned(),
        };
        let what = match (direction, rule.mode) {
            (Direction::Playback, RouteMode::Move) => "always plays into",
            (Direction::Playback, RouteMode::Copy) => "also plays into",
            (Direction::Recording, RouteMode::Move) => "always records",
            (Direction::Recording, RouteMode::Copy) => "also records",
        };
        let removed = rule.clone();
        ListRow::new(("rule", index), title.clone())
            .icon("pin")
            .subtitle(what)
            .role(Role::ListItem)
            .trailing(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        picker(
                            "target",
                            format!("Device for {title}"),
                            name_in(&self.config, &current),
                            Some(PICKER),
                            cx.tokens().text,
                            cx,
                        )
                        .dropdown_menu(move |menu, _, cx| {
                            Self::target_menu(
                                &this,
                                menu,
                                direction,
                                &current,
                                cx,
                                move |this, device, cx| {
                                    this.configure("The rule was not changed", cx, |config| {
                                        if let Some(rule) = config.rules.get_mut(index) {
                                            rule.target = device;
                                        }
                                    });
                                },
                            )
                        }),
                    )
                    .child(
                        Switch::new("enabled")
                            .small()
                            .checked(rule.enabled)
                            .accessibility_label(format!("Use the rule for {title}"))
                            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                                let on = *on;
                                this.configure("The rule was not changed", cx, |config| {
                                    if let Some(rule) = config.rules.get_mut(index) {
                                        rule.enabled = on;
                                    }
                                });
                            })),
                    )
                    .child(
                        IconToggle::new("remove", "x", format!("Remove the rule for {title}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let removed = removed.clone();
                                this.configure("The rule was not removed", cx, |config| {
                                    if config.rules.get(index) == Some(&removed) {
                                        config.rules.remove(index);
                                    }
                                });
                            })),
                    ),
            )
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
                .map(|(index, rule)| self.render_rule(index, rule, cx).into_any_element()),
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

    /// What went wrong with a device of the deck.
    fn problem_of(&self, device: &DeckDevice, description: &str) -> Option<&Diagnostic> {
        let reference = format!("use {} (", device.reference());
        self.problems
            .iter()
            .find(|problem| problem.key.ends_with(description) || problem.key.contains(&reference))
    }

    /// Whether the device exists, and which one it is.
    fn node_of(&self, device: &DeckDevice) -> Option<Node> {
        let direction = match device {
            DeckDevice::Microphone => Direction::Recording,
            _ => Direction::Playback,
        };
        self.services
            .routing
            .resolve(&device.reference(), direction)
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
        let node = self.node_of(device).filter(|_| wanted);
        let problem = self.problem_of(device, &title).filter(|_| wanted);
        let subtitle = match (&node, problem) {
            (Some(node), _) if !can_create => format!("Uses {}", node.label()),
            (Some(_), _) => purpose.to_owned(),
            (None, Some(problem)) => match &problem.fix {
                Some(fix) => format!("{} {fix}", problem.problem),
                None => problem.problem.clone(),
            },
            (None, None) if !wanted => "Off".to_owned(),
            (None, None) if !can_create => "No device chosen".to_owned(),
            (None, None) => "Not there yet".to_owned(),
        };
        let dot = match (&node, problem, wanted) {
            (Some(_), ..) => tokens.accent,
            (None, Some(_), _) => tokens.danger,
            _ => tokens.text_tertiary,
        };
        let name = match device {
            DeckDevice::Channel(id) => format!("device-{id}"),
            DeckDevice::Stream => "device-stream".into(),
            DeckDevice::MicrophoneFeed | DeckDevice::Microphone => "device-microphone".into(),
        };
        let trailing =
            match device {
                DeckDevice::Channel(id) if wanted => self.remove_channel_button(id, &title, cx),
                DeckDevice::Channel(id) => {
                    let id = id.clone();
                    text_button("create", None, "Create", cx)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.configure("The output was not created", cx, |config| {
                                for channel in config.channels.iter_mut().filter(|c| c.id == id) {
                                    channel.enabled = true;
                                }
                            });
                        }))
                        .into_any_element()
                }
                _ => {
                    let is_stream = *device == DeckDevice::Stream;
                    Switch::new("exists")
                        .small()
                        .checked(wanted)
                        .accessibility_label(title.clone())
                        .on_change(cx.listener(move |this, on: &bool, _, cx| {
                            let on = *on;
                            this.configure("The device was not changed", cx, |config| {
                                match is_stream {
                                    true => config.stream_device = on,
                                    false => config.microphone_device = on,
                                }
                            });
                        }))
                        .into_any_element()
                }
            };
        let row_icon = match device {
            DeckDevice::Channel(_) => "speaker",
            DeckDevice::Stream => "radio",
            DeckDevice::MicrophoneFeed | DeckDevice::Microphone => "mic",
        };
        let device_picker = (wanted && !can_create).then(|| self.device_picker(device, cx));
        ListRow::new(SharedString::from(name), title)
            .icon(row_icon)
            .icon_color(Some(dot))
            .subtitle(subtitle)
            .role(Role::ListItem)
            .trailing(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .children(device_picker)
                    .child(trailing),
            )
            .into_any_element()
    }

    fn capabilities_create(&self, device: &DeckDevice) -> bool {
        let Some(capabilities) = &self.known.capabilities else {
            return true;
        };
        match device {
            DeckDevice::Microphone | DeckDevice::MicrophoneFeed => capabilities.virtual_sources,
            _ => capabilities.virtual_sinks,
        }
    }

    /// Chooses an installed device where the system cannot make one.
    fn device_picker(&self, device: &DeckDevice, cx: &Context<Self>) -> AnyElement {
        let config = &self.config;
        let current = match device {
            DeckDevice::Channel(id) => {
                let channel = config.channels.iter().find(|channel| channel.id == *id);
                channel.and_then(|channel| channel.device.clone())
            }
            DeckDevice::Stream => config.stream_endpoint.clone(),
            _ => config.microphone_sink.clone(),
        };
        let shown = current.clone().unwrap_or_else(|| "Automatic".into());
        let this = cx.weak_entity();
        let device = device.clone();
        picker(
            "device",
            "Installed device",
            shown,
            Some(PICKER),
            cx.tokens().text,
            cx,
        )
        .dropdown_menu(move |menu, _, cx| {
            let Some(view) = this.upgrade() else {
                return menu;
            };
            let graph = view.read(cx).known.graph.clone();
            let cables = detect_cables(&graph);
            let choose = |name: SharedString, choice: Option<String>| {
                let (this, device) = (this.clone(), device.clone());
                let source = choice
                    .as_ref()
                    .and_then(|name| other_side(&graph, &cables, name));
                PopupMenuItem::new(name)
                    .checked(choice == current)
                    .on_click(move |_, _, cx| {
                        let (choice, source) = (choice.clone(), source.clone());
                        // Fails only while the window is being closed.
                        let _ = this.update(cx, |this, cx| {
                            this.configure("The device was not changed", cx, |config| {
                                use_device(config, &device, choice, source);
                            });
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
        })
        .into_any_element()
    }

    fn remove_channel_button(&self, id: &str, title: &str, cx: &Context<Self>) -> AnyElement {
        let channel = self.services.audio.config().ok().and_then(|config| {
            let mut channels = config.channels.into_iter();
            channels
                .find(|channel| self.services.audio.app_channel(channel.id).as_deref() == Some(id))
        });
        let this = cx.weak_entity();
        let text = SharedString::from(title.to_owned());
        IconToggle::new("remove", "x", format!("Remove {title}"))
            .disabled(channel.is_none())
            .on_click(move |_, window, cx| {
                let Some(channel) = channel.as_ref().map(|channel| channel.id) else {
                    return;
                };
                let this = this.clone();
                confirm(
                    format!("Remove {text}?"),
                    "The output disappears for other applications, and its channel with its levels \
                     and effects goes with it.",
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
            })
            .into_any_element()
    }

    /// Says when nothing plays into the deck's microphone, and offers to change that.
    fn render_feed(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let mixer = self.services.audio.mixer().ok()?;
        let feed = (self.services.routing).resolve(&DeviceRef::Microphone, Direction::Playback)?;
        let devices = mixer.devices();
        let feed = devices
            .of(deck_audio::Direction::Output)
            .find(|device| device.id.name() == feed.name || device.name == feed.description)?;
        let wanted = DeviceSelection::Id(feed.id.clone());
        if mixer.config().stream.device == wanted {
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
                        "The microphone is silent, because the stream mix plays into another \
                         device.",
                        cx,
                    )
                    .flex_1()
                    .min_w_0(),
                )
                .child(
                    text_button("connect-microphone", None, "Connect", cx).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let result = mixer.select_output(MixId::Stream, wanted.clone());
                            report("The microphone was not connected", result, &this.services);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
        )
    }

    fn render_devices(&self, cx: &Context<Self>) -> Vec<AnyElement> {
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
        if !enabled {
            return rows;
        }
        rows.push(self.render_device(
            &DeckDevice::Microphone,
            format!("{prefix} Microphone"),
            "Choose it as the microphone in Discord or a game",
            self.config.microphone_device,
            cx,
        ));
        if self.config.microphone_device {
            rows.extend(self.render_feed(cx));
        }
        rows.push(self.render_device(
            &DeckDevice::Stream,
            format!("{prefix} Stream"),
            "An output with the stream mix, for OBS to record",
            self.config.stream_device,
            cx,
        ));
        for channel in &self.config.channels {
            rows.push(self.render_device(
                &DeckDevice::Channel(channel.id.clone()),
                format!("{prefix}: {}", channel.name),
                "",
                channel.enabled,
                cx,
            ));
        }
        // What the rows do not say already.
        let descriptions: Vec<(DeckDevice, String)> = self
            .config
            .device_specs(DEFAULT_NAMESPACE)
            .into_iter()
            .map(|(device, spec)| (device, spec.description))
            .collect();
        let told = |problem: &Diagnostic| {
            descriptions.iter().any(|(device, description)| {
                *device != DeckDevice::MicrophoneFeed
                    && self.problem_of(device, description) == Some(problem)
            }) || problem.key.contains("failed:use ")
        };
        rows.extend(
            self.problems
                .iter()
                .filter(|problem| !told(problem))
                .map(|problem| problem_row(problem, cx).px(u(12.0)).into_any_element()),
        );
        if let Some(capabilities) = &self.known.capabilities {
            rows.extend(capabilities.notes.iter().map(|text| {
                note(text.clone(), cx)
                    .px(u(12.0))
                    .py(u(4.0))
                    .into_any_element()
            }));
        }
        rows
    }
}

/// The name of a device for the user.
fn name_in(config: &RoutingConfig, device: &DeviceRef) -> SharedString {
    match device {
        DeviceRef::Default => "System default".into(),
        DeviceRef::Channel(id) => {
            let channel = config.channels.iter().find(|channel| channel.id == *id);
            channel.map_or_else(
                || format!("{id} (removed)").into(),
                |channel| channel.name.clone().into(),
            )
        }
        DeviceRef::Stream => "Stream".into(),
        DeviceRef::Microphone => "Virtual microphone".into(),
        DeviceRef::Device(name) => name.clone().into(),
    }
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
    }
}

impl Render for Apps {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let rows = [
            self.render_streams(Direction::Playback, cx),
            self.render_streams(Direction::Recording, cx),
            self.render_rules(cx),
            self.render_devices(cx),
        ];
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("apps-list")
                    .role(Role::List)
                    .aria_label("Applications and devices")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(8.0))
                    .pt(u(4.0))
                    .pb(u(16.0))
                    .children(rows.into_iter().flatten()),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_pin_is_a_rule_for_one_application() {
        let music = DeviceRef::Channel("music".into());
        let rule = RoutingRule::playback("Spotify", music.clone());
        assert!(is_pin(&rule, "spotify", Direction::Playback));
        assert!(!is_pin(&rule, "Spotify", Direction::Recording));
        assert!(!is_pin(&rule, "Firefox", Direction::Playback));
        assert!(!is_pin(&rule.copying(), "Spotify", Direction::Playback));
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
        let name = |device| name_in(&config, &device);
        assert_eq!(name(DeviceRef::Channel("voice-chat".into())), "Voice Chat");
        assert_eq!(name(DeviceRef::Channel("gone".into())), "gone (removed)");
        assert_eq!(name(DeviceRef::Default), "System default");
    }
}
