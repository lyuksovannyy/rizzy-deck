use super::*;
use crate::decode::SoundReader;
use crate::testing::{constant_wav, ramp_wav};
use std::path::Path;
use std::time::Instant;

const RATE: u32 = 48_000;

fn player(change: impl FnOnce(&mut PlayerConfig)) -> Player {
    let mut config = PlayerConfig {
        progress_interval: Duration::from_millis(5),
        // Most tests do not render all the time, and must not depend on how fast they are.
        stall_timeout: None,
        ..PlayerConfig::default()
    };
    change(&mut config);
    Player::new(config).unwrap()
}

/// Nothing is kept in memory, so everything is streamed.
fn streaming_player() -> Player {
    player(|config| {
        config.memory_limit = Duration::ZERO;
        config.stream_buffer = Duration::from_secs(5);
    })
}

fn request(file: &Path) -> PlayRequest {
    PlayRequest::new(SoundId::new("s"), file)
}

fn loaded(player: &Player, file: &Path) -> PlayRequest {
    assert!(player.load(file).unwrap());
    request(file)
}

fn render(renderer: &mut Renderer, frames: usize) -> Vec<f32> {
    let mut out = vec![9.0; frames * 2];
    renderer.render(&mut out, 2, RATE);
    out
}

fn left(samples: &[f32]) -> Vec<f32> {
    samples.chunks(2).map(|frame| frame[0]).collect()
}

/// Waits for the end of a voice.
fn finished(events: &flume::Receiver<PlayerEvent>, id: VoiceId) -> EndReason {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match events.recv_deadline(deadline).unwrap() {
            PlayerEvent::Finished { voice, reason, .. } if voice == id => return reason,
            _ => {}
        }
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(2));
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn a_clip_plays_its_samples_and_completes() {
    let dir = tempfile::tempdir().unwrap();
    let file = ramp_wav(dir.path(), "r.wav", RATE, 2, 10_000);
    let player = player(|_| {});
    let events = player.subscribe();
    let mut monitor = player.renderer(Target::Monitor);
    let request = loaded(&player, &file);
    let id = player.play(&request).unwrap();
    assert!(matches!(events.recv().unwrap(), PlayerEvent::Started { voice, .. } if voice == id));
    let out = render(&mut monitor, 12_000);
    let expected = SoundReader::open(&file, RATE)
        .unwrap()
        .read_to_end(u64::MAX)
        .unwrap()
        .unwrap();
    // Untouched between the short fades that hide clicks.
    assert_eq!(out[48 * 2..9_800 * 2], expected[48 * 2..9_800 * 2]);
    assert_eq!(out[0], 0.0);
    assert!(out[10_000 * 2 - 2] == 0.0 && out[10_000 * 2..].iter().all(|&s| s == 0.0));
    assert_eq!(finished(&events, id), EndReason::Completed);
    assert!(player.voices().is_empty());
}

#[test]
fn trim_and_fades_shape_the_output() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 48_000);
    let player = player(|_| {});
    let mut monitor = player.renderer(Target::Monitor);
    let request = PlayRequest {
        trim_start: Duration::from_millis(100),
        trim_end: Some(Duration::from_millis(300)),
        fade_in: Duration::from_millis(50),
        fade_out: Duration::from_millis(100),
        volume: 0.5,
        ..loaded(&player, &file)
    };
    player.play(&request).unwrap();
    let out = left(&render(&mut monitor, 10_000));
    // 200 ms: 2 400 frames up, 2 400 flat, 4 800 down.
    assert!(close(out[1_200], 0.125) && close(out[2_400], 0.25) && close(out[4_700], 0.25));
    assert!(close(out[7_200], 0.125) && out[9_599] == 0.0);
    assert!(out[9_600..].iter().all(|&s| s == 0.0));
    assert!(out.windows(2).all(|w| (w[0] - w[1]).abs() < 0.001));
}

