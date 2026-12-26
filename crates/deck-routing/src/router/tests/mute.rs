//! A mute that silences the voice and not the sounds, with an audio server in memory.

use super::*;
use crate::route::{AppRef, AudioRoute, RouteDestination, RouteDevice, RouteSource};

const OURS: &str = "test.microphone";

/// A microphone that a test can mute like the desktop does, and the router over it.
struct Test {
    fake: Arc<Fake>,
    router: Router,
}

impl Test {
    fn new(config: RoutingConfig) -> Self {
        Self::with(true, config)
    }

    /// `can_pass` says whether the audio system can let sound through a muted device.
    fn with(can_pass: bool, config: RoutingConfig) -> Self {
        let fake = Fake::with(Capabilities {
            sounds_through_mute: can_pass,
            ..Fake::new().capabilities.clone()
        });
        let router = start(&fake, config);
        assert_eq!(router.reconcile(), []);
        let microphone = router.system_microphone();
        assert_eq!(microphone.inherited.unwrap().name, "mic");
        Self { fake, router }
    }

    fn id(&self, name: &str) -> NodeId {
        self.fake.live.get().node_by_name(name).unwrap().id
    }

    fn mute(&self, name: &str, muted: bool) {
        self.fake.set_mute(self.id(name), muted).unwrap();
    }

    fn is_muted(&self, name: &str) -> bool {
        let graph = self.fake.live.get();
        graph.node_by_name(name).unwrap().volume.unwrap().muted
    }

    fn are_muted(&self, names: &[&str]) -> bool {
        names.iter().all(|name| self.is_muted(name))
    }

    /// The level at which a muted device lets sound through.
    fn passes(&self, name: &str) -> Option<f32> {
        self.fake.passing.lock().get(&self.id(name)).copied()
    }

    fn user(&self) -> (bool, bool) {
        let mute = self.router.microphone_mute();
        (mute.is_muted, mute.blocks_sounds)
    }

    /// Lets the router do all there is to do.
    fn settle(&self) {
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(40));
            assert_eq!(self.router.reconcile(), []);
        }
    }
}

#[test]
fn sounds_pass_a_muted_microphone_once_the_voice_is_out() {
    let test = Test::new(RoutingConfig::default());
    let events = test.router.subscribe();
    assert_eq!(test.user(), (false, false));
    test.fake.set_volume(test.id(OURS), 0.5).unwrap();

    // The key of the desktop switches the default input, and shows what it finds there.
    let key = || MicControl::new(test.fake.as_ref()).toggle().unwrap();
    assert!(key());
    eventually(|| test.are_muted(&[OURS, "mic"]) && test.user() == (true, false));
    test.settle();
    assert_eq!(test.passes(OURS), None, "the voice may still be in the mix");
    test.router.hold_voice(true);
    eventually(|| test.passes(OURS) == Some(0.5));
    assert!(test.are_muted(&[OURS, "mic"]), "the desktop shows the mute");
    test.fake.set_volume(test.id(OURS), 0.8).unwrap();
    eventually(|| test.passes(OURS) == Some(0.8));

    assert!(!key());
    eventually(|| test.user() == (false, false) && !test.is_muted("mic"));
    assert_eq!(test.passes(OURS), None, "before the voice comes back");

    // What was said about the voice counts for one mute only.
    assert!(key());
    eventually(|| test.user() == (true, false));
    test.settle();
    assert_eq!(test.passes(OURS), None);
    test.router.hold_voice(true);
    eventually(|| test.passes(OURS).is_some());
    // The mixer has crashed.
    test.router.hold_voice(false);
    eventually(|| test.passes(OURS).is_none());

    let told = events.try_iter().filter_map(|event| match event {
        RouterEvent::MicrophoneMute(mute) => Some(mute.is_muted),
        _ => None,
    });
    assert_eq!(told.collect::<Vec<_>>(), [true, false, true]);
}

/// The key of Plasma mutes every input, and gives up its mute when one of them is unmuted.
#[test]
fn the_router_never_unmutes_what_the_desktop_has_muted() {
    let test = Test::new(RoutingConfig::default());
    test.fake.add("webcam", NodeClass::Source);
    for names in [[OURS, "mic", "webcam"], ["webcam", "mic", OURS]] {
        for name in names {
            test.mute(name, true);
        }
        test.fake.calls.lock().clear();
        eventually(|| test.user() == (true, false));
        test.router.hold_voice(true);
        eventually(|| test.passes(OURS).is_some());
        test.settle();
        assert_eq!(test.fake.calls("mute"), 1, "only that sounds pass");
        assert!(test.are_muted(&names));
        for name in names {
            test.mute(name, false);
        }
        eventually(|| test.user() == (false, false));
        test.settle();
        assert!(!names.iter().any(|name| test.is_muted(name)));
    }
}

