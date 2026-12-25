//! Both ends of the link in one process: the plugin's server, fed by a fake Discord, and the
//! app's receiver.

use std::time::{Duration, Instant};

use deck_core::{
    flume,
    media::{MediaClock, PixelFormat, SourceId, SourceKind},
};
use deck_sunbird::{
    Endpoint, Event, OpenError, Receiver, ReceiverConfig, Status, clock,
    protocol::{
        Call, CallKind, Participant, Snapshot, Source, SourceType, StreamKey, TapState, TapStatus,
        source_id,
    },
    ring::Format,
    sender::{Published, Server, ServerConfig},
};

const SOON: Duration = Duration::from_secs(10);

fn endpoint(dir: &tempfile::TempDir) -> Endpoint {
    if cfg!(windows) {
        let name = dir.path().file_name().unwrap().to_string_lossy();
        Endpoint::new(format!(r"\\.\pipe\rizzy-deck-test-{name}"))
    } else {
        Endpoint::new(dir.path().join("run").join("sunbird.sock"))
    }
}

fn server(endpoint: &Endpoint) -> Server {
    let config = ServerConfig {
        endpoint: endpoint.clone(),
        plugin: "9.9".into(),
    };
    Server::start(config, || {}).unwrap()
}

fn receiver(endpoint: &Endpoint) -> Receiver {
    Receiver::start(ReceiverConfig {
        endpoint: endpoint.clone(),
        client: "test".into(),
        retry: Duration::from_millis(20),
    })
    .unwrap()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < SOON, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn expect(events: &flume::Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
    let start = Instant::now();
    loop {
        let left = SOON.saturating_sub(start.elapsed());
        let event = events.recv_timeout(left).expect("the event did not come");
        if wanted(&event) {
            return event;
        }
    }
}

fn call() -> Snapshot {
    let source = |user: &str, kind| Source {
        id: source_id(user, kind),
        kind,
        user_id: user.into(),
        live: true,
        audio_live: kind.has_audio(),
        video_live: kind.has_video(),
        note: String::new(),
    };
    Snapshot {
        call: Some(Call {
            kind: CallKind::Server,
            guild_id: Some("1".into()),
            guild_name: "Birds".into(),
            channel_id: "2".into(),
            channel_name: "Nest".into(),
        }),
        participants: vec![
            Participant {
                user_id: "10".into(),
                name: "me".into(),
                is_self: true,
                ..Participant::default()
            },
            Participant {
                user_id: "20".into(),
                name: "Ann".into(),
                streaming: true,
                ..Participant::default()
            },
        ],
        sources: vec![
            source("10", SourceType::Microphone),
            source("20", SourceType::Voice),
            source("20", SourceType::Stream),
        ],
        tap: TapStatus {
            state: TapState::Ready,
            message: String::new(),
        },
    }
}

fn i420(width: u32, height: u32) -> (Format, usize) {
    let format = Format::I420 { width, height };
    (format, format.unit().unwrap())
}

const PCM: Format = Format::PcmI16 {
    rate: 48_000,
    channels: 1,
};

fn sound(server: &Server, id: &str, value: i16) -> Published {
    let bytes = value.to_le_bytes();
    server.publish(&StreamKey::audio(id), PCM, clock::now_ns(), 960, |slot| {
        slot.as_chunks_mut::<2>().0.fill(bytes);
        true
    })
}

#[test]
fn a_call_goes_through() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = endpoint(&dir);
    // The app is first, as it does not matter who is.
    let app = receiver(&endpoint);
    let events = app.events();
    let stream = SourceId::from("discord:20:stream");
    let frames = app.open_video(&stream).unwrap();
    let stream_sound = app.open_audio(&stream).unwrap();
    let voice = app.open_audio(&"discord:20:voice".into()).unwrap();
    let discord = server(&endpoint);
    discord.set_state(call());

    expect(&events, |e| {
        matches!(e, Event::Status(Status::Connected { plugin, pid })
            if plugin == "9.9" && *pid == std::process::id())
    });
    expect(
        &events,
        |e| matches!(e, Event::CallStarted(c) if c.channel_name == "Nest"),
    );
    expect(
        &events,
        |e| matches!(e, Event::StreamStarted { user_id } if user_id == "20"),
    );
    until("sources", || app.sources().len() == 3);
    let sources = app.sources();
    let named: Vec<_> = sources
        .iter()
        .map(|s| (s.info.kind, &*s.info.name))
        .collect();
    assert_eq!(
        named,
        [
            (SourceKind::DiscordUserAudio, "Your microphone"),
            (SourceKind::DiscordUserAudio, "Ann"),
            (SourceKind::DiscordStream, "Ann's stream"),
        ]
    );
    assert_eq!(app.tap().state, TapState::Ready);
    assert_eq!(app.participants().len(), 2);
    assert_eq!(discord.status().client.as_deref(), Some("test"));

    until("wants", || discord.wanted().len() == 3);
    assert_eq!(
        sound(&discord, "discord:10:microphone", 1),
        Published::NotWanted
    );
    let key = StreamKey::video("discord:20:stream");
    for (n, (width, height)) in [(64, 36), (64, 36), (1921, 1081), (32, 18)]
        .into_iter()
        .enumerate()
    {
        let (format, len) = i420(width, height);
        let before = MediaClock::now();
        let sent = discord.publish(&key, format, clock::now_ns(), len, |slot| {
            slot.fill(n as u8 + 1);
            true
        });
        assert_eq!(sent, Published::Sent);
        let frame = frames.recv_timeout(SOON).unwrap();
        assert_eq!((frame.width(), frame.height()), (width, height));
        assert_eq!(frame.format(), PixelFormat::I420);
        assert!(frame.data().len() == len && frame.data().iter().all(|b| *b == n as u8 + 1));
        assert!(frame.pts() + Duration::from_millis(1) >= before);
        assert!(frame.pts() <= MediaClock::now() + Duration::from_millis(1));
    }
    assert_eq!(
        sound(&discord, "discord:20:voice", i16::MIN),
        Published::Sent
    );
    assert_eq!(sound(&discord, "discord:20:stream", 16384), Published::Sent);
    let chunk = voice.recv_timeout(SOON).unwrap();
    assert_eq!(chunk.frames(), 480);
    assert!(chunk.samples().iter().all(|s| *s == -1.0));
    let chunk = stream_sound.recv_timeout(SOON).unwrap();
    assert!(chunk.samples().iter().all(|s| *s == 0.5));

    discord.set_speaking("20", true);
    discord.set_speaking("20", true);
    expect(
        &events,
        |e| matches!(e, Event::Speaking { user_id, speaking: true, .. } if user_id == "20"),
    );
    assert!(app.speaking().contains("20"));
    discord.set_speaking("20", false);
    let next = expect(&events, |e| matches!(e, Event::Speaking { .. }));
    assert!(
        matches!(
            next,
            Event::Speaking {
                speaking: false,
                ..
            }
        ),
        "no repetition"
    );

    // Somebody mutes, stops the stream and leaves.
    let mut state = call();
    state.participants[1].muted = true;
    state.participants[1].streaming = false;
    state.sources.pop();
    discord.set_state(state.clone());
    expect(&events, |e| matches!(e, Event::Muted { muted: true, .. }));
    expect(&events, |e| matches!(e, Event::StreamStopped { .. }));
    state.participants.pop();
    state.sources.pop();
    discord.set_state(state);
    expect(
        &events,
        |e| matches!(e, Event::ParticipantLeft(p) if p.name == "Ann"),
    );

    // Nobody listens any more, so the plugin stops sending.
    drop((frames, stream_sound, voice));
    until("nothing wanted", || discord.wanted().is_empty());
    assert_eq!(sound(&discord, "discord:20:voice", 1), Published::NotWanted);
    let stats = app.stats();
    assert_eq!((stats.frames, stats.chunks, stats.invalid), (4, 2, 0));
    app.shutdown();
    until("disconnect", || !discord.is_connected());
}

