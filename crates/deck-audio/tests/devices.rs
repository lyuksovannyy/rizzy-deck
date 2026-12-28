//! Against the real audio system. Silent, but needs a default output device, or on Linux nothing but
//! PipeWire's programs:
//!
//! `crates/deck-routing/tests/private-pipewire.sh cargo test -p deck-audio --test devices --
//! --ignored --test-threads 1` runs them in a session of their own.

use deck_audio::{
    AudioEngine, DeviceSelection, Endpoint, EngineConfig, MixId, MixerHandle, StreamState,
};
use std::time::{Duration, Instant};

const MONITOR: Endpoint = Endpoint::Mix(MixId::Monitor);

#[track_caller]
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{what}: {:?}",
            done()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn is_running(mixer: &MixerHandle, endpoint: Endpoint) -> bool {
    let state = mixer.stream_status(endpoint).state;
    matches!(state, StreamState::Running { .. })
}

/// Threads and open files of this process.
fn resources() -> (usize, usize) {
    let count = |what| std::fs::read_dir(format!("/proc/self/{what}")).map_or(0, Iterator::count);
    (count("task"), count("fd"))
}

#[test]
#[ignore = "needs an audio device"]
fn a_hundred_reopened_streams_leave_nothing_behind() {
    let engine = AudioEngine::start(EngineConfig::default()).unwrap();
    let mixer = engine.handle();
    let mut counts = Vec::new();
    for _ in 0..100 {
        mixer
            .select_output(MixId::Monitor, DeviceSelection::Default)
            .unwrap();
        wait_for("it opens", || is_running(&mixer, MONITOR));
        mixer
            .select_output(MixId::Monitor, DeviceSelection::None)
            .unwrap();
        wait_for("it closes", || {
            mixer.stream_status(MONITOR).state == StreamState::Idle
        });
        counts.push(resources());
    }
    println!("threads and files: {:?} ... {:?}", counts[0], counts[99]);
    assert!(counts[99].0 <= counts[0].0 + 1, "{counts:?}");
    assert!(counts[99].1 <= counts[0].1 + 2, "{counts:?}");
}

/// With two virtual devices of its own, on PipeWire.
#[cfg(target_os = "linux")]
mod pipewire {
    use super::*;
    use deck_audio::{
        AudioEvent, ChannelConfig, DeviceId, PushSpec, Relay, RelayInput, RelayLevel, SourceConfig,
        SystemBackend, TapPoint,
    };
    use deck_core::media::{AudioChunk, AudioFormat, audio_channel};
    use std::process::{Child, Command, Stdio};

    fn is_private() {
        assert!(
            std::env::var_os("RIZZY_PRIVATE_PIPEWIRE").is_some(),
            "makes devices, so it needs a PipeWire of its own: run it through \
             crates/deck-routing/tests/private-pipewire.sh"
        );
    }

    fn sink(name: &str) {
        let properties = format!(
            "{{ factory.name=support.null-audio-sink node.name={name} media.class=Audio/Sink \
             object.linger=true audio.position=[FL FR] monitor.channel-volumes=true }}"
        );
        let made = Command::new("pw-cli")
            .args(["create-node", "adapter", &properties])
            .stdout(Stdio::null())
            .status();
        assert!(made.unwrap().success());
    }

    fn id(name: &str) -> DeviceSelection {
        DeviceSelection::Id(DeviceId::new(format!("pulseaudio:{name}")))
    }

    /// Plays a constant, so that any gap or loss shows.
    struct Player(Child);

    impl Player {
        fn into(device: &str) -> Self {
            let command = format!(
                "python3 -c 'import sys,struct\nb=struct.pack(\"<f\",0.25)*9600\nwhile True: \
                 sys.stdout.buffer.write(b)' | pacat -d {device} --format=float32le --rate=48000 \
                 --latency-msec=20"
            );
            let child = Command::new("setsid").args(["sh", "-c", &command]).spawn();
            Self(child.unwrap())
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            let group = format!("-{}", self.0.id());
            let _ = Command::new("kill").args(["--", &group]).status();
            let _ = self.0.wait();
        }
    }