#[test]
fn a_button_on_the_microphone_is_seen_by_the_desktop() {
    let test = Test::new(RoutingConfig::default());
    test.mute("mic", true);
    eventually(|| test.is_muted(OURS) && test.user() == (true, false));
    // Right after it.
    test.mute("mic", false);
    eventually(|| !test.is_muted(OURS) && test.user() == (false, false));

    // One that does not take the mute of the desktop does not make the user heard.
    test.mute(OURS, true);
    eventually(|| test.is_muted("mic"));
    test.mute("mic", false);
    test.settle();
    assert!(test.is_muted(OURS) && !test.is_muted("mic"));
    assert_eq!(test.user(), (true, false));
    // There is no endless exchange either.
    test.fake.calls.lock().clear();
    test.settle();
    assert_eq!(test.fake.calls(""), 0);
    test.mute(OURS, false);
    eventually(|| test.user() == (false, false));
}

#[test]
fn a_mute_silences_everything_if_the_user_wants_that() {
    let old = RoutingConfig {
        sounds_while_muted: false,
        ..RoutingConfig::default()
    };
    let test = Test::new(old.clone());
    test.router.hold_voice(true);
    assert_eq!(test.router.mute_microphone(None), Ok(true));
    eventually(|| test.are_muted(&[OURS, "mic"]) && test.user() == (true, true));
    test.router.hold_voice(true);
    test.settle();
    assert_eq!(test.passes(OURS), None);
    // Changed meanwhile, both ways.
    test.router.set_config(RoutingConfig::default());
    eventually(|| test.passes(OURS).is_some() && test.user() == (true, false));
    test.router.set_config(old);
    eventually(|| test.passes(OURS).is_none() && test.user() == (true, true));
    assert_eq!(test.router.mute_microphone(Some(false)), Ok(false));
    eventually(|| !test.is_muted("mic") && test.user() == (false, false));

    // A switch on the microphone mutes that alone, as ever.
    test.mute("mic", true);
    test.settle();
    assert!(!test.is_muted(OURS));
}

#[test]
fn without_a_way_through_a_mute_only_the_real_microphone_is_muted() {
    let test = Test::with(false, RoutingConfig::default());
    for is_muted in [true, false, true] {
        assert_eq!(test.router.mute_microphone(None), Ok(is_muted));
        eventually(|| test.is_muted("mic") == is_muted && test.user() == (is_muted, false));
        assert!(!test.is_muted(OURS), "sounds go through it");
    }
    // The desktop mutes the device itself. It stays so, and the user is told.
    test.mute(OURS, true);
    eventually(|| test.user() == (true, true));
    test.router.hold_voice(true);
    test.settle();
    assert_eq!(test.fake.calls("sounds through"), 0);
    assert_eq!(test.router.mute_microphone(Some(false)), Ok(false));
    eventually(|| test.user() == (false, false));
    test.settle();
    assert!(!test.is_muted(OURS) && !test.is_muted("mic"));
}