#[test]
fn either_side_may_restart() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = endpoint(&dir);
    let app = receiver(&endpoint);
    let events = app.events();
    let voice = app.open_audio(&"discord:20:voice".into()).unwrap();
    for round in 0..3 {
        let discord = server(&endpoint);
        discord.set_speaking("20", true);
        discord.set_state(call());
        expect(&events, |e| {
            matches!(e, Event::Speaking { speaking: true, .. })
        });
        until("subscription", || !discord.wanted().is_empty());
        assert_eq!(sound(&discord, "discord:20:voice", round), Published::Sent);
        voice.recv_timeout(SOON).unwrap();
        drop(discord);
        expect(&events, |e| {
            matches!(
                e,
                Event::Speaking {
                    speaking: false,
                    ..
                }
            )
        });
        expect(&events, |e| matches!(e, Event::CallEnded(_)));
        expect(&events, |e| {
            matches!(e, Event::Status(Status::Searching { .. }))
        });
        assert!(app.sources().is_empty() && app.speaking().is_empty());
    }
    let discord = server(&endpoint);
    discord.set_state(call());
    until("first app", || app.call().is_some());
    drop(app);
    assert!(
        voice.recv_timeout(SOON).is_err(),
        "channels end with the receiver"
    );
    let app = receiver(&endpoint);
    until("second app", || app.call().is_some());
}

