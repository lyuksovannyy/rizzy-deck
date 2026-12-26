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