/// The mute of the desktop reaches the microphones that routes have made as well.
#[test]
fn routes_go_on_while_the_user_is_muted() {
    let app = |name: &str| AppRef {
        name: name.into(),
        ..AppRef::default()
    };
    let route = |id: &str, source: RouteSource, name: &str| {
        AudioRoute::new(
            id,
            source,
            RouteDestination::Microphone { name: name.into() },
        )
    };
    let music = RouteSource::App {
        app: app("Music"),
        title: None,
    };
    let webcam = RouteSource::Input {
        device: RouteDevice {
            name: Some("webcam".into()),
            label: String::new(),
        },
    };
    let config = RoutingConfig {
        routes: vec![route("a", music, "Party"), route("b", webcam, "Room")],
        ..RoutingConfig::default()
    };
    let fake = Fake::with(Capabilities {
        sounds_through_mute: true,
        ..Fake::new().capabilities.clone()
    });
    fake.add("webcam", NodeClass::Source);
    let router = start(&fake, config);
    router.reconcile();
    let test = Test { fake, router };
    let (party, room) = ("test.input.party", "test.input.room");
    eventually(|| {
        let graph = test.fake.live.get();
        [party, room]
            .iter()
            .all(|name| graph.node_by_name(name).is_some())
    });
    // One that the user mutes by itself is silent.
    test.mute(party, true);
    test.settle();
    assert_eq!(test.passes(party), None);
    for name in [OURS, room] {
        test.mute(name, true);
    }
    eventually(|| test.user() == (true, false));
    test.router.hold_voice(true);
    eventually(|| test.passes(OURS).is_some() && test.passes(party).is_some());
    assert_eq!(test.passes(room), None, "somebody can be heard in it");
    test.mute("webcam", true);
    eventually(|| test.passes(room).is_some());
    test.mute(OURS, false);
    eventually(|| {
        [OURS, party, room]
            .iter()
            .all(|name| test.passes(name).is_none())
    });
}

/// Longer than an answer to a mute of the router takes.
fn wait_for_answers() {
    std::thread::sleep(Duration::from_millis(2_100));
}

/// A cable is unplugged, a headset connects again, or the session manager makes its devices anew. The
/// device starts unmuted, and nobody has asked for that.
#[test]
fn a_microphone_that_comes_back_does_not_unmute_the_user() {
    for (can_pass, follow) in [(true, true), (true, false), (false, true), (false, false)] {
        let config = RoutingConfig {
            follow_system_microphone: follow,
            ..RoutingConfig::default()
        };
        let test = Test::with(can_pass, config);
        assert_eq!(test.router.mute_microphone(None), Ok(true));
        eventually(|| test.is_muted("mic") && test.user() == (true, false));
        test.settle();
        wait_for_answers();
        let events = test.router.subscribe();
        for stays_away in [true, false] {
            test.fake.change(|g| {
                let id = g.node_by_name("mic").unwrap().id;
                remove_node(g, id);
            });
            if stays_away {
                test.settle();
                assert_eq!(test.user(), (true, false));
            }
            test.fake.add("mic", NodeClass::Source);
            eventually(|| test.is_muted("mic"));
            test.settle();
            assert_eq!(test.is_muted(OURS), can_pass);
            assert_eq!(test.user(), (true, false));
        }
        // The session manager remembers something else, and says so a moment later.
        test.mute("mic", false);
        test.settle();
        assert_eq!(test.user(), (true, false));
        let is_told = |event| matches!(event, RouterEvent::MicrophoneMute(_));
        assert!(!events.try_iter().any(is_told), "not even for a moment");

        assert_eq!(test.router.mute_microphone(None), Ok(false));
        eventually(|| test.user() == (false, false));
        test.settle();
        assert!(!test.is_muted("mic") && !test.is_muted(OURS));
    }
}

#[test]
fn a_mute_can_be_ended_while_the_microphone_is_away() {
    for can_pass in [true, false] {
        let test = Test::with(can_pass, RoutingConfig::default());
        assert_eq!(test.router.mute_microphone(Some(true)), Ok(true));
        eventually(|| test.is_muted("mic") && test.user() == (true, false));
        test.fake.change(|g| {
            let id = g.node_by_name("mic").unwrap().id;
            remove_node(g, id);
        });
        test.settle();
        match can_pass {
            // By the desktop.
            true => test.mute(OURS, false),
            false => assert_eq!(test.router.mute_microphone(None), Ok(false)),
        }
        eventually(|| test.user() == (false, false));
        test.fake.add("mic", NodeClass::Source);
        test.settle();
        assert!(!test.is_muted("mic") && !test.is_muted(OURS));
        assert_eq!(test.user(), (false, false));
    }
}