    #[test]
    #[ignore = "needs a private PipeWire"]
    fn what_applications_play_is_recorded_and_costs_nothing_otherwise() {
        is_private();
        sink("test.app");
        let engine = AudioEngine::start(EngineConfig::default()).unwrap();
        let mixer = engine.handle();
        let source = SourceConfig::Device {
            device: id("test.app.monitor"),
        };
        let channel = mixer
            .add_channel(ChannelConfig::new("App", source))
            .unwrap();
        let endpoint = Endpoint::Channel(channel);
        let events = mixer.subscribe();
        wait_for("it opens", || is_running(&mixer, endpoint));
        events.drain().for_each(drop);
        // Nothing plays: the device sleeps, and the stream is not taken for a dead one.
        std::thread::sleep(Duration::from_secs(5));
        assert!(is_running(&mixer, endpoint));
        let trouble: Vec<_> = events
            .drain()
            .filter(|event| {
                !matches!(
                    event,
                    AudioEvent::DevicesChanged(_) | AudioEvent::DefaultChanged { .. }
                )
            })
            .collect();
        assert_eq!(trouble, []);
        let state = Command::new("pw-cli")
            .args(["info", "test.app"])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&state.stdout).into_owned();
        assert!(
            state.contains("suspended") || state.contains("idle"),
            "{state}"
        );