#[test]
fn a_slow_app_loses_media_and_never_delays_the_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = endpoint(&dir);
    let discord = server(&endpoint);
    let app = receiver(&endpoint);
    let id = "discord:20:camera";
    let frames = app.open_video(&id.into()).unwrap();
    until("wants", || !discord.wanted().is_empty());
    let (format, len) = i420(640, 360);
    let mut slowest = Duration::ZERO;
    for n in 0..500u32 {
        let start = Instant::now();
        discord.publish(&StreamKey::video(id), format, u64::from(n), len, |slot| {
            slot.fill(n as u8);
            true
        });
        if n > 0 {
            slowest = slowest.max(start.elapsed());
        }
    }
    assert!(slowest < Duration::from_millis(200), "{slowest:?}");
    // Nobody read `frames`: it holds the newest few, and the rest is gone and counted.
    until("every frame is accounted for", || {
        let stats = app.stats();
        stats.frames + stats.dropped == 500
    });
    assert!(frames.len() <= 4);
    let got: Vec<_> = frames.drain().collect();
    assert!(got.windows(2).all(|pair| pair[0].pts() <= pair[1].pts()));
}

#[test]
fn ids_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let app = receiver(&endpoint(&dir));
    let video = |id: &str| app.open_video(&id.into()).unwrap_err();
    assert!(matches!(video("webcam"), OpenError::NotDiscord(_)));
    assert!(matches!(video("discord:1:voice"), OpenError::NoVideo(_)));
    let error = app.open_audio(&"discord:1:camera".into()).unwrap_err();
    assert!(matches!(error, OpenError::NoAudio(_)));
}

#[test]
fn only_one_plugin_serves_an_address() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = endpoint(&dir);
    let first = server(&endpoint);
    let app = receiver(&endpoint);
    until("first", || first.is_connected());
    let second = server(&endpoint);
    until("second gives up", || second.status().error.is_some());
    assert!(first.is_connected());
    drop(app);
}

#[test]
fn a_second_app_is_told_and_takes_over_later() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = endpoint(&dir);
    let discord = server(&endpoint);
    discord.set_state(call());
    let first = receiver(&endpoint);
    until("the first app", || first.call().is_some());
    let second = Receiver::start(ReceiverConfig {
        endpoint: endpoint.clone(),
        client: "second".into(),
        retry: Duration::from_millis(1),
    })
    .unwrap();
    let events = second.events();
    let busy = |s: &Status| matches!(s, Status::Searching { reason } if reason.contains("another app is connected to the plugin: test"));
    until("the answer", || busy(&second.status()));
    // It keeps trying, which never fills any queue and does not disturb the first one.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        assert!(discord.is_connected());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(first.call().is_some());
    assert!(
        !events
            .drain()
            .any(|e| matches!(e, Event::Status(Status::Incompatible { .. })))
    );
    let start = Instant::now();
    drop(receiver(&endpoint));
    assert!(start.elapsed() < SOON / 2, "a refused app stops at once");

    first.shutdown();
    until("the second app", || second.call().is_some());
    assert_eq!(discord.status().client.as_deref(), Some("second"));
    // The plugin goes away while somebody is connected.
    let start = Instant::now();
    drop(discord);
    assert!(start.elapsed() < SOON / 2);
}