/// Where only the real microphone is muted, the mute goes with the user and not with the device.
#[test]
fn a_mute_goes_over_to_another_microphone() {
    let test = Test::with(false, RoutingConfig::default());
    test.fake.add("webcam", NodeClass::Source);
    assert_eq!(test.router.mute_microphone(None), Ok(true));
    eventually(|| test.is_muted("mic") && test.user() == (true, false));
    let events = test.router.subscribe();
    let choose = |name: &str| {
        let backend: &dyn RoutingBackend = test.fake.as_ref();
        backend
            .set_default(Direction::Recording, Some(name))
            .unwrap();
        let inherited = || test.router.system_microphone().inherited;
        eventually(|| inherited().is_some_and(|it| it.name == name && it.is_muted));
    };
    choose("webcam");
    test.settle();
    // It is gone, and another one takes its place.
    test.fake.change(|g| {
        let id = g.node_by_name("webcam").unwrap().id;
        remove_node(g, id);
    });
    test.mute("mic", false);
    eventually(|| test.is_muted("mic"));
    test.settle();
    assert_eq!(test.user(), (true, false));
    assert!(!test.is_muted(OURS), "sounds go through it");
    let is_told = |event| matches!(event, RouterEvent::MicrophoneMute(_));
    assert!(!events.try_iter().any(is_told), "not even for a moment");
    assert_eq!(test.router.mute_microphone(None), Ok(false));
    eventually(|| !test.is_muted("mic") && test.user() == (false, false));
}

/// The application starts, or takes the microphone over again, while the user is muted.
#[test]
fn a_cable_stays_open_when_the_microphone_was_muted_before() {
    let fake = Fake::new();
    let id = fake.live.get().node_by_name("mic").unwrap().id;
    fake.set_mute(id, true).unwrap();
    let router = start(&fake, RoutingConfig::default());
    let test = Test { fake, router };
    test.settle();
    let is_right = || test.is_muted("mic") && !test.is_muted(OURS) && test.user() == (true, false);
    eventually(is_right);
    for takes in [false, true] {
        reconfigure(&test.router, |config| config.system_microphone = takes);
        test.settle();
    }
    eventually(is_right);
    // Without the option a mute is for everything, also when that changes meanwhile.
    reconfigure(&test.router, |config| config.sounds_while_muted = false);
    eventually(|| test.are_muted(&[OURS, "mic"]) && test.user() == (true, true));
    assert_eq!(test.router.mute_microphone(None), Ok(false));
    eventually(|| test.user() == (false, false) && !test.is_muted("mic"));
}

/// The deck's microphone may be muted without being the one of the system.
#[test]
fn the_deck_s_microphone_is_unmuted_by_itself_when_it_stands_for_no_other() {
    for (can_pass, sounds_while_muted) in [(true, true), (true, false), (false, true)] {
        let fake = Fake::with(Capabilities {
            sounds_through_mute: can_pass,
            ..Fake::new().capabilities.clone()
        });
        let config = RoutingConfig {
            system_microphone: false,
            sounds_while_muted,
            ..RoutingConfig::default()
        };
        let router = start(&fake, config);
        let test = Test { fake, router };
        let blocks = !(can_pass && sounds_while_muted);
        test.mute("mic", true);
        test.mute(OURS, true);
        eventually(|| test.user() == (true, blocks));
        test.router.unmute_sounds().unwrap();
        eventually(|| test.user() == (false, false));
        assert!(!test.is_muted(OURS) && test.is_muted("mic"), "nobody asked");

        // To unmute the user, neither may be muted.
        test.mute(OURS, true);
        eventually(|| test.user() == (true, blocks));
        assert_eq!(test.router.mute_microphone(None), Ok(false));
        eventually(|| test.user() == (false, false));
        assert!(!test.is_muted(OURS) && !test.is_muted("mic"));
    }
}

/// Keeps the router busy with the removal of an output, until the sender is used.
fn keep_busy(test: &Test) -> flume::Sender<()> {
    keep_busy_with(test, |channel| channel.name.push('!'))
}

/// A change of the channel "music" that removes its output: at the start of a round if there is to be
/// another one of the same name, and otherwise at the end.
fn keep_busy_with(
    test: &Test,
    change: impl Fn(&mut crate::config::ChannelConfig),
) -> flume::Sender<()> {
    let (go_on, gate) = flume::unbounded();
    *test.fake.gate.lock() = Some(gate);
    let removals = test.fake.calls("remove test.channel.music");
    let mut config = test.router.config();
    let channel = config.channels.iter_mut().find(|c| c.id == "music");
    change(channel.unwrap());
    test.router.set_config(config);
    eventually(|| test.fake.calls("remove test.channel.music") > removals);
    *test.fake.gate.lock() = None;
    go_on
}