        for _ in 0..2 {
            let tap = mixer.tap(TapPoint::ChannelPreFader(channel)).unwrap();
            let player = Player::into("test.app");
            let start = Instant::now();
            let mut loud = 0;
            while loud < 48_000 {
                assert!(start.elapsed() < Duration::from_secs(5), "{loud} frames");
                let chunk = tap.receiver().recv_timeout(Duration::from_secs(1)).unwrap();
                let samples = chunk.samples().iter().step_by(2);
                loud += samples.filter(|s| (**s - 0.25).abs() < 0.01).count();
            }
            let status = mixer.stream_status(endpoint);
            println!("delay {:?}, {} dropouts", status.latency, status.underruns);
            drop(player);
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// A recording that lost its links gets nothing, and nobody tells the program.
    #[test]
    #[ignore = "needs a private PipeWire"]
    fn a_recording_that_gets_nothing_while_an_application_plays_is_opened_again() {
        is_private();
        sink("test.lost");
        let engine = AudioEngine::start(EngineConfig::default()).unwrap();
        let mixer = engine.handle();
        let source = SourceConfig::Device {
            device: id("test.lost.monitor"),
        };
        let channel = mixer
            .add_channel(ChannelConfig::new("App", source))
            .unwrap();
        let measures = || (mixer.meters().channels.iter()).any(|(_, meter)| meter.peak[0] > 0.2);
        wait_for("it opens", || {
            is_running(&mixer, Endpoint::Channel(channel))
        });
        let _player = Player::into("test.lost");
        wait_for("the sound", measures);
        let events = mixer.subscribe();
        for side in ["FL", "FR"] {
            let ports = [
                format!("test.lost:monitor_{side}"),
                format!("Rizzy Deck:input_{side}"),
            ];
            let unlinked = Command::new("pw-link").arg("-d").args(&ports).status();
            assert!(unlinked.unwrap().success());
        }
        wait_for("silence", || !measures());
        wait_for("the sound again", measures);
        let failed = |event: AudioEvent| matches!(event, AudioEvent::StreamFailed { .. });
        assert!(events.drain().any(failed), "the user is told");
    }

    /// Without a session manager nothing is linked, so the server answers no request for a stream. That
    /// is so at login, and must not hold up the end of the mixer.
    #[test]
    #[ignore = "needs a private PipeWire"]
    fn channels_that_the_server_does_not_open_yet_hold_up_nothing() {
        const CHANNELS: usize = 5;
        is_private();
        let control = std::env::var("RIZZY_PRIVATE_CONTROL").unwrap();
        // It leaves the server running, whose output must not be waited for.
        let session_manager = |action: &str| {
            let status = Command::new(&control)
                .args([action, "wireplumber"])
                .status();
            assert!(status.unwrap().success());
        };
        for number in 0..CHANNELS {
            sink(&format!("test.login{number}"));
        }
        let start = || {
            let engine = AudioEngine::start(EngineConfig::default()).unwrap();
            for number in 0..CHANNELS {
                let source = SourceConfig::Device {
                    device: id(&format!("test.login{number}.monitor")),
                };
                let config = ChannelConfig::new("App", source);
                engine.handle().add_channel(config).unwrap();
            }
            engine
        };
        session_manager("stop");
        let engine = start();
        std::thread::sleep(Duration::from_secs(1));
        let end = Instant::now();
        drop(engine);
        let end = end.elapsed();

        let engine = start();
        let mixer = engine.handle();
        let states = || -> Vec<_> {
            let channels = mixer.config().channels.into_iter();
            let states = channels.map(|c| mixer.stream_status(Endpoint::Channel(c.id)).state);
            states.collect()
        };
        let begin = Instant::now();
        let is_waiting = |state: &StreamState| matches!(state, StreamState::Waiting(_));
        wait_for("all are told to wait", || states().iter().all(is_waiting));
        let told = begin.elapsed();
        session_manager("start");
        let is_running = |state: &StreamState| matches!(state, StreamState::Running { .. });
        wait_for("all are open", || states().iter().all(is_running));
        println!("the mixer ended after {end:?}, and all channels were told after {told:?}");
        assert!(end < Duration::from_secs(1), "{end:?}");
        assert!(told < Duration::from_secs(5), "{told:?}");
        let _player = Player::into(&format!("test.login{}", CHANNELS - 1));
        wait_for("the sound", || {
            let channels = mixer.meters().channels;
            channels.iter().any(|(_, meter)| meter.peak[0] > 0.2)
        });
    }

    #[test]
    #[ignore = "needs a private PipeWire, and takes a quarter of a minute"]
    fn a_silent_output_pauses_and_plays_the_next_sound_from_its_start() {
        is_private();
        sink("test.out");
        let engine = AudioEngine::start(EngineConfig::default()).unwrap();
        let mixer = engine.handle();
        mixer.select_output(MixId::Monitor, id("test.out")).unwrap();
        let pads = mixer
            .add_channel(ChannelConfig::new("Pads", SourceConfig::push("pads")))
            .unwrap();
        let mut push = mixer
            .push_source(pads, PushSpec::fed(AudioFormat::STEREO_48K))
            .unwrap();
        wait_for("it opens", || is_running(&mixer, MONITOR));
        std::thread::sleep(Duration::from_secs(12));
        let corked = || {
            let list = Command::new("pactl").args(["list", "sink-inputs"]).output();
            String::from_utf8_lossy(&list.unwrap().stdout).contains("Corked: yes")
        };
        assert!(corked(), "it pauses");
        assert!(is_running(&mixer, MONITOR));

        let recording = std::env::temp_dir().join(format!("deck-{}.raw", std::process::id()));
        let mut recorder = Command::new("parec")
            .args([
                "-d",
                "test.out.monitor",
                "--format=float32le",
                "--rate=48000",
            ])
            .arg("--latency-msec=20")
            .stdout(std::fs::File::create(&recording).unwrap())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_secs(1));
        // 200 ms, of which nothing may be missing.
        let mut left = 9_600;
        while left > 0 {
            let frames = push.free_frames().min(left);
            push.push(&vec![0.5; frames * 2]);
            left -= frames;
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(700));
        assert!(!corked());
        recorder.kill().unwrap();
        recorder.wait().unwrap();
        let bytes = std::fs::read(&recording).unwrap();
        let _ = std::fs::remove_file(&recording);
        let (samples, _) = bytes.as_chunks::<4>();
        let heard = samples.iter().step_by(2).map(|s| f32::from_le_bytes(*s));
        let loud = heard.filter(|s| *s > 0.45).count();
        println!("{loud} of 9600 frames were heard");
        assert!((9_300..=9_700).contains(&loud), "{loud}");
    }