#[test]
fn a_stream_sounds_exactly_like_a_clip() {
    let dir = tempfile::tempdir().unwrap();
    let file = ramp_wav(dir.path(), "r.wav", RATE, 2, 30_000);
    let shapes: [fn(&mut PlayRequest); 4] = [
        |_| {},
        |r| {
            r.trim_start = Duration::from_millis(200);
            r.trim_end = Some(Duration::from_millis(500));
            r.fade_in = Duration::from_millis(30);
            r.fade_out = Duration::from_millis(70);
        },
        |r| r.looped = true,
        |r| {
            r.looped = true;
            r.trim_start = Duration::from_millis(300);
            r.fade_in = Duration::from_millis(30);
        },
    ];
    for (index, shape) in shapes.into_iter().enumerate() {
        let from_memory = player(|_| {});
        let mut memory_out = from_memory.renderer(Target::Monitor);
        let mut request = loaded(&from_memory, &file);
        shape(&mut request);
        from_memory.play(&request).unwrap();
        let expected = render(&mut memory_out, 80_000);

        let streamed = streaming_player();
        let mut stream_out = streamed.renderer(Target::Monitor);
        streamed.play(&request).unwrap();
        // The ring holds five seconds; let it fill far enough.
        wait_until("decoding", || streamed.voices()[0].duration.is_some());
        thread::sleep(Duration::from_millis(200));
        let out = render(&mut stream_out, 80_000);
        let differs = out.iter().zip(&expected).position(|(a, b)| a != b);
        assert_eq!(differs, None, "shape {index}");
        assert!(expected.iter().any(|&s| s != 0.0));
    }
}

#[test]
fn loops_continue_until_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 1_000);
    let player = player(|_| {});
    let events = player.subscribe();
    let mut monitor = player.renderer(Target::Monitor);
    let request = PlayRequest {
        looped: true,
        fade_out: Duration::from_millis(100),
        ..loaded(&player, &file)
    };
    let id = player.play(&request).unwrap();
    let out = left(&render(&mut monitor, 5_000));
    // The file is the loop, so there is no dip where it starts over.
    assert!(out[48..].iter().all(|&s| s == 0.5));
    // Stopping uses the sound's own fade, which a loop never reaches otherwise.
    assert!(player.stop(id) && !player.stop(id));
    let out = left(&render(&mut monitor, 5_000));
    assert!(close(out[2_400], 0.25) && out[4_800..].iter().all(|&s| s == 0.0));
    assert_eq!(finished(&events, id), EndReason::Stopped);
}

#[test]
fn stopping_fades_and_pausing_keeps_the_place() {
    let dir = tempfile::tempdir().unwrap();
    let file = ramp_wav(dir.path(), "r.wav", RATE, 2, 40_000);
    let player = player(|_| {});
    let mut monitor = player.renderer(Target::Monitor);
    let id = player.play(&loaded(&player, &file)).unwrap();
    render(&mut monitor, 1_000);
    assert!(player.pause(id) && !player.pause(id));
    let fading = left(&render(&mut monitor, 2_000));
    assert!(fading[0] != 0.0 && fading[481..].iter().all(|&s| s == 0.0));
    let info = player.voices().remove(0);
    assert!(info.paused);
    // The 10 ms fade played 480 frames, and nothing after them was lost.
    assert_eq!(info.position, frames_to_duration(1_480, RATE));
    assert!(player.resume(id));
    let out = left(&render(&mut monitor, 1_000));
    let sample = |i: usize| crate::testing::WavFixture::ramp_value(i) as f32 / 32_768.0;
    assert!(close(out[600], sample(1_480 + 600)));

    assert_eq!(player.stop_all(), 1);
    let out = left(&render(&mut monitor, 1_000));
    let fade = 720; // 15 ms
    let middle = sample(2_480 + fade / 2) / 2.0;
    assert!((out[fade / 2] - middle).abs() < 0.005);
    assert!(out[fade..].iter().all(|&s| s == 0.0));
    // A stopped voice cannot be brought back.
    assert!(!player.resume(id) && !player.pause(id));
}