/// It takes a while to empty an output. Nobody may be heard for as long, and the pages ask how it stands.
#[test]
fn a_mute_does_not_wait_for_an_output_that_goes() {
    for can_pass in [true, false] {
        let test = Test::with(can_pass, RoutingConfig::default());
        let events = test.router.subscribe();
        let go_on = keep_busy(&test);
        assert_eq!(test.router.mute_microphone(None), Ok(true));
        // The voice of the real one is in routes and other mixes, too, and the mixer is told.
        assert!(test.is_muted("mic"));
        assert_eq!(test.is_muted(OURS), can_pass);
        assert_eq!(test.user(), (true, false));
        let is_told = |event| matches!(event, RouterEvent::MicrophoneMute(m) if m.is_muted);
        assert!(events.try_iter().any(is_told));
        assert!(test.router.inner.state.try_lock().is_none(), "still busy");
        go_on.send(()).unwrap();
        test.router.hold_voice(true);
        test.settle();
        assert_eq!(test.passes(OURS).is_some(), can_pass);
        assert_eq!((test.is_muted("mic"), test.user()), (true, (true, false)));

        // What is known stays so while the next one goes, and whoever is muted last is muted.
        let go_on = keep_busy(&test);
        let microphone = test.router.system_microphone();
        assert!(microphone.inherited.unwrap().is_muted);
        assert_eq!(test.user(), (true, false));
        assert_eq!(test.passes(OURS).is_some(), can_pass, "sounds go on");
        assert!(test.router.inner.state.try_lock().is_none(), "still busy");
        std::thread::scope(|scope| {
            let unmute = scope.spawn(|| test.router.mute_microphone(Some(false)));
            // It has its turn, and waits for the router.
            eventually(|| test.router.inner.muting.try_lock().is_none());
            let mute = scope.spawn(|| test.router.mute_microphone(Some(true)));
            std::thread::sleep(Duration::from_millis(50));
            assert!(test.is_muted("mic"));
            go_on.send(()).unwrap();
            assert_eq!(unmute.join().unwrap(), Ok(false));
            assert_eq!(mute.join().unwrap(), Ok(true));
        });
        test.settle();
        assert!(test.is_muted("mic") && test.user() == (true, false));
        assert_eq!(test.router.mute_microphone(None), Ok(false));
        eventually(|| test.user() == (false, false) && !test.is_muted("mic"));
    }
}

/// The router has not looked at the mute of the application, and the desktop ends that already.
#[test]
fn an_unmute_right_after_a_mute_counts() {
    let test = Test::new(RoutingConfig::default());
    for by_desktop in [true, false] {
        let go_on = keep_busy(&test);
        assert_eq!(test.router.mute_microphone(None), Ok(true));
        assert!(test.are_muted(&[OURS, "mic"]));
        if by_desktop {
            test.mute(OURS, false);
            go_on.send(()).unwrap();
        } else {
            go_on.send(()).unwrap();
            assert_eq!(test.router.mute_microphone(None), Ok(false));
        }
        eventually(|| test.user() == (false, false) && !test.is_muted("mic"));
        test.settle();
        assert!(!test.is_muted(OURS) && !test.is_muted("mic"));
    }
}

/// The names of all devices change. The one that the user has muted goes, and the next one starts unmuted.
#[test]
fn a_mute_while_the_devices_are_made_anew_counts() {
    // By the application while the microphone goes, or while an output does, or by the desktop then.
    for (at, by_desktop) in [
        ("remove test.microphone", false),
        ("remove test.channel.music", false),
        ("remove test.channel.music", true),
    ] {
        let test = Test::new(RoutingConfig::default());
        let old = test.id(OURS);
        let (go_on, gate) = flume::unbounded();
        *test.fake.gate.lock() = Some(gate);
        test.fake.calls.lock().clear();
        let mut config = test.router.config();
        config.device_prefix.push('!');
        test.router.set_config(config);
        for step in 1.. {
            eventually(|| test.fake.calls("remove") == step);
            if test.fake.calls(at) > 0 {
                break;
            }
            // On to the next one.
            go_on.send(()).unwrap();
        }
        *test.fake.gate.lock() = None;
        let events = test.router.subscribe();
        if by_desktop {
            // The system has gone over to that one.
            assert!(test.fake.live.get().node(old).is_none());
            test.mute("mic", true);
        } else {
            assert_eq!(test.router.mute_microphone(Some(true)), Ok(true));
            assert!(test.is_muted("mic") && test.user().0, "at once");
        }
        go_on.send(()).unwrap();
        let ours = || test.fake.live.get().node_by_name(OURS).map(|node| node.id);
        eventually(|| ours().is_some_and(|ours| ours != old) && test.is_muted(OURS));
        test.settle();
        assert!(test.are_muted(&[OURS, "mic"]));
        assert_eq!(test.user(), (true, false));
        let is_ended = |event| matches!(event, RouterEvent::MicrophoneMute(m) if !m.is_muted);
        assert!(!events.try_iter().any(is_ended), "not even for a moment");
        assert_eq!(test.router.mute_microphone(None), Ok(false));
        eventually(|| test.user() == (false, false) && !test.is_muted("mic"));
    }
}