/// Strangers on the plugin's socket, by hand.
#[cfg(unix)]
mod by_hand {
    use std::{
        io::{Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use deck_sunbird::protocol::{
        self, ClientMessage, Decoder, HandleRef, MAGIC, RefuseReason, ServerMessage, VersionRange,
    };

    use super::*;

    fn connect(endpoint: &Endpoint) -> UnixStream {
        let mut stream = None;
        until("the plugin listens", || {
            stream = UnixStream::connect(endpoint.address()).ok();
            stream.is_some()
        });
        let stream = stream.unwrap();
        stream.set_read_timeout(Some(SOON)).unwrap();
        stream
    }

    fn read(stream: &mut UnixStream) -> Vec<ServerMessage> {
        let mut decoder = Decoder::default();
        stream.read_to_end(decoder.buffer()).unwrap();
        std::iter::from_fn(|| decoder.message().unwrap()).collect()
    }

    fn hello(magic: &str, min: u16, max: u16) -> Vec<u8> {
        protocol::encode(&ClientMessage::Hello {
            magic: magic.into(),
            versions: VersionRange { min, max },
            client: "stranger".into(),
        })
        .unwrap()
    }

    #[test]
    fn the_plugin_refuses_what_it_does_not_speak() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = endpoint(&dir);
        let changes = std::sync::Arc::new(AtomicUsize::new(0));
        let config = ServerConfig {
            endpoint: endpoint.clone(),
            plugin: String::new(),
        };
        let counter = changes.clone();
        let discord = Server::start(config, move || {
            counter.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();

        let mut stream = connect(&endpoint);
        stream.write_all(&hello(MAGIC, 7, 9)).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let answers = read(&mut stream);
        assert!(
            matches!(&answers[..], [ServerMessage::Refuse { message, .. }] if message.contains("7 to 9")),
            "{answers:?}"
        );
        for bytes in [
            hello("http", 1, 1),
            b"GET / HTTP/1.1\r\n\r\n".to_vec(),
            protocol::encode(&ClientMessage::Want { streams: vec![] }).unwrap(),
        ] {
            let mut stream = connect(&endpoint);
            stream.write_all(&bytes).unwrap();
            let mut rest = Vec::new();
            // Hanging up on unread bytes resets the connection.
            let _ = stream.read_to_end(&mut rest);
            assert!(rest.is_empty());
        }
        assert!(!discord.is_connected());
        assert_eq!(changes.load(Ordering::Relaxed), 0);
        let app = receiver(&endpoint);
        until("a proper client still gets in", || discord.is_connected());
        drop(app);
    }

    #[test]
    fn the_app_copes_with_a_plugin_it_does_not_understand() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(dir.path().join("sock"));
        let listener = UnixListener::bind(endpoint.address()).unwrap();
        let app = receiver(&endpoint);
        let events = app.events();
        let (mut stream, _) = listener.accept().unwrap();
        let refusal = ServerMessage::Refuse {
            message: "update the app".into(),
            versions: VersionRange { min: 5, max: 6 },
            reason: RefuseReason::Version,
        };
        stream
            .write_all(&protocol::encode(&refusal).unwrap())
            .unwrap();
        expect(
            &events,
            |e| matches!(e, Event::Status(Status::Incompatible { message }) if message == "update the app"),
        );
        // One that promises a descriptor and does not send it.
        let (mut stream, _) = listener.accept().unwrap();
        let welcome = ServerMessage::Welcome {
            version: 1,
            plugin: String::new(),
            pid: 1,
            doorbell: HandleRef::Fd,
        };
        stream
            .write_all(&protocol::encode(&welcome).unwrap())
            .unwrap();
        expect(
            &events,
            |e| matches!(e, Event::Status(Status::Searching { reason }) if reason.contains("doorbell")),
        );
        let stopped = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                drop(app);
                stopped.store(true, Ordering::Release);
            });
            until("clean shutdown", || stopped.load(Ordering::Acquire));
        });
    }
}