#[test]
fn a_silent_part_plays_and_a_paused_sound_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "silence.wav", 0.0, 10_000);
    let player = player(|_| {});
    let mut monitor = player.renderer(Target::Monitor);
    render(&mut monitor, 10);
    assert!(!monitor.is_playing());
    let id = player.play(&loaded(&player, &file)).unwrap();
    render(&mut monitor, 1_000);
    assert!(monitor.is_playing());
    assert!(player.pause(id));
    render(&mut monitor, 100);
    assert!(monitor.is_playing(), "it still fades out");
    render(&mut monitor, 1_000);
    assert!(!monitor.is_playing());
    assert!(player.resume(id));
    render(&mut monitor, 100);
    assert!(monitor.is_playing());
    render(&mut monitor, 10_000);
    assert!(!monitor.is_playing(), "it is over");
}

#[test]
fn both_outputs_share_one_voice() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 48_000);
    let player = player(|_| {});
    let events = player.subscribe();
    let mut monitor = player.renderer(Target::Monitor);
    let mut microphone = player.renderer(Target::Microphone);
    player.set_output_volume(Target::Microphone, 0.5);
    let both = loaded(&player, &file);
    let id = player.play(&both).unwrap();
    render(&mut microphone, 5_000);
    assert!(close(render(&mut monitor, 1_000)[1_500], 0.5));
    assert!(close(render(&mut microphone, 1_000)[1_500], 0.25));
    assert_eq!(player.voices()[0].position, frames_to_duration(1_000, RATE));
    player.stop(id);
    render(&mut monitor, 1_000);
    // Not over until the microphone has faded too.
    thread::sleep(Duration::from_millis(30));
    assert!(
        !events
            .drain()
            .any(|e| matches!(e, PlayerEvent::Finished { .. }))
    );
    render(&mut microphone, 1_000);
    assert_eq!(finished(&events, id), EndReason::Stopped);

    let only_me = PlayRequest {
        targets: Targets::Monitor,
        ..both
    };
    player.play(&only_me).unwrap();
    assert!(render(&mut microphone, 500).iter().all(|&s| s == 0.0));
    assert!(render(&mut monitor, 500)[900] > 0.4);
}

#[test]
fn the_voice_limit_steals_or_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.1, 48_000);
    let stealing = player(|config| config.max_voices = 3);
    let events = stealing.subscribe();
    let mut monitor = stealing.renderer(Target::Monitor);
    let request = loaded(&stealing, &file);
    let ids: Vec<_> = (0..5).map(|_| stealing.play(&request).unwrap()).collect();
    let playing: Vec<_> = stealing.voices().iter().map(|v| v.voice).collect();
    assert_eq!(playing, ids[2..]);
    let mut out = render(&mut monitor, 2_000);
    assert!(close(out.pop().unwrap(), 0.3));
    assert_eq!(finished(&events, ids[0]), EndReason::Stolen);
    stealing.set_max_voices(1);
    stealing.play(&request).unwrap();
    assert_eq!(stealing.voices().len(), 1);

    let refusing = player(|config| {
        config.max_voices = 1;
        config.voice_policy = VoicePolicy::Refuse;
    });
    let _monitor = refusing.renderer(Target::Monitor);
    refusing.play(&request).unwrap();
    assert!(matches!(
        refusing.play(&request),
        Err(PlayError::VoiceLimit(1))
    ));
    assert_eq!(refusing.voices().len(), 1);
}