/// Outputs that stay for a while are neither microphones nor muted, and come back as they were.
#[test]
fn copies_that_stay_for_a_while_have_no_part_in_a_mute() {
    let test = Test::new(RoutingConfig::default());
    let player = test.fake.add("Player", NodeClass::PlaybackStream);
    test.fake.change(|g| {
        g.nodes.get_mut(&player).unwrap().app.name = "Player".into();
    });
    let copy = |is_wanted: bool| {
        let errors = reconfigure(&test.router, |config| {
            config.desktop_device = is_wanted;
            config.app_devices = Vec::from_iter(is_wanted.then(|| "Player".into()));
        });
        assert_eq!(errors, []);
    };
    copy(true);
    let copies = [DeckDevice::Desktop, DeckDevice::App("Player".into())];
    let nodes = copies.clone().map(|copy| test.router.devices()[&copy].node);
    let names = nodes.map(|id| test.fake.live.get().nodes[&id].name.clone());
    copy(false);
    test.mute(OURS, true);
    test.fake.calls.lock().clear();
    eventually(|| test.is_muted("mic") && test.user() == (true, false));
    test.router.hold_voice(true);
    eventually(|| test.passes(OURS).is_some());

    // Back from there while the user is muted.
    copy(true);
    assert_eq!(copies.map(|copy| test.router.devices()[&copy].node), nodes);
    assert!(test.passes(OURS).is_some());
    // Without a microphone, none of them is taken for one.
    copy(false);
    test.fake.change(|g| {
        let id = g.node_by_name("mic").unwrap().id;
        remove_node(g, id);
    });
    assert_eq!(test.router.reconcile(), []);
    let inherited = test.router.system_microphone().inherited.unwrap();
    assert_eq!(
        (inherited.name.as_str(), inherited.is_present),
        ("mic", false)
    );
    test.fake.add("mic", NodeClass::Source);
    eventually(|| test.is_muted("mic"));
    let mutes = |id: &NodeId| {
        let asked = [format!("mute {id} "), format!("through mute {id} ")];
        asked.iter().any(|call| test.fake.calls(call) > 0)
    };
    assert!(!nodes.iter().any(mutes));

    // They go while the user is muted, and that changes nothing about it.
    let is_gone = |name: &String| test.fake.live.get().node_by_name(name).is_none();
    eventually(|| names.iter().all(is_gone));
    test.settle();
    assert_eq!(*test.fake.paused.lock(), [""; 0]);
    assert!(test.are_muted(&[OURS, "mic"]) && test.passes(OURS).is_some());
    assert_eq!(test.user(), (true, false));
}

/// The one that lets sound through could not be removed. What it does with a mute is known all the time.
#[test]
fn a_microphone_that_comes_back_into_use_follows_the_mute() {
    let test = Test::new(RoutingConfig::default());
    let ours = test.id(OURS);
    let passes = || test.fake.passing.lock().contains_key(&ours);
    for is_unmuted_meanwhile in [false, true] {
        test.mute(OURS, true);
        eventually(|| test.user() == (true, false));
        test.router.hold_voice(true);
        eventually(passes);
        *test.fake.refused_removals.lock() = 1;
        let mut config = test.router.config();
        config.microphone_device = false;
        test.router.set_config(config);
        eventually(|| !test.router.devices().contains_key(&DeckDevice::Microphone));
        eventually(|| !passes());
        assert!(test.is_muted("mic"), "it is the default now");
        if is_unmuted_meanwhile {
            test.mute(OURS, false);
        }
        assert_eq!(
            reconfigure(&test.router, |c| c.microphone_device = true),
            []
        );
        assert_eq!(test.id(OURS), ours, "the same one");
        eventually(|| test.are_muted(&[OURS, "mic"]) && test.user() == (true, false));
        test.router.hold_voice(true);
        eventually(passes);
        // The takeover is complete, and the mute carried over.
        test.settle();
        assert_eq!(test.router.mute_microphone(None), Ok(false));
        eventually(|| test.user() == (false, false) && !test.is_muted("mic"));
        test.settle();
        assert!(!passes());
    }
}