    /// What a device plays and what the program makes, added up, at half the volume.
    #[test]
    #[ignore = "needs a private PipeWire"]
    fn a_relay_plays_a_device_and_the_program_into_an_output() {
        is_private();
        sink("test.from");
        sink("test.to");
        let start = |inputs, output| {
            let backend = Box::new(SystemBackend::new());
            let level = RelayLevel::default();
            Relay::start(backend, inputs, Vec::new(), output, level, &mut || None).unwrap()
        };
        let (tx, rx) = audio_channel();
        let samples = vec![0.25; 960];
        let (stop, stopped) = deck_core::flume::bounded::<()>(0);
        let feeder = std::thread::spawn(move || {
            let mut time = Duration::ZERO;
            let block = Duration::from_millis(10);
            let start = Instant::now();
            while stopped.try_recv() == Err(deck_core::flume::TryRecvError::Empty) {
                let chunk = AudioChunk::new(AudioFormat::STEREO_48K, samples.clone(), time);
                let _ = tx.try_send(chunk.unwrap());
                time += block;
                std::thread::sleep(time.saturating_sub(start.elapsed()));
            }
        });
        let player = Player::into("test.from");
        let inputs = vec![
            RelayInput::Device(id("test.from.monitor")),
            RelayInput::Fed(rx),
        ];
        let relay = start(inputs, id("test.to"));
        let at = |before, mono| RelayLevel {
            before,
            mono,
            ..RelayLevel::default()
        };
        relay.set_level(at(0.5, false));
        let heard = start(
            vec![RelayInput::Device(id("test.to.monitor"))],
            DeviceSelection::None,
        );
        let is = |level: f32| {
            heard
                .meter()
                .rms
                .iter()
                .all(|rms| (rms - level).abs() < 0.005)
        };
        wait_for("both are heard", || is(0.25));
        assert_eq!(relay.problem(), None);
        assert!(relay.is_open());
        drop(player);
        wait_for("the program alone", || is(0.125));
        relay.set_level(at(1.0, true));
        wait_for("the full volume", || is(0.25));
        assert!(!relay.has_ended());
        drop(stop);
        feeder.join().unwrap();
        wait_for("the end of the program's sound", || relay.has_ended());
        drop(relay);
        wait_for("silence", || is(0.0));

        let nowhere = start(Vec::new(), id("test.missing"));
        wait_for("the problem", || nowhere.problem().is_some());
        let problem = nowhere.problem().unwrap();
        assert!(problem.is_missing && problem.input.is_none(), "{problem:?}");
        assert!(!nowhere.is_open());
    }

    /// What the engine costs while nothing happens; run it with `--release` and look at the output.
    #[test]
    #[ignore = "needs a private PipeWire; a measurement"]
    fn an_idle_mixer_rests() {
        is_private();
        sink("test.idle");
        let engine = AudioEngine::start(EngineConfig::default()).unwrap();
        let mixer = engine.handle();
        for mix in MixId::ALL {
            mixer.select_output(mix, id("test.idle")).unwrap();
        }
        for number in 0..5 {
            sink(&format!("test.idle{number}"));
            let source = SourceConfig::Device {
                device: id(&format!("test.idle{number}.monitor")),
            };
            mixer
                .add_channel(ChannelConfig::new("App", source))
                .unwrap();
        }
        std::thread::sleep(Duration::from_secs(13));
        let used = || {
            let tasks = std::fs::read_dir("/proc/self/task").unwrap().flatten();
            let nanos = tasks.map(|task| {
                let stat = std::fs::read_to_string(task.path().join("schedstat"));
                let stat = stat.unwrap_or_default();
                stat.split(' ').next().and_then(|n| n.parse::<u64>().ok())
            });
            nanos.flatten().sum::<u64>()
        };
        let before = used();
        std::thread::sleep(Duration::from_secs(10));
        let share = (used() - before) as f64 / 1e10;
        println!("{:.2} % of a core", share * 100.0);
        assert!(share < 0.05, "{share}");
    }
}
