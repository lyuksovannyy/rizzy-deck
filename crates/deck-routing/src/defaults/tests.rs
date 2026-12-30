use super::*;
use crate::config::RoutingConfig;
use crate::family::tests::FakeProcesses;
use crate::family::{Families, StreamFamilies};
use crate::graph::tests::add_node;
use crate::graph::{Graph, NodeClass, NodeId};
use crate::rules::{RuleOwner, decide};
use std::sync::Arc;

fn all_names(rule: &DefaultRule) -> [&Names; 3] {
    [&rule.linux, &rule.windows, &rule.macos]
}

/// What no rule may be about: programs that only run others, and names that several have.
const SHARED: [&str; 11] = [
    "java",
    "javaw",
    "wine",
    "wine64",
    "wine-preloader",
    "wine64-preloader",
    "electron",
    "python",
    "python3",
    "webrtc voiceengine",
    "audioipc server",
];

#[test]
fn the_catalog_is_sound() {
    let text = include_str!("../../data/default-rules.toml");
    let catalog: Catalog = deck_core::toml::from_str(text).unwrap();
    assert_eq!(catalog.rules, CATALOG.rules);
    let channels = RoutingConfig::default().channels;
    let mut ids = BTreeSet::new();
    for rule in &catalog.rules {
        let id = &rule.id;
        assert!(ids.insert(id), "{id} is there twice");
        assert!(!catalog.retired.contains(id), "{id} is retired");
        assert!(channels.iter().any(|c| c.id == rule.channel), "{id}");
        assert!(!rule.title.is_empty(), "{id}");
        let is_empty = all_names(rule).iter().all(|names| names.is_empty());
        assert_eq!(rule.role.is_some(), is_empty, "{id}");
        assert!(rule.role.is_none() || !rule.with_children, "{id}");
        assert!(rule.role.is_some() || rule.except.is_empty(), "{id}");
        assert_eq!(rule.browser, rule.channel == "browser", "{id}");
        for names in all_names(rule) {
            for name in names.names.iter().chain(&names.programs) {
                assert!(!SHARED.contains(&name.to_lowercase().as_str()), "{id}");
                assert_eq!(strip_exe(name), None, "{id}: {name}");
                assert!(!name.contains('*') && name.trim() == name, "{id}: {name}");
            }
            assert!(!has(&names.names, "chromium"), "{id}");
            assert!(names.apps.iter().all(|app| app.contains('.')), "{id}");
        }
    }
    // No two rules are about the same application.
    for of in [0, 1, 2] {
        let mut taken = BTreeSet::new();
        for rule in &catalog.rules {
            let names = all_names(rule)[of];
            let apps = names.apps.iter().map(|app| ("app", app.to_lowercase()));
            let programs = names.programs.iter().map(|p| ("program", p.to_lowercase()));
            for name in apps.chain(programs) {
                assert!(taken.insert(name.clone()), "{}: {name:?}", rule.id);
            }
        }
    }
    let kinds = [RuleKind::App, RuleKind::Launcher];
    for channel in ["game", "browser", "music", "voice-chat"] {
        let mut rules = default_rules().filter(|rule| rule.channel == channel);
        assert!(rules.any(|rule| kinds.contains(&rule.kind())), "{channel}");
    }
}

