//! The deck's microphone as the default input.

use super::*;

const OURS: &str = "test.microphone";

struct Session {
    fake: Arc<Fake>,
    dir: tempfile::TempDir,
}

impl Session {
    fn new() -> Self {
        let fake = Fake::new();
        for (name, priority) in [("mic", 100), ("webcam", 50)] {
            if name != "mic" {
                fake.add(name, NodeClass::Source);
            }
            fake.change(|g| node(g, name).priority = priority);
        }
        let dir = tempfile::tempdir().unwrap();
        Self { fake, dir }
    }

    fn options(&self) -> RouterOptions {
        RouterOptions {
            state_file: Some(self.file()),
            ..options()
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("defaults.json")
    }

    fn start(&self) -> Router {
        self.start_with(RoutingConfig::default())
    }

    fn start_with(&self, config: RoutingConfig) -> Router {
        let router = Router::start(self.fake.clone(), config, self.options()).unwrap();
        assert_eq!(router.reconcile(), []);
        router
    }

    fn default(&self) -> String {
        self.fake.live.get().defaults.source.clone().unwrap()
    }

    fn configured(&self) -> Option<String> {
        self.fake.live.get().configured_defaults.source.clone()
    }

    /// Somebody else chooses a default input.
    fn choose(&self, name: &str) {
        self.fake
            .set_default(Direction::Recording, Some(name))
            .unwrap();
    }

    fn unplug(&self, name: &str) {
        self.fake.change(|g| {
            let id = node(g, name).id;
            remove_node(g, id);
        });
    }
}

fn node<'a>(graph: &'a mut Graph, name: &str) -> &'a mut Node {
    let mut nodes = graph.nodes.values_mut();
    nodes.find(|n| n.name == name).unwrap()
}

fn inherited(router: &Router) -> String {
    let microphone = router.system_microphone().inherited;
    microphone.map(|m| m.name).unwrap_or_default()
}

fn is_active(router: &Router) -> bool {
    router.system_microphone().state == MicrophoneState::Active
}

fn why(router: &Router) -> String {
    match router.system_microphone().state {
        MicrophoneState::Failed(why) => why,
        state => format!("{state:?}"),
    }
}

#[test]
fn it_becomes_the_default_and_gives_it_back() {
    // The user has chosen the webcam, or nothing at all.
    for chosen in [Some("webcam"), None] {
        let session = Session::new();
        if let Some(chosen) = chosen {
            session.choose(chosen);
        }
        let router = session.start();
        assert_eq!(session.default(), OURS);
        assert!(is_active(&router));
        assert_eq!(inherited(&router), chosen.unwrap_or("mic"));
        let file = std::fs::read_to_string(session.file()).unwrap();
        assert!(file.contains(OURS), "{file}");

        // An application that records from the default hears the deck.
        let call = session.fake.add("Call", NodeClass::RecordingStream);
        assert_eq!(session.fake.device_of(call), [OURS]);

        assert_eq!(router.shutdown(), []);
        assert_eq!(session.configured().as_deref(), chosen);
        assert_eq!(session.default(), chosen.unwrap_or("mic"));
        assert!(!session.file().exists());
    }
}

type Change = fn(&mut RoutingConfig);

/// Each way in which the deck's microphone stops being there or being wanted.
#[test]
fn every_way_out_gives_it_back() {
    let ways: [(&str, Change); 5] = [
        ("the option", |c| c.system_microphone = false),
        ("the mixer or the routing", |c| c.enabled = false),
        ("the microphone", |c| c.microphone_device = false),
        ("another default", |c| {
            c.default_source = Some(DeviceRef::Device("webcam".into()));
        }),
        ("a cable that is not there", |c| {
            c.microphone_source = Some("nothing".into());
        }),
    ];
    for (way, change) in ways {
        let session = Session::new();
        session.choose("mic");
        let router = session.start();
        assert_eq!(session.default(), OURS);
        reconfigure(&router, change);
        let expected = match way {
            "another default" => "webcam",
            _ => "mic",
        };
        assert_eq!(session.default(), expected, "{way}");
        assert_eq!(inherited(&router), "", "{way}");
        // And on again.
        router.set_config(RoutingConfig::default());
        router.reconcile();
        assert_eq!(session.default(), OURS, "{way}");
        assert_eq!(inherited(&router), "mic", "{way}");
        drop(router);
        assert_eq!(session.default(), "mic", "{way}");
    }
    // Also with the older option that leaves the other defaults changed.
    let session = Session::new();
    session.choose("webcam");
    let router = session.start_with(RoutingConfig {
        restore_defaults: false,
        ..RoutingConfig::default()
    });
    drop(router);
    assert_eq!(session.default(), "webcam");
}

#[test]
fn without_the_virtual_device_nothing_changes() {
    let session = Session::new();
    let refused = RoutingError::unsupported("devices", "install a cable");
    session.fake.failures.lock().extend(vec![refused; 8]);
    let router = Router::start(
        session.fake.clone(),
        RoutingConfig::default(),
        session.options(),
    );
    let router = router.unwrap();
    router.reconcile();
    assert_eq!(session.default(), "mic");
    assert_eq!(session.fake.calls("default Recording"), 0);
    assert!(why(&router).contains("install a cable"), "{}", why(&router));
}