/// The system goes back to the real microphone, which is as the user wants it, however little time there
/// is and whatever the router was busy with.
#[test]
fn the_end_leaves_the_user_as_muted_as_before() {
    let hour = Duration::from_secs(3600);
    for (can_pass, is_muted, has_time) in [
        (true, true, true),
        (true, true, false),
        (true, false, true),
        (true, false, false),
        (false, true, true),
        (false, true, false),
        (false, false, false),
    ] {
        let what = format!("{can_pass} {is_muted} {has_time}");
        let test = Test::with(can_pass, RoutingConfig::default());
        reconfigure(&test.router, |c| c.desktop_device = true);
        reconfigure(&test.router, |c| c.desktop_device = false);
        if is_muted {
            assert_eq!(test.router.mute_microphone(None), Ok(true));
            eventually(|| test.is_muted("mic") && test.user() == (true, false));
            test.router.hold_voice(true);
            test.settle();
        }
        test.fake.calls.lock().clear();
        let now = Instant::now();
        let time = if has_time { hour } else { Duration::ZERO };
        let errors = test.router.inner.teardown(now + time, now + time * 2);
        assert_eq!(errors, [], "{what}");
        let graph = test.fake.live.get();
        assert_eq!(graph.defaults.source.as_deref(), Some("mic"), "{what}");
        assert!(graph.node_by_name(OURS).is_none(), "{what}");
        assert_eq!(test.is_muted("mic"), is_muted, "{what}");
        assert_eq!(test.fake.calls("mute"), 0, "it was so before: {what}");
    }
}

/// The desktop changes the mute, and the deck ends or loses its microphone before it has looked at that.
#[test]
fn a_mute_right_before_the_end_counts() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum End {
        Shutdown,
        Disabled,
        NotTheDefault,
        OtherDefault,
    }
    use End::{Disabled, NotTheDefault, OtherDefault, Shutdown};
    for end in [Shutdown, Disabled, NotTheDefault, OtherDefault] {
        for (is_muted, is_round_over) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            let test = Test::new(RoutingConfig::default());
            if !is_muted {
                test.mute(OURS, true);
                eventually(|| test.is_muted("mic"));
                test.settle();
            }
            // Then nothing is looked at before the end is.
            let go_on = match is_round_over {
                true => keep_busy_with(&test, |channel| channel.enabled = false),
                false => keep_busy(&test),
            };
            test.fake.calls.lock().clear();
            test.mute(OURS, is_muted);
            assert_eq!(test.is_muted("mic"), !is_muted, "not yet");
            let Test { fake, router } = test;
            if end == Shutdown {
                // The worker stops with what it is doing.
                router.inner.stop.store(true, Ordering::Release);
                go_on.send(()).unwrap();
                assert_eq!(router.shutdown_within(Duration::from_millis(1)), []);
            } else {
                let mut config = router.config();
                match end {
                    NotTheDefault => config.system_microphone = false,
                    OtherDefault => config.default_source = Some(DeviceRef::Device("mic".into())),
                    _ => config.enabled = false,
                }
                router.set_config(config);
                go_on.send(()).unwrap();
                let is_default = || fake.live.get().defaults.source.as_deref() == Some("mic");
                eventually(|| is_default() && router.reconcile().is_empty());
            }
            let graph = fake.live.get();
            let stays = matches!(end, NotTheDefault | OtherDefault);
            assert_eq!(graph.node_by_name(OURS).is_some(), stays, "{end:?}");
            assert_eq!(graph.defaults.source.as_deref(), Some("mic"));
            let microphone = graph.node_by_name("mic").unwrap();
            let muted = microphone.volume.unwrap().muted;
            assert_eq!(muted, is_muted, "{end:?} {is_muted}");
            if end == Shutdown && is_muted {
                let calls = fake.calls.lock();
                let at = |what: &str| calls.iter().rposition(|call| call.starts_with(what));
                let first = at(&format!("mute {} true", microphone.id));
                assert!(first.is_some() && first < at("default Recording"));
            }
        }
    }
}