#[test]
fn what_the_user_changed_is_all_that_is_saved() {
    let mut rules = DefaultRules::default();
    let saved = |rules: &DefaultRules| {
        let text = deck_core::toml::to_string(rules).unwrap();
        assert_eq!(
            &deck_core::toml::from_str::<DefaultRules>(&text).unwrap(),
            rules
        );
        text
    };
    assert_eq!(saved(&rules), "");
    let steam = default_rule("game.steam").unwrap();
    let firefox = default_rule("browser.firefox").unwrap();
    assert!(!rules.are_on() && !rules.is_on(steam));
    assert!(rules.active().is_empty());

    rules.enabled = Some(true);
    assert!(rules.is_on(steam));
    assert_eq!(rules.active().len(), default_rules().count());
    rules.switch([steam], false);
    assert!(!rules.is_on(steam) && rules.is_on(firefox));
    // One of a version that comes after this one stays off.
    rules.off.insert("game.later".into());
    rules.switch([steam], true);
    assert_eq!(rules.off, ["game.later".to_owned()].into());

    let music = DeviceRef::Channel("music".into());
    rules.send_to(steam, music.clone());
    assert_eq!(rules.target_of(steam), music);
    let text = saved(&rules);
    assert!(text.contains(r#""game.steam" = "channel:music""#), "{text}");
    rules.send_to(steam, steam.target());
    assert!(rules.moved.is_empty());

    // While all are off, one that is switched on is the only one.
    rules.enabled = Some(false);
    rules.switch([steam], false);
    assert!(!rules.are_on());
    rules.switch([firefox], true);
    let on: Vec<_> = rules.active().iter().map(|a| &a.rule.id).collect();
    assert_eq!(on, ["browser.firefox"]);
}

#[test]
fn a_rule_of_the_users_can_take_the_place_of_a_default() {
    let target = DeviceRef::Stream;
    for rule in default_rules() {
        let own = rule.as_rule(target.clone());
        assert_eq!((own.kind(), &own.target), (rule.kind(), &target));
        let mut graph = Graph::default();
        let id = add_node(&mut graph, 1, "?", NodeClass::PlaybackStream, &[]);
        let node = graph.nodes.get_mut(&id).unwrap();
        let names = rule.names();
        match (&rule.role, names.programs.first()) {
            (Some(role), _) => node.media_role = role.to_uppercase(),
            (None, Some(program)) => {
                node.app.binary = format!("{program}.exe");
                node.app.name = names.names.first().cloned().unwrap_or_default();
            }
            (None, None) => continue,
        }
        if rule.kind() != RuleKind::Launcher {
            assert!(own.matches(&*node), "{}", rule.id);
        }
        assert!(rule.matches(&*node), "{}", rule.id);
        // Another program that calls itself like that is not taken by the one if not by the other.
        if rule.kind() == RuleKind::App {
            node.app.binary = "something.else".into();
            node.app.name = rule.title.clone();
            assert_eq!(own.matches(&*node), rule.matches(&*node), "{}", rule.id);
        }
        node.class = NodeClass::RecordingStream;
        assert!(!rule.matches(&*node), "{}", rule.id);
    }
}

/// Streams with the programs that play them. The devices are 50 for games, 51 for music and so on.
#[derive(Default)]
struct Stage {
    graph: Graph,
    processes: Arc<FakeProcesses>,
    config: RoutingConfig,
}

const DEVICES: [&str; 5] = ["game", "music", "browser", "voice-chat", "system"];

impl Stage {
    fn new() -> Self {
        let mut stage = Self::default();
        stage.config.default_rules.enabled = Some(true);
        stage
    }

    fn play(&mut self, id: u64, name: &str, binary: &str) -> &mut Node {
        let id = add_node(&mut self.graph, id, name, NodeClass::PlaybackStream, &[]);
        let node = self.graph.nodes.get_mut(&id).unwrap();
        node.app.binary = binary.into();
        node
    }

    /// The channel and the rule of a stream.
    fn decide(&self, stream: u64) -> (Option<&'static str>, Option<RuleOwner>) {
        let families: StreamFamilies =
            Families::new(self.processes.clone()).of_streams(&self.graph, 0);
        let rules = self.config.active_rules();
        let defaults = self.config.active_defaults();
        let resolve = |device: &DeviceRef, _| match device {
            DeviceRef::Channel(id) => {
                let mut channels = self.config.channels.iter();
                channels.find(|channel| channel.enabled && channel.id == *id)?;
                let place = DEVICES.iter().position(|known| known == id)?;
                Some(NodeId(50 + place as u64))
            }
            _ => None,
        };
        let decision = decide(&self.graph, &families, &rules, &defaults, 0, resolve);
        let id = NodeId(stream);
        let mut planned = decision.planned.iter().filter(|route| route.stream == id);
        let device = planned.next().map(|r| DEVICES[(r.device.0 - 50) as usize]);
        assert!(planned.next().is_none(), "one way only");
        (device, decision.why.get(&id).copied())
    }
}

fn by(id: &str) -> Option<RuleOwner> {
    Some(RuleOwner::Default(&default_rule(id).unwrap().id))
}

fn channel(id: &str) -> DeviceRef {
    DeviceRef::Channel(id.into())
}

#[cfg(target_os = "linux")]
#[test]
fn applications_go_to_their_channels() {
    let mut stage = Stage::new();
    stage.play(1, "Firefox", "firefox");
    stage.play(2, "WEBRTC VoiceEngine", "Discord");
    stage.play(3, "Chromium", "obsidian");
    stage.play(4, "Celeste", "celeste").media_role = "Game".into();
    // It says that it is a game.
    stage.play(5, "Mumble", "mumble").media_role = "game".into();
    // From a Flatpak, with nothing but its id.
    stage.play(6, "", "").app.app_id = Some("com.spotify.Client".into());
    stage.play(7, "Alarm", "alarm");
    stage.play(8, "Tune", "tune").media_role = "Music".into();
    // It says that of every sound.
    stage.play(9, "pw-play", "pw-cat").media_role = "Music".into();
    for (stream, device, rule) in [
        (1, "browser", "browser.firefox"),
        (2, "voice-chat", "voice.discord"),
        (4, "game", "game.role"),
        (5, "voice-chat", "voice.mumble"),
        (6, "music", "music.spotify"),
        (8, "music", "music.role"),
    ] {
        assert_eq!(stage.decide(stream), (Some(device), by(rule)), "{stream}");
    }
    // "Chromium" is what many programs call themselves.
    assert_eq!(stage.decide(3), (None, None));
    assert_eq!(stage.decide(7), (None, None));
    assert_eq!(stage.decide(9), (None, None));
    assert!(is_browser(&stage.graph.nodes[&NodeId(1)]));
    assert!(!is_browser(&stage.graph.nodes[&NodeId(3)]));

    // Without its channel it does nothing, and the next one counts.
    for channel in &mut stage.config.channels {
        channel.enabled = channel.id != "voice-chat";
    }
    assert_eq!(stage.decide(2), (None, None));
    assert_eq!(stage.decide(5), (Some("game"), by("game.role")));
    stage.config.default_rules.enabled = None;
    assert_eq!(stage.decide(1), (None, None));
    stage.config.default_rules.enabled = Some(true);
    stage.config.enabled = false;
    assert_eq!(stage.decide(1), (None, None));
}

#[test]
fn a_launcher_takes_what_it_starts_and_its_own_sound() {
    let mut stage = Stage::new();
    let processes = stage.processes.clone();
    let steam = if cfg!(target_os = "macos") {
        "steam_osx"
    } else {
        "steam"
    };
    processes.start(10, 1, 100, steam, &["/opt/steam"]);
    processes.start(11, 10, 110, "helper", &["/opt/helper"]);
    processes.start(20, 10, 200, "peak", &["/opt/peak"]);
    processes.start(30, 10, 300, "Discord", &["/opt/Discord"]);
    processes.start(40, 10, 400, "prismlauncher", &["/opt/prismlauncher"]);
    processes.start(41, 40, 410, "java", &["/opt/java"]);
    for (id, name, process) in [
        (1, "Steam", 10),
        (2, "Helper", 11),
        (3, "PEAK", 20),
        (4, "Discord", 30),
        (5, "Minecraft", 41),
    ] {
        // On Windows, "Minecraft" is the program of another launcher.
        let binary = if id == 5 { "java" } else { name };
        stage.play(id, name, binary).app.process_id = Some(process);
    }
    let game = |rule| (Some("game"), by(rule));
    for stream in [1, 2, 3] {
        assert_eq!(stage.decide(stream), game("game.steam"), "{stream}");
    }
    // An application comes before the launcher that has started it.
    if !cfg!(target_os = "macos") {
        assert_eq!(stage.decide(4), (Some("voice-chat"), by("voice.discord")));
    }
    // The nearest launcher, wherever it is in the list.
    assert_eq!(stage.decide(5), game("game.prism"));
    let prism = default_rule("game.prism").unwrap();
    stage.config.default_rules.send_to(prism, channel("music"));
    assert_eq!(stage.decide(5), (Some("music"), by("game.prism")));
    // To the system's default means that it is left alone.
    let default = DeviceRef::Default;
    stage.config.default_rules.send_to(prism, default);
    assert_eq!(stage.decide(5), (None, by("game.prism")));
    stage.config.default_rules.switch([prism], false);
    assert_eq!(stage.decide(5), game("game.steam"));
}

#[cfg(target_os = "linux")]
#[test]
fn rules_of_the_user_come_first_but_for_those_for_everything() {
    let mut stage = Stage::new();
    stage.play(1, "Spotify", "spotify").media_role = "Music".into();
    stage.play(2, "Alarm", "alarm");
    let user = |index| Some(RuleOwner::User(index));
    let spotify = RoutingRule::playback("Spotify", channel("system"));
    let every = RoutingRule::playback("*", channel("game"));
    stage.config.rules = vec![every.clone(), spotify.clone()];
    // The default stands before the first of these two.
    assert_eq!(stage.decide(1), (Some("music"), by("music.spotify")));
    assert_eq!(stage.decide(2), (Some("game"), user(0)));
    stage.config.rules = vec![spotify.clone(), every.clone()];
    assert_eq!(stage.decide(1), (Some("system"), user(0)));
    // "Leave everything alone" does not hide them either.
    stage.config.rules = vec![RoutingRule::playback("*", DeviceRef::Default)];
    assert_eq!(stage.decide(1), (Some("music"), by("music.spotify")));
    assert_eq!(stage.decide(2), (None, user(0)));

    // One that does nothing is no place for them: off, for a device that is not there, or a copy.
    let off = RoutingRule {
        enabled: false,
        ..every.clone()
    };
    let gone = RoutingRule::playback("*", channel("gone"));
    let copy = RoutingRule::playback("*", DeviceRef::Microphone).copying();
    stage.config.rules = vec![off, gone, copy, spotify];
    assert_eq!(stage.decide(1), (Some("system"), user(3)));
    // "Spotify: leave it alone".
    stage.config.rules = vec![RoutingRule::playback("Spotify", DeviceRef::Default)];
    assert_eq!(stage.decide(1), (None, user(0)));
    // The rule of the user that has no device does not stop them.
    stage.config.rules = vec![RoutingRule::playback("Spotify", channel("gone"))];
    assert_eq!(stage.decide(1), (Some("music"), by("music.spotify")));
}