#[test]
fn another_microphone_that_the_user_chooses_is_inherited() {
    let session = Session::new();
    let router = session.start();
    let events = router.subscribe();
    session.choose("webcam");
    router.reconcile();
    assert_eq!(session.default(), "webcam", "not at once");
    eventually(|| session.default() == OURS);
    eventually(|| inherited(&router) == "webcam");
    let told = |e: RouterEvent| {
        matches!(e, RouterEvent::SystemMicrophone(m)
            if m.inherited.as_ref().is_some_and(|m| m.name == "webcam"))
    };
    eventually(|| events.try_iter().any(told));
    // It is what the user wants afterwards, too.
    drop(router);
    assert_eq!(session.configured().as_deref(), Some("webcam"));
}

#[test]
fn a_change_that_is_taken_back_at_once_is_none() {
    let session = Session::new();
    let router = session.start();
    session.choose("webcam");
    router.reconcile();
    session.choose(OURS);
    router.reconcile();
    std::thread::sleep(Duration::from_millis(150));
    router.reconcile();
    assert_eq!(inherited(&router), "mic");
    assert_eq!(session.default(), OURS);
}

#[test]
fn it_need_not_follow() {
    let session = Session::new();
    let router = session.start_with(RoutingConfig {
        follow_system_microphone: false,
        ..RoutingConfig::default()
    });
    session.choose("webcam");
    eventually(|| session.default() == OURS && session.fake.calls("Some(\"test.mic") == 2);
    router.reconcile();
    assert_eq!(inherited(&router), "mic");
    // Unplugged, it is waited for.
    session.unplug("mic");
    router.reconcile();
    let microphone = router.system_microphone().inherited.unwrap();
    assert_eq!((&*microphone.name, microphone.is_present), ("mic", false));
    // What the user chose in the system is what the system gets back.
    drop(router);
    assert_eq!(session.configured().as_deref(), Some("webcam"));

    // The next run keeps it as well, if it is told, also before it is plugged in.
    let fixed = |session: &Session| {
        let router = session.start_with(RoutingConfig {
            follow_system_microphone: false,
            fixed_microphone: Some("mic".into()),
            ..RoutingConfig::default()
        });
        let microphone = router.system_microphone().inherited.unwrap();
        (microphone.name, microphone.is_present)
    };
    assert_eq!(fixed(&session), ("mic".into(), false));
    session.fake.add("mic", NodeClass::Source);
    assert_eq!(fixed(&session), ("mic".into(), true));
}

#[test]
fn a_better_microphone_that_is_plugged_in_is_used_unless_one_was_chosen() {
    for chosen in [None, Some("mic")] {
        let session = Session::new();
        if let Some(chosen) = chosen {
            session.choose(chosen);
        }
        let router = session.start();
        router.reconcile();
        session.fake.add("headset", NodeClass::Source);
        session.fake.change(|g| node(g, "headset").priority = 200);
        // The worker may have seen it before it had its priority, which a real one always has.
        session.unplug("headset");
        router.reconcile();
        let id = NodeId(500);
        session.fake.change(|g| {
            add_node(g, id.0, "headset", NodeClass::Source, &["FL", "FR"]);
            node(g, "headset").priority = 200;
        });
        router.reconcile();
        let expected = if chosen.is_none() { "headset" } else { "mic" };
        assert_eq!(inherited(&router), expected);
        assert_eq!(session.default(), OURS);
        // Without it the other one has to do.
        session.unplug(expected);
        router.reconcile();
        let left = router.system_microphone().inherited.unwrap();
        assert!(left.is_present && left.name != expected);
    }
}