#[test]
fn volume_changes_are_smooth() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 48_000);
    let player = player(|_| {});
    let mut monitor = player.renderer(Target::Monitor);
    let id = player.play(&loaded(&player, &file)).unwrap();
    let mut out = render(&mut monitor, 1_000);
    player.set_master_volume(0.5);
    assert!(player.set_volume(id, 0.5));
    out.extend(render(&mut monitor, 5_000));
    let out = left(&out);
    assert!(close(out[999], 0.5) && close(out[5_999], 0.125));
    assert!(out[100..].windows(2).all(|w| (w[0] - w[1]).abs() < 0.01));
    player.set_master_volume(f32::NAN);
    assert_eq!(player.master_volume(), 0.0);
}

#[test]
fn any_channel_count_and_rate_is_served() {
    let dir = tempfile::tempdir().unwrap();
    let file = ramp_wav(dir.path(), "r.wav", RATE, 2, 48_000);
    let player = player(|_| {});
    let mut monitor = player.renderer(Target::Monitor);
    let request = loaded(&player, &file);
    player.play(&request).unwrap();
    let mut mono = [9.0; 1_000];
    assert_eq!(monitor.render(&mut mono, 1, RATE), 1);
    // The sides of the fixture cancel out.
    assert!(mono.iter().all(|&s| s == 0.0));
    let mut quad = [9.0; 4_003];
    monitor.render(&mut quad, 4, RATE);
    assert!(quad[400] != 0.0 && quad[401] == -quad[400]);
    assert!(quad[402] == 0.0 && quad[403] == 0.0 && quad[4_000..] == [0.0; 3]);
    monitor.render(&mut quad, 0, RATE);
    assert!(quad.iter().all(|&s| s == 0.0));

    player.stop_all();
    render(&mut monitor, 1_000);
    player.play(&request).unwrap();
    // At half the rate, every other frame.
    let mut out = [0.0; 4_000];
    monitor.render(&mut out, 2, RATE / 2);
    let sample = |i: usize| crate::testing::WavFixture::ramp_value(i) as f32 / 32_768.0;
    for i in 100..2_000 {
        assert!(close(out[i * 2], sample(i * 2)), "{i}");
    }
}

#[test]
fn a_missing_output_or_file_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 4_800);
    let player = player(|_| {});
    let request = loaded(&player, &file);
    assert!(matches!(player.play(&request), Err(PlayError::NoOutput)));
    let _monitor = player.renderer(Target::Monitor);
    let empty = PlayRequest {
        trim_start: Duration::from_secs(1),
        ..request.clone()
    };
    assert!(matches!(player.play(&empty), Err(PlayError::EmptyRange)));
    let missing = PlayRequest {
        file: dir.path().join("nope.wav"),
        ..request.clone()
    };
    assert!(matches!(player.play(&missing), Err(PlayError::File { .. })));
    // Played on the outputs there are.
    player.play(&request).unwrap();
    assert_eq!(player.voices()[0].targets, Targets::Monitor);
}

#[test]
fn a_broken_file_reports_why() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("broken.mp3");
    std::fs::write(&file, "not audio").unwrap();
    let player = player(|_| {});
    let events = player.subscribe();
    let mut monitor = player.renderer(Target::Monitor);
    let id = player.play(&request(&file)).unwrap();
    wait_until("failure", || {
        render(&mut monitor, 100);
        player.voices().is_empty()
    });
    assert!(matches!(finished(&events, id), EndReason::Failed(e) if e.contains("broken.mp3")));
}

#[test]
fn an_output_that_goes_away_or_stalls_ends_its_voices() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 48_000);
    let player = player(|config| config.stall_timeout = Some(Duration::from_millis(50)));
    let events = player.subscribe();
    let request = loaded(&player, &file);
    let mut monitor = player.renderer(Target::Monitor);
    let id = player.play(&request).unwrap();
    render(&mut monitor, 100);
    drop(monitor);
    assert_eq!(finished(&events, id), EndReason::NoOutput);

    // A new renderer takes over, and the old one falls silent.
    let mut old = player.renderer(Target::Monitor);
    let id = player.play(&request).unwrap();
    render(&mut old, 100);
    let mut new = player.renderer(Target::Monitor);
    assert_eq!(finished(&events, id), EndReason::NoOutput);
    assert!(render(&mut old, 100).iter().all(|&s| s == 0.0));
    player.play(&request).unwrap();
    assert!(render(&mut new, 200)[300] == 0.5);

    // Nobody calls the renderer any more.
    let id = player.play(&request).unwrap();
    assert_eq!(finished(&events, id), EndReason::NoOutput);
}

