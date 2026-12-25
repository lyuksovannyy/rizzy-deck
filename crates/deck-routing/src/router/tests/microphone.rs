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