#[test]
fn it_gives_in_to_a_program_that_insists() {
    let session = Session::new();
    let router = session.start();
    let events = router.subscribe();
    let mut rounds = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    while why(&router) == "Active" || why(&router) == "Waiting" {
        assert!(Instant::now() < deadline, "it goes on for ever");
        if session.default() == OURS {
            session.choose("webcam");
            rounds += 1;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(rounds <= 5, "{rounds}");
    assert!(why(&router).contains("another program keeps making webcam the default"));
    let calls = session.fake.calls("default Recording");
    std::thread::sleep(Duration::from_millis(300));
    router.reconcile();
    assert_eq!(session.fake.calls("default Recording"), calls, "peace");
    assert_eq!(session.default(), "webcam");
    let is_told = |e: RouterEvent| matches!(e, RouterEvent::Failed { action, .. } if action.contains("system microphone"));
    assert!(events.try_iter().any(is_told));
    // Another change of the settings does not start it again, but the switch does.
    reconfigure(&router, |c| c.stream_device = false);
    assert_eq!(session.default(), "webcam");
    assert!(why(&router).contains("another program"));
    reconfigure(&router, |c| c.system_microphone = false);
    assert_eq!(reconfigure(&router, |c| c.system_microphone = true), []);
    assert_eq!(session.default(), OURS);
    assert_eq!(inherited(&router), "webcam");
}

#[test]
fn a_run_that_was_killed_is_repaired() {
    let session = Session::new();
    session.choose("webcam");
    let router = session.start();
    let noted = std::fs::read(session.file()).unwrap();
    drop(router);
    let killed = || {
        std::fs::write(session.file(), &noted).unwrap();
        session.choose(OURS);
    };
    // The next one inherits the right one, and gives it back at its end.
    killed();
    let router = session.start();
    assert_eq!(session.default(), OURS);
    assert_eq!(inherited(&router), "webcam");
    drop(router);
    assert_eq!(session.default(), "webcam");
    // Also if the option or the mixer is off now.
    killed();
    let router = session.start_with(RoutingConfig {
        enabled: false,
        ..RoutingConfig::default()
    });
    assert_eq!(session.default(), "webcam");
    assert!(!session.file().exists());
    drop(router);
    // The user has chosen another one since.
    killed();
    session.choose("mic");
    drop(session.start_with(RoutingConfig {
        system_microphone: false,
        ..RoutingConfig::default()
    }));
    assert_eq!(session.default(), "mic");
    // The file is damaged: it is kept, and the default does not stay with a device that is gone.
    killed();
    std::fs::write(session.file(), "{").unwrap();
    let router = session.start();
    assert_eq!(inherited(&router), "mic", "the best one there is");
    drop(router);
    assert_eq!(session.configured(), None);
    let kept = std::fs::read_dir(session.dir.path()).unwrap();
    assert_eq!(kept.count(), 1);
}

#[test]
fn what_the_user_changed_on_purpose_stays() {
    let session = Session::new();
    session.choose("mic");
    let router = session.start();
    // Too short before the end for the router to follow.
    session.choose("webcam");
    drop(router);
    assert_eq!(session.configured().as_deref(), Some("webcam"));
}

/// Windows and macOS always have a chosen device, and refuse one that is gone.
#[test]
fn a_microphone_that_has_gone_is_not_restored() {
    let session = Session::new();
    session.choose("webcam");
    let router = session.start();
    session.unplug("webcam");
    router.reconcile();
    assert_eq!(inherited(&router), "mic");
    *session.fake.is_strict.lock() = true;
    assert_eq!(router.shutdown(), []);
    assert_eq!(session.default(), "mic");
    session
        .fake
        .set_default(Direction::Recording, None)
        .unwrap_err();
}

#[test]
fn a_muted_microphone_stays_muted_at_the_end() {
    let session = Session::new();
    let router = session.start();
    let muted = |name: &str| {
        let graph = session.fake.live.get();
        graph.node_by_name(name).unwrap().volume.unwrap().muted
    };
    let ours = session.fake.live.get().node_by_name(OURS).unwrap().id;
    session.fake.set_mute(ours, true).unwrap();
    drop(router);
    assert!(muted("mic") && !muted("webcam"));
}

#[test]
fn calls_have_a_microphone_of_their_own_on_windows() {
    let session = Session::new();
    session.choose("mic");
    let calls = || session.fake.call_microphone.lock().clone();
    *session.fake.call_microphone.lock() = Some("webcam".into());
    let router = session.start();
    assert_eq!(calls().as_deref(), Some(OURS));
    assert_eq!(inherited(&router), "mic");
    drop(router);
    assert_eq!(calls().as_deref(), Some("webcam"));
    assert_eq!(session.default(), "mic");
}

#[test]
fn a_cable_that_was_the_default_before_stays_so() {
    let fake = Fake::with(Capabilities {
        set_defaults: true,
        ..Capabilities::none()
    });
    fake.add("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink);
    let cable = "CABLE Output (VB-Audio Virtual Cable)";
    fake.add(cable, NodeClass::Source);
    let mut config = RoutingConfig {
        stream_device: false,
        ..RoutingConfig::default()
    };
    config.channels.clear();
    let source = || fake.live.get().defaults.source.clone().unwrap();
    // Taken and given back like a device of the deck.
    let router = start(&fake, config.clone());
    assert_eq!((source().as_str(), &*inherited(&router)), (cable, "mic"));
    drop(router);
    assert_eq!(source(), "mic");
    // Chosen by the user.
    fake.set_default(Direction::Recording, Some(cable)).unwrap();
    let router = start(&fake, config);
    assert_eq!(inherited(&router), "mic");
    assert!(is_active(&router));
    drop(router);
    assert_eq!(source(), cable);
}

#[test]
fn applications_with_a_microphone_of_their_own_are_listed_and_moved_on_request() {
    let session = Session::new();
    let fake = &session.fake;
    let webcam = fake.live.get().node_by_name("webcam").unwrap().id;
    let pinned = fake.add("Pinned", NodeClass::RecordingStream);
    fake.move_stream(pinned, Some(webcam)).unwrap();
    let router = session.start();
    let follower = fake.add("Follower", NodeClass::RecordingStream);
    let meter = fake.add("Meter", NodeClass::RecordingStream);
    fake.move_stream(meter, Some(webcam)).unwrap();
    fake.change(|g| node(g, "Meter").media_name = "Peak detect".into());
    router.reconcile();
    let listed = |is_moved| {
        vec![DirectRecorder {
            stream: pinned,
            app: "Pinned".into(),
            microphone: "webcam".into(),
            is_moved,
        }]
    };
    assert_eq!(router.system_microphone().direct, listed(false));
    assert_eq!(
        fake.device_of(pinned),
        ["webcam"],
        "not without being asked"
    );

    let ask = |yes| {
        let mut config = router.config();
        config.move_direct_recorders = yes;
        router.set_config(config);
    };
    ask(true);
    eventually(|| fake.device_of(pinned) == [OURS]);
    eventually(|| router.system_microphone().direct == listed(true));
    let calls = fake.calls("move Pinned");
    for _ in 0..3 {
        router.reconcile();
    }
    assert_eq!(fake.calls("move Pinned"), calls, "it stays there");
    assert_eq!(fake.device_of(meter), ["webcam"]);
    assert_eq!(fake.calls("move Follower"), 0);
    let _ = follower;
    ask(false);
    eventually(|| fake.device_of(pinned) == ["webcam"]);
    ask(true);
    eventually(|| fake.device_of(pinned) == [OURS]);
    // A rule that leaves it alone is not what has put it there.
    let alone = crate::rules::RoutingRule::recording("Pinned", DeviceRef::Default);
    reconfigure(&router, |config| config.rules = vec![alone]);
    assert_eq!(fake.device_of(pinned), [OURS]);
    assert!(router.why().is_empty());
    reconfigure(&router, |config| config.move_direct_recorders = false);
    assert_eq!(router.why(), [(pinned, RuleOwner::User(0))].into());
    drop(router);
    assert_eq!(fake.device_of(pinned), ["webcam"], "back at the end");
}

#[test]
fn a_filter_that_records_the_default_does_not_make_an_echo() {
    let session = Session::new();
    let fake = &session.fake;
    let output = fake.add("denoised", NodeClass::Source);
    let input = fake.add("denoiser", NodeClass::RecordingStream);
    fake.change(|g| {
        for name in ["denoised", "denoiser"] {
            node(g, name).link_group = Some("denoise".into());
        }
        node(g, "denoiser").is_filter = true;
    });
    session.choose("denoised");
    let router = Router::start(fake.clone(), RoutingConfig::default(), session.options());
    let router = router.unwrap();
    router.reconcile();
    // It follows the default input, as a new filter does.
    fake.change(|g| {
        if g.defaults.source.as_deref() == Some(OURS) {
            settle(g, input);
        }
    });
    eventually(|| why(&router).contains("records from the system microphone itself"));
    assert_eq!(session.default(), "denoised");
    let _ = output;
}

#[test]
fn a_new_session_manager_or_server_gets_the_default_again() {
    let session = Session::new();
    session.choose("webcam");
    let router = session.start();
    session.fake.change(|g| g.has_session_manager = false);
    router.reconcile();
    session.fake.change(|g| {
        g.has_session_manager = true;
        g.configured_defaults.source = None;
        g.defaults.source = Some("mic".into());
    });
    router.reconcile();
    assert_eq!(session.default(), OURS);
    assert_eq!(inherited(&router), "webcam", "nobody chose another");
    drop(router);
    assert_eq!(session.default(), "webcam");
}

/// Something changes without the router.
fn choose_quietly(fake: &Fake, name: &str) {
    fake.change(|g| {
        g.defaults.source = Some(name.to_owned());
        g.configured_defaults.source = Some(name.to_owned());
        settle_filters(g);
    });
}

fn records(name: &str) -> RoutingConfig {
    RoutingConfig {
        recorded: vec![DeviceRef::Device(name.into())],
        ..RoutingConfig::default()
    }
}

fn has_sound(fake: &Fake) -> bool {
    let graph = fake.live.get();
    let id = |name| graph.node_by_name(name).unwrap().id;
    graph.is_linked(id("test.microphone_feed"), id(OURS))
}

/// The mixer records a noise filter, and that records the default input.
#[test]
fn a_filter_in_the_mixer_does_not_make_an_echo() {
    let session = Session::new();
    let fake = &session.fake;
    session.choose("mic");
    fake.add_filter("denoised", None);
    *fake.recorded.lock() = vec!["denoised".into()];
    let router = Router::start(fake.clone(), records("denoised"), session.options()).unwrap();
    eventually(|| why(&router).contains("denoised records from the system microphone itself"));
    eventually(|| session.default() == "mic");
    assert!(!session.file().exists());
    // Applications that use it by its name have it again.
    eventually(|| has_sound(fake));
    assert_eq!(*fake.echoes.lock(), 0, "nobody has heard one");
    let calls = fake.calls("default Recording");
    router.reconcile();
    std::thread::sleep(Duration::from_millis(200));
    router.reconcile();
    assert_eq!(
        fake.calls("default Recording"),
        calls,
        "it does not try again"
    );

    // With another microphone in the mixer there is none.
    router.set_config(records("webcam"));
    eventually(|| is_active(&router) && session.default() == OURS && has_sound(fake));
    // The filter comes back into the mixer while it records the deck.
    router.set_config(records("denoised"));
    eventually(|| why(&router).contains("denoised records"));
    eventually(|| session.default() == "mic");
    drop(router);
    assert_eq!(session.default(), "mic");
}

/// The way to use a filter: it has a microphone of its own.
#[test]
fn a_filter_with_its_own_microphone_is_used() {
    for in_mixer in [true, false] {
        let session = Session::new();
        let fake = &session.fake;
        fake.add_filter("denoised", Some("mic"));
        *fake.recorded.lock() = vec!["denoised".into()];
        session.choose("denoised");
        let config = match in_mixer {
            true => records("denoised"),
            false => RoutingConfig::default(),
        };
        let router = session.start_with(config);
        // Silent until it is clear that it does not follow the default.
        assert!(!has_sound(fake) && !is_active(&router));
        eventually(|| is_active(&router) && has_sound(fake));
        assert_eq!(inherited(&router), "denoised");
        assert_eq!(*fake.echoes.lock(), 0);
        // Somebody lets it record the deck after all.
        fake.change(|g| {
            let input = node(g, "denoised input");
            input.target = None;
            settle_filters(g);
        });
        eventually(|| why(&router).contains("denoised records"));
        drop(router);
        assert_eq!(*fake.echoes.lock(), 0);
    }
}

/// Not only as the default input: nobody hears an echo through a filter that was told to record the
/// deck's microphone.
#[test]
fn an_echo_without_the_default_is_silent_and_reported() {
    let session = Session::new();
    let fake = &session.fake;
    let router = session.start_with(RoutingConfig {
        system_microphone: false,
        ..records("denoised")
    });
    assert!(has_sound(fake));
    let events = router.subscribe();
    fake.add_filter("denoised", Some(OURS));
    eventually(|| !has_sound(fake));
    let is_told = |e: RouterEvent| matches!(e, RouterEvent::Failed { error, .. } if error.to_string().contains("denoised records"));
    eventually(|| events.try_iter().any(is_told));
    session.unplug("denoised input");
    eventually(|| has_sound(fake));
    assert_eq!(router.reconcile(), []);
}

/// Whatever is plugged in, filtered, recorded and chosen: after nothing that the router does is the
/// deck's microphone heard in what is recorded for it.
#[test]
fn no_system_with_filters_makes_an_echo() {
    let mut seed = 11_u64;
    let mut below = |limit: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % limit
    };
    let (mut active, mut refused) = (0, 0);
    for round in 0..60 {
        let session = Session::new();
        let fake = &session.fake;
        let mut names = vec!["mic".to_owned(), "webcam".to_owned()];
        for index in 0..below(4) {
            let name = format!("filter{index}");
            let from = match below(2) {
                0 => None,
                _ => Some(names[below(names.len())].clone()),
            };
            fake.add_filter(&name, from.as_deref());
            names.push(name);
        }
        choose_quietly(fake, &names[below(names.len())]);
        let mut pick = |names: &[String]| -> Vec<DeviceRef> {
            let count = 1 + below(2);
            let mut one = || match below(3) {
                0 => DeviceRef::Default,
                _ => DeviceRef::Device(names[below(names.len())].clone()),
            };
            (0..count).map(|_| one()).collect()
        };
        let watch = |recorded: &[DeviceRef]| {
            let name = |device: &DeviceRef| match device {
                DeviceRef::Device(name) => Some(name.clone()),
                _ => None,
            };
            *fake.recorded.lock() = recorded.iter().filter_map(name).collect();
        };
        let recorded = pick(&names);
        watch(&recorded);
        let config = RoutingConfig {
            channels: Vec::new(),
            recorded,
            ..RoutingConfig::default()
        };
        let router = Router::start(fake.clone(), config.clone(), session.options()).unwrap();
        let settled = || !matches!(&*why(&router), "Waiting" | "Off");
        eventually(settled);
        match is_active(&router) {
            true => active += 1,
            false => refused += 1,
        }
        assert_eq!(*fake.echoes.lock(), 0, "round {round}");
        // At rest there is none, whoever is to blame.
        let recorded = pick(&names);
        watch(&recorded);
        *fake.echoes.lock() = 0;
        router.set_config(RoutingConfig { recorded, ..config });
        router.reconcile();
        std::thread::sleep(Duration::from_millis(100));
        eventually(settled);
        *fake.echoes.lock() = 0;
        fake.listen();
        assert_eq!(*fake.echoes.lock(), 0, "round {round}, at rest");
        drop(router);
        assert_ne!(session.default(), OURS);
    }
    assert!(active > 10 && refused > 5, "{active} {refused}");
}

/// The headset that the user has chosen is connected after the start.
#[test]
fn the_chosen_microphone_is_inherited_when_it_is_plugged_in() {
    let session = Session::new();
    // The system falls back to another one meanwhile.
    session.fake.change(|g| {
        g.configured_defaults.source = Some("headset".into());
        g.defaults.source = Some("mic".into());
    });
    let follow = |follow_system_microphone| RoutingConfig {
        follow_system_microphone,
        ..RoutingConfig::default()
    };
    let router = session.start();
    assert_eq!(inherited(&router), "mic");
    let headset = session.fake.add("headset", NodeClass::Source);
    eventually(|| inherited(&router) == "headset");
    assert_eq!(session.default(), OURS);
    // It goes and comes, also between two runs.
    for _ in 0..2 {
        session.unplug("headset");
        eventually(|| inherited(&router) == "mic");
        session.fake.add("headset", NodeClass::Source);
        eventually(|| inherited(&router) == "headset");
    }
    let _ = headset;
    drop(router);
    assert_eq!(session.configured().as_deref(), Some("headset"));
    session.unplug("headset");
    session
        .fake
        .change(|g| g.defaults.source = Some("mic".into()));
    let router = session.start_with(follow(false));
    assert_eq!(inherited(&router), "mic");
    session.fake.add("headset", NodeClass::Source);
    router.reconcile();
    assert_eq!(inherited(&router), "mic", "the system is not followed");
    router.set_config(follow(true));
    eventually(|| inherited(&router) == "headset");
}

fn muted(fake: &Fake, name: &str) -> bool {
    let graph = fake.live.get();
    graph.node_by_name(name).unwrap().volume.unwrap().muted
}

/// Where a mute is for the voice alone, see the tests in `mute`.
fn mutes_everything() -> RoutingConfig {
    RoutingConfig {
        sounds_while_muted: false,
        ..RoutingConfig::default()
    }
}

#[test]
fn a_mute_is_carried_over_both_ways() {
    let session = Session::new();
    let fake = &session.fake;
    let toggle = || MicControl::new(fake.as_ref()).toggle().unwrap();
    let both = |is: bool| eventually(|| muted(fake, OURS) == is && muted(fake, "mic") == is);
    let router = session.start_with(mutes_everything());
    router.reconcile();
    assert!(!muted(fake, "mic"));
    // Muted in one run and unmuted in the next.
    assert!(toggle());
    both(true);
    drop(router);
    assert!(muted(fake, "mic"));
    let router = session.start_with(mutes_everything());
    both(true);
    assert!(!toggle());
    both(false);

    // A run that is killed leaves the real one as the user wanted it.
    assert!(toggle());
    both(true);
    assert!(!toggle());
    both(false);

    // One that is muted before the first start, and chosen meanwhile.
    let id = |name: &str| fake.live.get().node_by_name(name).unwrap().id;
    fake.set_mute(id("webcam"), true).unwrap();
    session.choose("webcam");
    eventually(|| inherited(&router) == "webcam" && muted(fake, OURS));
    assert!(!muted(fake, "mic") && muted(fake, "webcam"));
    assert!(!toggle());
    eventually(|| !muted(fake, "webcam"));

    // A switch on the microphone itself mutes only that, and the way back works.
    fake.set_mute(id("webcam"), true).unwrap();
    router.reconcile();
    assert!(!muted(fake, OURS));
    assert!(router.system_microphone().inherited.unwrap().is_muted);
    assert!(toggle());
    router.reconcile();
    assert!(!toggle());
    eventually(|| !muted(fake, "webcam"));
}

/// The deck's microphone is made anew, and is not muted then.
#[test]
fn a_new_device_does_not_unmute_the_user() {
    let session = Session::new();
    let fake = &session.fake;
    let router = session.start_with(mutes_everything());
    router.reconcile();
    MicControl::new(fake.as_ref()).set_muted(true).unwrap();
    eventually(|| muted(fake, "mic"));
    let before = fake.live.get().node_by_name(OURS).unwrap().serial;
    session.unplug(OURS);
    eventually(|| {
        let graph = fake.live.get();
        graph.node_by_name(OURS).is_some_and(|n| n.serial != before)
    });
    eventually(|| muted(fake, OURS));
    assert!(muted(fake, "mic"));
    drop(router);
}

#[test]
fn a_default_that_cannot_be_given_back_is_not_forgotten() {
    // At the end: the next run does it.
    let session = Session::new();
    session.choose("webcam");
    let router = session.start();
    router.reconcile();
    *session.fake.refused_defaults.lock() = 1;
    assert_eq!(router.shutdown().len(), 1);
    assert_eq!(session.configured().as_deref(), Some(OURS));
    assert!(session.file().exists());
    // Which cannot at first either.
    *session.fake.refused_defaults.lock() = 1;
    let off = RoutingConfig {
        system_microphone: false,
        ..RoutingConfig::default()
    };
    let start = |config| Router::start(session.fake.clone(), config, session.options()).unwrap();
    let router = start(off.clone());
    assert_eq!(router.reconcile().len(), 1);
    assert_eq!(session.configured().as_deref(), Some(OURS));
    assert!(session.file().exists());
    // It tries again by itself, a second later.
    eventually(|| session.configured().as_deref() == Some("webcam"));
    eventually(|| !session.file().exists());
    assert_eq!(router.reconcile(), []);

    // The option is switched off.
    router.set_config(RoutingConfig::default());
    eventually(|| session.default() == OURS);
    *session.fake.refused_defaults.lock() = 1;
    router.set_config(off);
    router.reconcile();
    assert!(session.file().exists());
    eventually(|| session.default() == "webcam" && !session.file().exists());

    // At the start, and the deck takes it again: what the user had is still known.
    router.set_config(RoutingConfig::default());
    eventually(|| session.default() == OURS);
    *session.fake.refused_defaults.lock() = 1;
    router.shutdown();
    *session.fake.refused_defaults.lock() = 1;
    let router = start(RoutingConfig::default());
    eventually(|| is_active(&router));
    assert_eq!(inherited(&router), "webcam");
    assert_eq!(router.shutdown(), []);
    assert_eq!(session.configured().as_deref(), Some("webcam"));
}

/// The routes and the default microphone of the system, together.
mod with_routes {
    use super::*;
    use crate::route::{
        AppRef, AudioRoute, DeckSound, MixerEnd, MixerPath, RouteDestination, RouteDevice,
        RouteSource, RouteState,
    };

    fn default_microphone() -> RouteSource {
        RouteSource::Input {
            device: RouteDevice::default(),
        }
    }

    fn voice() -> RouteSource {
        RouteSource::Deck {
            sound: DeckSound::Microphone,
        }
    }

    fn to_microphone(name: &str) -> RouteDestination {
        RouteDestination::Microphone { name: name.into() }
    }

    fn with(routes: Vec<AudioRoute>) -> RoutingConfig {
        RoutingConfig {
            routes,
            ..RoutingConfig::default()
        }
    }

    fn state(router: &Router, id: &str) -> RouteState {
        router.route_statuses().remove(id).unwrap().state
    }

    /// The names of what a node hears.
    fn before(fake: &Fake, node: &str) -> BTreeSet<String> {
        let graph = fake.live.get();
        let links = graph.links.iter();
        let links = links.filter(|link| graph.nodes[&link.input_node].name == node);
        links
            .map(|link| graph.nodes[&link.output_node].name.clone())
            .collect()
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    /// The default input is the deck's own, with everything that the mixer plays into it. Whoever
    /// sends "the default microphone" somewhere means the real one.
    #[test]
    fn the_default_microphone_of_a_route_is_a_real_one() {
        let session = Session::new();
        session.choose("mic");
        let route = AudioRoute::new("1", default_microphone(), to_microphone("Radio"));
        let router = session.start_with(with(vec![route]));
        eventually(|| is_active(&router) && session.default() == OURS);
        eventually(|| before(&session.fake, "test.route.1") == set(&["mic"]));
        assert_eq!(state(&router, "1"), RouteState::Active);
        // It follows the user to another one.
        session.choose("webcam");
        eventually(|| inherited(&router) == "webcam" && session.default() == OURS);
        eventually(|| before(&session.fake, "test.route.1") == set(&["webcam"]));
        router.set_config(RoutingConfig {
            system_microphone: false,
            ..router.config()
        });
        eventually(|| session.default() == "webcam");
        eventually(|| before(&session.fake, "test.route.1") == set(&["webcam"]));
        assert_eq!(router.shutdown(), []);
        let graph = session.fake.live.get();
        assert!(graph.nodes.values().all(|node| node.owner.is_none()));
        assert_eq!(session.default(), "webcam");
    }

    /// An application that hears a route instead of its microphone does not follow the default, and
    /// is none that records from a real microphone.
    #[test]
    fn an_application_with_a_route_stays_on_it() {
        let session = Session::new();
        let fake = &session.fake;
        session.choose("mic");
        fake.add("Game", NodeClass::PlaybackStream);
        let call = fake.add("Call", NodeClass::RecordingStream);
        fake.move_stream(call, fake.live.get().node_by_name("mic").map(|n| n.id))
            .unwrap();
        let source = RouteSource::App {
            app: AppRef {
                name: "Game".into(),
                ..AppRef::default()
            },
            title: None,
        };
        let destination = RouteDestination::App {
            app: AppRef {
                name: "Call".into(),
                ..AppRef::default()
            },
            keep_microphone: false,
        };
        let config = RoutingConfig {
            move_direct_recorders: true,
            ..with(vec![AudioRoute::new("1", source, destination)])
        };
        let router = session.start_with(config);
        eventually(|| is_active(&router) && state(&router, "1") == RouteState::Active);
        std::thread::sleep(2 * crate::router::microphone::FOLLOWING);
        router.reconcile();
        let hears = before(fake, "Call");
        assert!(!hears.contains("mic") && !hears.contains(OURS), "{hears:?}");
        assert_eq!(router.system_microphone().direct, []);
        // Without the route it hears the deck, as the user wants it.
        router.set_config(RoutingConfig {
            routes: Vec::new(),
            ..router.config()
        });
        eventually(|| before(fake, "Call") == set(&[OURS]));
        drop(router);
        eventually(|| before(fake, "Call") == set(&["mic"]));
        assert_eq!(session.default(), "mic");
    }

    /// A route that brings the deck's microphone back into the mixer is refused, and the deck stays
    /// the microphone of the system.
    #[test]
    fn a_circle_of_a_route_does_not_cost_the_default() {
        let session = Session::new();
        let fake = &session.fake;
        session.choose("mic");
        let route = AudioRoute::new("1", voice(), to_microphone("Radio"));
        let paths = |input: &str| {
            let microphone = || MixerEnd::Sound(DeckSound::Microphone);
            vec![
                MixerPath {
                    from: MixerEnd::Device(input.into(), Direction::Recording),
                    to: microphone(),
                },
                MixerPath {
                    from: microphone(),
                    to: MixerEnd::Device("test.microphone_feed".into(), Direction::Playback),
                },
            ]
        };
        let config = RoutingConfig {
            mixer_paths: paths("mic"),
            ..with(vec![route])
        };
        let router = session.start_with(config);
        eventually(|| is_active(&router) && state(&router, "1") == RouteState::Active);
        assert_eq!(before(fake, "test.route.1"), set(&[OURS]));
        // The user records the virtual microphone of the route in the mixer.
        let radio = "test.input.radio";
        router.set_config(RoutingConfig {
            mixer_paths: paths(radio),
            recorded: vec![DeviceRef::Device(radio.into())],
            ..router.config()
        });
        eventually(|| {
            matches!(
                state(&router, "1"),
                RouteState::Failed(RoutingError::Feedback(_))
            )
        });
        eventually(|| before(fake, "test.route.1").is_empty());
        assert!(is_active(&router) && has_sound(fake));
        assert_eq!(session.default(), OURS);
        // Nor can it be made anew.
        let again = router.check_route(&AudioRoute::new("1", voice(), to_microphone("Radio")));
        assert!(matches!(again, Err(RoutingError::Feedback(_))), "{again:?}");
    }

    /// The user makes the microphone of a route the one of the system.
    #[test]
    fn the_microphone_of_a_route_can_be_the_default() {
        let session = Session::new();
        session.choose("mic");
        let route = AudioRoute::new("1", default_microphone(), to_microphone("Radio"));
        let router = session.start_with(with(vec![route]));
        eventually(|| is_active(&router));
        session.choose("test.input.radio");
        eventually(|| why(&router).contains("what an audio route plays"));
        assert_eq!(session.default(), "test.input.radio");
    }

    fn to_call(id: &str, source: RouteSource) -> AudioRoute {
        let app = AppRef {
            name: "Call".into(),
            ..AppRef::default()
        };
        let destination = RouteDestination::App {
            app,
            keep_microphone: true,
        };
        AudioRoute::new(id, source, destination)
    }

    fn sound(sound: DeckSound) -> RouteSource {
        RouteSource::Deck { sound }
    }

    fn channel(id: &str) -> DeckSound {
        DeckSound::Channel(id.into())
    }

    /// A mixer that sends the soundboard and the music to the microphone, but not the game.
    fn mixed(feed: &str) -> RoutingConfig {
        let path = |from: MixerEnd, to: MixerEnd| MixerPath { from, to };
        let of = MixerEnd::Sound;
        let microphone = || of(DeckSound::Microphone);
        let stream = || of(DeckSound::Stream);
        RoutingConfig {
            mixer_paths: vec![
                path(of(DeckSound::Soundboard), microphone()),
                path(of(DeckSound::Soundboard), stream()),
                path(of(channel("music")), microphone()),
                path(of(channel("music")), stream()),
                path(of(channel("game")), stream()),
                path(
                    microphone(),
                    MixerEnd::Device(feed.into(), Direction::Playback),
                ),
            ],
            ..RoutingConfig::default()
        }
    }

    /// The application keeps its microphone, which is the deck's by now.
    #[test]
    fn a_sound_that_the_microphone_has_already_is_heard_twice() {
        let session = Session::new();
        session.choose("mic");
        let router = session.start_with(mixed("test.microphone_feed"));
        eventually(|| is_active(&router));
        session.fake.add("Call", NodeClass::RecordingStream);
        router.reconcile();
        let warning = |source| {
            let checked = router.check_route(&to_call("1", source)).unwrap();
            checked.warning
        };
        let label = {
            let graph = session.fake.live.get();
            graph.node_by_name(OURS).unwrap().label().to_owned()
        };
        let twice = format!("Call hears this already, through {label}: Soundboard would");
        let text = warning(sound(DeckSound::Soundboard)).unwrap();
        assert!(text.starts_with(&twice), "{text}");
        let text = warning(sound(channel("music"))).unwrap();
        assert!(text.contains("Music channel would sound twice"), "{text}");
        let text = warning(sound(DeckSound::Stream)).unwrap();
        assert!(text.contains("a part of this already"), "{text}");
        assert!(text.contains("twice: Music channel, Soundboard."), "{text}");
        assert_eq!(warning(sound(channel("game"))), None);

        // Nor does its own way count when the route is there.
        let config = RoutingConfig {
            routes: vec![
                to_call("1", sound(channel("game"))),
                to_call("2", sound(DeckSound::Soundboard)),
            ],
            ..router.config()
        };
        router.set_config(config);
        for _ in 0..2 {
            assert_eq!(router.reconcile(), []);
            let status = router.route_statuses();
            assert_eq!(status["1"].state, RouteState::Active);
            assert_eq!(status["1"].warning, None);
            assert!(status["2"].warning.is_some());
        }
        // A part of this one comes with the first route.
        let text = router.check_route(&to_call("3", sound(DeckSound::Stream)));
        let text = text.unwrap().warning.unwrap();
        assert!(text.contains("a part of this already. This"), "{text}");
        assert!(text.contains("twice: Game channel, Music"), "{text}");
        let without_microphone = RoutingConfig {
            routes: vec![to_call("1", sound(channel("game")))],
            mixer_paths: (router.config().mixer_paths.into_iter())
                .filter(|path| path.to != MixerEnd::Sound(DeckSound::Microphone))
                .collect(),
            ..router.config()
        };
        router.set_config(without_microphone);
        router.reconcile();
        let text = router.check_route(&to_call("3", sound(DeckSound::Stream)));
        let text = text.unwrap().warning.unwrap();
        assert!(text.contains("already, through the route “"), "{text}");

        // It hears the real microphone, or the route instead of one.
        let call = |g: &Graph| g.node_by_name("Call").unwrap().id;
        let graph = session.fake.live.get();
        let mic = graph.node_by_name("mic").map(|n| n.id);
        session.fake.move_stream(call(&graph), mic).unwrap();
        router.set_config(mixed("test.microphone_feed"));
        router.reconcile();
        assert_eq!(warning(sound(DeckSound::Soundboard)), None);
    }

    /// Windows: the route records the default input, a cable that the mixer plays into.
    #[test]
    fn a_carried_sound_is_not_heard_twice_either() {
        let fake = Fake::with(Capabilities {
            move_playback: true,
            move_recording: true,
            ..Capabilities::none()
        });
        for name in ["", " A"] {
            let (input, output) = (format!("CABLE{name} Input"), format!("CABLE{name} Output"));
            let cable = "(VB-Audio Virtual Cable)";
            fake.add(&format!("{input} {cable}"), NodeClass::Sink);
            fake.add(&format!("{output} {cable}"), NodeClass::Source);
        }
        fake.add("Call", NodeClass::RecordingStream);
        let mut config = RoutingConfig {
            system_microphone: false,
            stream_device: false,
            ..mixed("CABLE Input (VB-Audio Virtual Cable)")
        };
        config.channels.clear();
        let deck = "CABLE Output (VB-Audio Virtual Cable)";
        fake.set_default(Direction::Recording, Some(deck)).unwrap();
        let router = Router::start(fake.clone(), config, options()).unwrap();
        router.reconcile();
        let warning = || {
            let route = to_call("1", sound(DeckSound::Soundboard));
            router.check_route(&route).unwrap().warning
        };
        let text = warning().unwrap();
        assert!(text.contains(&format!("through {deck}")), "{text}");
        fake.set_default(Direction::Recording, Some("mic")).unwrap();
        router.reconcile();
        assert_eq!(warning(), None);
    }
}