#[test]
fn a_stalled_output_does_not_hold_up_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 480);
    let player = player(|config| config.stall_timeout = Some(Duration::from_millis(500)));
    let request = loaded(&player, &file);
    let mut monitor = player.renderer(Target::Monitor);
    let mut microphone = player.renderer(Target::Microphone);
    let clip = || {
        let stamp = Stamp::of(&file).unwrap();
        player.inner().clips.get(&file, stamp).unwrap()
    };
    let play = |monitor: &mut Renderer| {
        // More than its queue holds; what the microphone does not take must not matter.
        for i in 0..MAX_VOICES * 2 + 50 {
            render(monitor, 1);
            player.play(&request).unwrap();
            assert_eq!(render(monitor, 480)[200], 0.5, "{i}");
        }
    };
    // The microphone has just been made, so it may still start.
    play(&mut monitor);
    thread::sleep(Duration::from_millis(600));
    // Now it counts as not running. What it never took is freed, and it gets nothing new.
    wait_until("ending", || player.voices().is_empty());
    wait_until("freeing", || Arc::strong_count(&clip()) == 2);
    play(&mut monitor);
    assert!(player.voices().is_empty());
    render(&mut monitor, 1);
    player.play(&request).unwrap();
    assert_eq!(player.voices()[0].targets, Targets::Monitor);
    render(&mut monitor, 480);
    let only_others = PlayRequest {
        targets: Targets::Microphone,
        ..request.clone()
    };
    assert!(matches!(
        player.play(&only_others),
        Err(PlayError::NoOutput)
    ));

    // It is back as soon as it renders again.
    assert!(render(&mut microphone, 480).iter().all(|&s| s == 0.0));
    render(&mut monitor, 1);
    player.play(&request).unwrap();
    assert_eq!(player.voices()[0].targets, Targets::Both);
    assert_eq!(render(&mut microphone, 480)[200], 0.5);
}

#[test]
fn a_full_queue_is_an_error_only_without_another_output() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 480);
    let player = player(|_| {});
    let request = loaded(&player, &file);
    let _microphone = player.renderer(Target::Microphone);
    for _ in 0..MAX_VOICES * 2 {
        player.play(&request).unwrap();
    }
    assert!(matches!(
        player.play(&request),
        Err(PlayError::OutputBusy(Target::Microphone))
    ));
    let mut monitor = player.renderer(Target::Monitor);
    player.play(&request).unwrap();
    assert_eq!(render(&mut monitor, 480)[200], 0.5);
}

#[test]
fn a_paused_voice_waits_for_a_stalled_output() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 4_800);
    let player = player(|config| config.stall_timeout = Some(Duration::from_millis(200)));
    let request = loaded(&player, &file);
    let mut monitor = player.renderer(Target::Monitor);
    let id = player.play(&request).unwrap();
    assert!(player.pause(id));
    thread::sleep(Duration::from_millis(400));
    render(&mut monitor, 1);
    assert!(player.resume(id));
    assert_eq!(render(&mut monitor, 480)[200], 0.5);
}

#[test]
fn resuming_never_ends_a_voice() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 480);
    let player = player(|_| {});
    let request = PlayRequest {
        looped: true,
        ..loaded(&player, &file)
    };
    let mut monitor = player.renderer(Target::Monitor);
    let id = player.play(&request).unwrap();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut out = [0.0; 2];
            while !done.load(Ordering::Relaxed) {
                monitor.render(&mut out, 2, RATE);
            }
        });
        // Let the fade reach zero once; then every pause is quickly there again.
        player.pause(id);
        thread::sleep(Duration::from_millis(5));
        player.resume(id);
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until && player.is_voice_active(id) {
            player.pause(id);
            thread::sleep(Duration::from_micros(200));
            player.resume(id);
        }
        done.store(true, Ordering::Relaxed);
    });
    assert!(player.is_voice_active(id));
}

#[test]
fn zero_voices_means_silence_at_any_rate() {
    let dir = tempfile::tempdir().unwrap();
    // One ends right after a block, so that it is only left in the converter's history.
    for frames in [500, 512, 513] {
        let file = constant_wav(dir.path(), "c.wav", 0.5, frames);
        let player = player(|_| {});
        let mut monitor = player.renderer(Target::Monitor);
        player.play(&loaded(&player, &file)).unwrap();
        for (rate, size) in [(44_100, 64), (44_100, 1), (96_000, 7), (22_050, 3)] {
            let mut monitor_calls = 0;
            let mut last = 1;
            while last > 0 {
                let mut out = vec![9.0; size * 2];
                last = monitor.render(&mut out, 2, rate);
                assert!(last > 0 || out.iter().all(|&s| s == 0.0), "{frames} {rate}");
                monitor_calls += 1;
                assert!(monitor_calls < 5_000);
            }
            player.play(&loaded(&player, &file)).unwrap();
            render(&mut monitor, 1);
        }
    }
}

#[test]
fn a_streamed_sound_has_progress_when_its_length_is_known() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 48_000 * 3);
    let player = player(|config| {
        config.memory_limit = Duration::ZERO;
        config.stream_buffer = Duration::from_millis(100);
    });
    let mut monitor = player.renderer(Target::Monitor);
    let mut request = request(&file);
    // A little wrong, as a stated length can be.
    request.duration = Some(Duration::from_millis(3_100));
    player.play(&request).unwrap();
    wait_until("the start", || {
        render(&mut monitor, 480);
        player.voices()[0].position > Duration::ZERO
    });
    let info = player.voices().remove(0);
    assert_eq!(info.duration, request.duration);
    assert!(info.progress().is_some_and(|p| p > 0.0 && p < 0.5));
    wait_until("the end", || {
        render(&mut monitor, 480);
        let voices = player.voices();
        voices.is_empty() || voices[0].duration == Some(Duration::from_secs(3))
    });
}

#[test]
fn progress_is_reported_while_playing() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 48_000);
    let player = player(|_| {});
    let events = player.subscribe();
    let mut monitor = player.renderer(Target::Monitor);
    player.play(&loaded(&player, &file)).unwrap();
    render(&mut monitor, 24_000);
    wait_until("half", || {
        events.try_iter().any(|event| {
            matches!(event, PlayerEvent::Progress(info)
                if info.progress() == Some(0.5) && info.duration == Some(Duration::from_secs(1)))
        })
    });
}

#[test]
fn an_unloaded_short_sound_is_in_memory_the_second_time() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 4_800);
    let player = player(|_| {});
    let _monitor = player.renderer(Target::Monitor);
    player.play(&request(&file)).unwrap();
    wait_until("loading", || player.cached_bytes() == 4_800 * 8);
    player.forget(&file);
    assert_eq!(player.cached_bytes(), 0);
    player.preload(&file);
    wait_until("preloading", || player.cached_bytes() == 4_800 * 8);
}

#[test]
fn dropping_the_player_silences_its_renderers() {
    let dir = tempfile::tempdir().unwrap();
    let file = constant_wav(dir.path(), "c.wav", 0.5, 48_000);
    let player = player(|_| {});
    let mut monitor = player.renderer(Target::Monitor);
    player.play(&loaded(&player, &file)).unwrap();
    render(&mut monitor, 100);
    drop(player);
    assert!(render(&mut monitor, 100).iter().all(|&s| s == 0.0));
    assert_eq!(monitor.render(&mut [0.0; 8], 2, RATE), 0);
}
