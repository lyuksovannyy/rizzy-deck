//! The mixing math, the routing and the control side, block by block and without devices.

use deck_audio::gain::{MIN_DB, db_to_gain};
use deck_audio::{
    AudioError, AudioEvent, ChannelConfig, ChannelId, EngineConfig, MAX_CHANNELS, MeterPoint,
    MixId, MixerConfig, MixerHandle, OfflineMixer, Processor, PushSource, PushSpec, SoloScope,
    SourceConfig, TapPoint,
};
use deck_core::media::AudioFormat;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const MONITOR: MixId = MixId::Monitor;
const STREAM: MixId = MixId::Stream;

struct Rig {
    mixer: OfflineMixer,
    handle: MixerHandle,
}

impl Rig {
    fn new() -> Self {
        let mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
        let handle = mixer.handle();
        Self { mixer, handle }
    }

    /// Runs long enough for every fade to end.
    fn settle(&mut self) {
        self.run(5);
    }

    fn run(&mut self, blocks: u32) {
        for _ in 0..blocks {
            let now = Duration::from_secs(1) + self.mixer.elapsed();
            self.mixer.process(now);
            self.mixer.housekeeping();
        }
    }

    /// A channel that plays a constant, which makes gains readable.
    fn constant(&mut self, left: f32, right: f32) -> ChannelId {
        let id = self
            .handle
            .add_channel(ChannelConfig::new("", SourceConfig::push("test")))
            .unwrap();
        let spec = PushSpec::fed(AudioFormat::STEREO_48K).with_capacity(Duration::from_secs(5));
        let mut source = self.handle.push_source(id, spec).unwrap();
        let samples: Vec<f32> = [left, right].repeat(4 * 48_000);
        assert_eq!(source.push(&samples), 4 * 48_000);
        id
    }

    /// The last frame of a mix.
    fn level(&self, mix: MixId) -> [f32; 2] {
        let output = self.mixer.output(mix);
        [output[output.len() - 2], output[output.len() - 1]]
    }

    #[track_caller]
    fn expect(&mut self, monitor: [f32; 2], stream: [f32; 2]) {
        self.settle();
        for (mix, wanted) in [(MONITOR, monitor), (STREAM, stream)] {
            let level = self.level(mix);
            assert!(
                level.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 1e-4),
                "{mix:?}: {level:?}, not {wanted:?}"
            );
        }
    }
}

#[test]
fn channels_add_up_with_a_fader_of_their_own_in_each_mix() {
    let mut rig = Rig::new();
    let a = rig.constant(0.2, 0.1);
    let b = rig.constant(0.3, -0.3);
    rig.expect([0.5, -0.2], [0.5, -0.2]);

    let half = -6.0206;
    rig.handle.set_fader(a, STREAM, half).unwrap();
    rig.expect([0.5, -0.2], [0.4, -0.25]);
    rig.handle.set_fader(b, MONITOR, MIN_DB).unwrap();
    rig.expect([0.2, 0.1], [0.4, -0.25]);
    rig.handle.set_input_gain(a, half).unwrap();
    rig.expect([0.1, 0.05], [0.35, -0.275]);
    rig.handle.set_mix_fader(STREAM, half).unwrap();
    rig.expect([0.1, 0.05], [0.175, -0.1375]);
    rig.handle.set_mix_muted(MONITOR, true).unwrap();
    rig.expect([0.0, 0.0], [0.175, -0.1375]);
}

#[test]
fn mute_hear_and_solo_follow_the_two_fader_model() {
    let mut rig = Rig::new();
    let mic = rig.constant(0.1, 0.1);
    let music = rig.constant(0.2, 0.2);

    rig.handle.set_hear_in_monitor(mic, false).unwrap();
    rig.expect([0.2; 2], [0.3; 2]);
    assert!(!rig.handle.channel(mic).unwrap().hear_in_monitor());
    rig.handle.set_hear_in_monitor(mic, true).unwrap();
    rig.handle.set_send_muted(music, STREAM, true).unwrap();
    rig.expect([0.3; 2], [0.1; 2]);
    rig.handle.set_send_muted(music, STREAM, false).unwrap();

    rig.handle.set_solo(mic, true).unwrap();
    rig.expect([0.1; 2], [0.3; 2]);
    rig.handle.set_solo_scope(SoloScope::Both).unwrap();
    rig.expect([0.1; 2], [0.1; 2]);
    rig.handle.set_solo(music, true).unwrap();
    rig.expect([0.3; 2], [0.3; 2]);
    rig.handle.set_solo(mic, false).unwrap();
    rig.handle.set_solo(music, false).unwrap();

    rig.handle.set_muted(mic, true).unwrap();
    rig.expect([0.2; 2], [0.2; 2]);
    // Removing a soloed channel must not leave the others shut out.
    rig.handle.set_solo(mic, true).unwrap();
    rig.expect([0.0; 2], [0.0; 2]);
    rig.handle.remove_channel(mic).unwrap();
    rig.expect([0.2; 2], [0.2; 2]);
}

#[test]
fn a_caller_is_in_the_stream_and_not_in_the_microphone() {
    let mut rig = Rig::new();
    let voice = rig.constant(0.1, 0.1);
    let _caller = rig.constant(0.2, 0.2);
    let microphone = MixId::Microphone;
    rig.settle();
    assert_eq!(
        rig.level(microphone),
        [0.0; 2],
        "pushed audio starts outside"
    );
    rig.handle.set_send_muted(voice, microphone, false).unwrap();
    rig.expect([0.3; 2], [0.3; 2]);
    assert!((rig.level(microphone)[0] - 0.1).abs() < 1e-4);

    // It is as loud as in the stream, whichever of the two is moved.
    for mix in [STREAM, microphone] {
        rig.handle.set_fader(voice, mix, 0.0).unwrap();
        rig.handle.set_fader(voice, mix, -6.0206).unwrap();
        rig.expect([0.3; 2], [0.25; 2]);
        assert!((rig.level(microphone)[0] - 0.05).abs() < 1e-4);
    }
    // Muted for the stream, it can still be heard in the call.
    rig.handle.set_send_muted(voice, STREAM, true).unwrap();
    rig.expect([0.3; 2], [0.2; 2]);
    assert!((rig.level(microphone)[0] - 0.05).abs() < 1e-4);
    assert!(rig.handle.channel(voice).unwrap().to_microphone);
}

/// The user is muted, and sounds go on.
#[test]
fn a_held_voice_leaves_the_microphone_and_nothing_else() {
    let mut rig = Rig::new();
    let voice = rig.constant(0.1, 0.1);
    let sounds = rig.constant(0.2, 0.2);
    let microphone = MixId::Microphone;
    for id in [voice, sounds] {
        rig.handle.set_send_muted(id, microphone, false).unwrap();
    }
    let hears = |rig: &mut Rig, level: f32| {
        rig.expect([0.3; 2], [0.3; 2]);
        let heard = rig.level(microphone)[0];
        assert!((heard - level).abs() < 1e-4, "{heard} instead of {level}");
    };
    hears(&mut rig, 0.3);
    let before = rig.handle.config();
    for _ in 0..2 {
        let seen = rig.handle.config();
        (rig.handle.hold_from_microphone(&seen, Some(&[voice]))).unwrap();
        hears(&mut rig, 0.2);
    }
    assert_eq!(rig.handle.config(), before, "no setting");
    // Neither its send nor another configuration lets it in.
    rig.handle.set_send_muted(voice, microphone, true).unwrap();
    rig.handle.set_send_muted(voice, microphone, false).unwrap();
    hears(&mut rig, 0.2);
    rig.handle.apply_config(before.clone()).unwrap();
    hears(&mut rig, 0.2);
    rig.handle.hold_from_microphone(&before, None).unwrap();
    hears(&mut rig, 0.3);
}

/// Whoever is muted plugs in another microphone.
#[test]
fn a_microphone_that_comes_during_a_mute_is_held_from_its_first_block() {
    let mut rig = Rig::new();
    let microphone = MixId::Microphone;
    let old = rig.constant(0.1, 0.1);
    rig.handle.set_send_muted(old, microphone, false).unwrap();
    let before = rig.handle.config();
    (rig.handle.hold_from_microphone(&before, Some(&[]))).unwrap();
    // One is new, and the other one records a microphone now.
    let input = SourceConfig::default_input();
    let new = ChannelConfig::new("", input.clone());
    assert!(new.to_microphone);
    let new = rig.handle.add_channel(new).unwrap();
    rig.handle.set_source(old, input.clone()).unwrap();
    // Devices are not opened here. What stands for them is held for as long as nobody has looked at it.
    let tone = SourceConfig::Tone {
        frequency: 440.0,
        level_db: 0.0,
    };
    let devices = rig.handle.config();
    for id in [old, new] {
        rig.handle.set_source(id, tone.clone()).unwrap();
    }
    for seen in [&before, &devices] {
        rig.handle.hold_from_microphone(seen, Some(&[])).unwrap();
        for _ in 0..20 {
            rig.run(1);
            let is_silent = |mix| rig.mixer.output(mix).iter().all(|sample| *sample == 0.0);
            assert!(is_silent(microphone));
        }
        assert!(rig.mixer.output(STREAM).iter().any(|s| s.abs() > 0.1));
    }
    // Looked at, and found to be no voice.
    let now = rig.handle.config();
    (rig.handle.hold_from_microphone(&now, Some(&[]))).unwrap();
    rig.settle();
    assert!(rig.mixer.output(microphone).iter().any(|s| s.abs() > 0.1));
    // Without a mute a microphone starts as ever.
    rig.handle.set_source(old, input).unwrap();
    rig.handle.hold_from_microphone(&now, None).unwrap();
    rig.handle.set_source(old, tone).unwrap();
    rig.handle.remove_channel(new).unwrap();
    rig.run(100);
    assert!(rig.mixer.output(microphone).iter().any(|s| s.abs() > 0.1));
}

#[test]
fn linked_faders_move_together() {
    let rig = Rig::new();
    let id = rig
        .handle
        .add_channel(ChannelConfig::new("", SourceConfig::None))
        .unwrap();
    rig.handle.set_fader(id, STREAM, -10.0).unwrap();
    rig.handle.set_linked(id, true).unwrap();
    rig.handle.set_fader(id, MONITOR, -5.0).unwrap();
    let channel = rig.handle.channel(id).unwrap();
    assert_eq!(channel.monitor.gain_db, -5.0);
    assert_eq!(channel.stream.gain_db, -15.0);
    rig.handle.set_fader(id, STREAM, 12.0).unwrap();
    assert_eq!(rig.handle.channel(id).unwrap().monitor.gain_db, 12.0);
}

#[test]
fn every_change_glides() {
    let mut rig = Rig::new();
    let id = rig.constant(0.8, 0.8);
    let mut heard = Vec::new();
    let mut step = |rig: &mut Rig| {
        for _ in 0..4 {
            rig.run(1);
            heard.extend_from_slice(rig.mixer.output(STREAM));
        }
    };
    step(&mut rig);
    rig.handle.set_muted(id, true).unwrap();
    step(&mut rig);
    rig.handle.set_muted(id, false).unwrap();
    step(&mut rig);
    rig.handle.set_fader(id, STREAM, -20.0).unwrap();
    step(&mut rig);
    rig.handle.set_mix_muted(STREAM, true).unwrap();
    step(&mut rig);
    rig.handle.set_mix_muted(STREAM, false).unwrap();
    step(&mut rig);
    rig.handle.remove_channel(id).unwrap();
    step(&mut rig);
    assert_eq!(*heard.last().unwrap(), 0.0);
    let left: Vec<f32> = heard.iter().step_by(2).copied().collect();
    assert!(left.iter().any(|s| *s > 0.79));
    let jump = left.windows(2).map(|w| (w[1] - w[0]).abs());
    assert!(jump.fold(0.0, f32::max) < 0.01);
}

#[test]
fn too_much_is_metered_and_limited_to_full_scale() {
    let mut rig = Rig::new();
    let a = rig.constant(0.9, 0.0);
    rig.constant(0.9, 0.0);
    rig.run(20);
    assert_eq!(rig.level(STREAM), [1.0, 0.0]);
    let meters = rig.handle.meters();
    assert!((meters.stream.peak[0] - 1.8).abs() < 1e-4);
    assert!((meters.stream.rms[0] - 1.8).abs() < 1e-4);
    assert_eq!(meters.stream.peak[1], 0.0);
    assert!(meters.stream.clipped > 0);
    assert_eq!(meters.channels[0].0, a);
    assert!((meters.channels[0].1.peak[0] - 0.9).abs() < 1e-4);
    assert_eq!(meters.channels[0].1.clipped, 0);
}

/// Multiplies, counts, and remembers how it was prepared.
struct Gain {
    factor: f32,
    latency: usize,
    prepared: Option<(u32, u16, usize)>,
    alive: Arc<AtomicUsize>,
}

impl Gain {
    fn new(factor: f32, alive: &Arc<AtomicUsize>) -> Box<Self> {
        alive.fetch_add(1, Ordering::Relaxed);
        Box::new(Self {
            factor,
            latency: 48,
            prepared: None,
            alive: alive.clone(),
        })
    }
}

impl Drop for Gain {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Processor for Gain {
    fn prepare(&mut self, sample_rate: u32, channels: u16, max_block: usize) {
        self.prepared = Some((sample_rate, channels, max_block));
    }

    fn process(&mut self, samples: &mut [f32]) {
        assert_eq!(self.prepared, Some((48_000, 2, 240)));
        assert_eq!(samples.len(), 480);
        samples.iter_mut().for_each(|s| *s *= self.factor);
    }

    fn latency_samples(&self) -> usize {
        self.latency
    }
}

#[test]
fn processors_run_where_they_belong_and_are_dropped_outside_the_mix() {
    let mut rig = Rig::new();
    let alive = Arc::new(AtomicUsize::new(0));
    let id = rig.constant(0.1, 0.1);
    rig.handle
        .set_processor(id, Some(Gain::new(2.0, &alive)))
        .unwrap();
    rig.handle
        .set_mix_processor(STREAM, Some(Gain::new(3.0, &alive)))
        .unwrap();
    rig.expect([0.2; 2], [0.6; 2]);
    assert_eq!(rig.handle.processor_latency(id), Some(48));
    assert_eq!(rig.handle.mix_processor_latency(STREAM), 48);

    // Broken output is silenced instead of poisoning the mix.
    rig.handle
        .set_processor(id, Some(Gain::new(f32::NAN, &alive)))
        .unwrap();
    rig.expect([0.0; 2], [0.0; 2]);
    assert_eq!(alive.load(Ordering::Relaxed), 2, "the first one is gone");
    rig.handle.set_processor(id, None).unwrap();
    rig.handle.set_mix_processor(STREAM, None).unwrap();
    rig.expect([0.1; 2], [0.1; 2]);
    assert_eq!(alive.load(Ordering::Relaxed), 0);
    assert_eq!(rig.handle.processor_latency(id), Some(0));

    rig.handle
        .set_processor(id, Some(Gain::new(1.0, &alive)))
        .unwrap();
    rig.handle.remove_channel(id).unwrap();
    rig.settle();
    assert_eq!(alive.load(Ordering::Relaxed), 0);
}

struct Faulty;

impl Processor for Faulty {
    fn prepare(&mut self, _: u32, _: u16, _: usize) {}

    fn process(&mut self, _: &mut [f32]) {
        panic!("expected by this test");
    }
}

impl Drop for Faulty {
    fn drop(&mut self) {
        panic!("expected by this test, too");
    }
}

#[test]
fn a_processor_that_panics_is_taken_out_and_reported() {
    let mut rig = Rig::new();
    let events = rig.handle.subscribe();
    let id = rig.constant(0.1, 0.1);
    let other = rig.constant(0.2, 0.2);
    rig.handle
        .set_processor(id, Some(Box::new(Faulty)))
        .unwrap();
    rig.handle
        .set_mix_processor(STREAM, Some(Box::new(Faulty)))
        .unwrap();
    rig.expect([0.3; 2], [0.3; 2]);
    let failed: Vec<_> = events.drain().collect();
    let reason = "expected by this test".to_owned();
    for point in [MeterPoint::Channel(id), MeterPoint::Mix(STREAM)] {
        let reason = reason.clone();
        assert!(failed.contains(&AudioEvent::ProcessorFailed { point, reason }));
    }
    assert_eq!(failed.len(), 2);

    // The slot is as good as new.
    let alive = Arc::new(AtomicUsize::new(0));
    rig.handle
        .set_processor(id, Some(Gain::new(2.0, &alive)))
        .unwrap();
    rig.expect([0.4; 2], [0.4; 2]);
    rig.handle.remove_channel(other).unwrap();
    rig.expect([0.2; 2], [0.2; 2]);
}

#[test]
fn commands_take_effect_in_order_and_together() {
    let mut rig = Rig::new();
    let id = rig.constant(1.0, 1.0);
    // More changes than fit into one block's queue would, all before the mixer runs once.
    for i in 0..900 {
        rig.handle.set_fader(id, STREAM, -(i % 60) as f32).unwrap();
    }
    rig.handle.set_fader(id, STREAM, -6.0).unwrap();
    rig.handle.set_fader(id, MONITOR, -12.0).unwrap();
    rig.expect([db_to_gain(-12.0); 2], [db_to_gain(-6.0); 2]);

    // Add, change and remove within one block.
    let ghost = rig
        .handle
        .add_channel(ChannelConfig::new(
            "",
            SourceConfig::Tone {
                frequency: 100.0,
                level_db: 0.0,
            },
        ))
        .unwrap();
    rig.handle.set_solo(ghost, true).unwrap();
    rig.handle.remove_channel(ghost).unwrap();
    rig.expect([db_to_gain(-12.0); 2], [db_to_gain(-6.0); 2]);
    assert!(matches!(
        rig.handle.set_solo(ghost, true),
        Err(AudioError::UnknownChannel(_))
    ));
}

#[test]
fn a_queue_nobody_empties_is_an_error_and_not_a_hang() {
    let rig = Rig::new();
    let result = (0..3_000).try_for_each(|_| rig.handle.set_mix_fader(STREAM, 0.0));
    assert!(matches!(result, Err(AudioError::EngineBusy)));
    let handle = rig.handle.clone();
    drop(rig);
    assert!(matches!(
        handle.set_mix_fader(STREAM, 0.0),
        Err(AudioError::EngineStopped)
    ));
}

#[test]
fn a_configuration_is_applied_and_read_back() {
    let mut rig = Rig::new();
    let kept = rig.constant(0.5, 0.5);
    let dropped = rig.constant(0.25, 0.25);
    let mut config = rig.handle.config();
    config.channels.retain(|channel| channel.id != dropped);
    config.channels[0].stream.gain_db = -6.0206;
    config.channels.insert(
        0,
        ChannelConfig {
            id: ChannelId(77),
            muted: true,
            ..ChannelConfig::new(
                "Tone",
                SourceConfig::Tone {
                    frequency: 440.0,
                    level_db: 0.0,
                },
            )
        },
    );
    config.stream.muted = false;
    rig.handle.apply_config(config.clone()).unwrap();
    // Only the counter for new ids has moved on.
    assert_eq!(rig.handle.config(), config.sanitized());
    assert_eq!(rig.handle.config().next_channel_id, 78);
    // The kept channel goes on playing what was pushed before.
    rig.expect([0.5; 2], [0.25; 2]);

    rig.handle.move_channel(kept, 0).unwrap();
    let order: Vec<_> = rig.handle.config().channels.iter().map(|c| c.id).collect();
    assert_eq!(order, [kept, ChannelId(77)]);
    let order: Vec<_> = rig.handle.meters().channels.iter().map(|c| c.0).collect();
    assert_eq!(order, [kept, ChannelId(77)]);

    rig.handle.apply_config(MixerConfig::default()).unwrap();
    rig.expect([0.0; 2], [0.0; 2]);
}

#[test]
fn the_id_of_a_removed_channel_is_not_given_to_another() {
    let rig = Rig::new();
    let add = || {
        rig.handle
            .add_channel(ChannelConfig::new("", SourceConfig::None))
            .unwrap()
    };
    let (first, second) = (add(), add());
    rig.handle.remove_channel(second).unwrap();
    let third = add();
    assert!(third != first && third != second);
    // Neither after loading an older configuration, nor after a restart.
    rig.handle.remove_channel(third).unwrap();
    rig.handle.apply_config(MixerConfig::default()).unwrap();
    let fourth = add();
    assert!(![first, second, third].contains(&fourth));
    rig.handle.remove_channel(fourth).unwrap();
    let json = serde_json::to_string(&rig.handle.config()).unwrap();
    let restarted = Rig::new();
    let config = serde_json::from_str(&json).unwrap();
    restarted.handle.apply_config(config).unwrap();
    let fifth = restarted
        .handle
        .add_channel(ChannelConfig::new("", SourceConfig::None))
        .unwrap();
    assert!(![first, second, third, fourth].contains(&fifth));
}

#[test]
fn limits_and_misuse_are_errors() {
    let mut rig = Rig::new();
    let handle = rig.handle.clone();
    let id = handle
        .add_channel(ChannelConfig::new("Mic", SourceConfig::default_input()))
        .unwrap();
    let push = |id| handle.push_source(id, PushSpec::live(AudioFormat::STEREO_48K));
    assert!(matches!(push(id), Err(AudioError::NotAPushChannel(_))));
    assert!(matches!(
        push(ChannelId(99)),
        Err(AudioError::UnknownChannel(_))
    ));
    assert!(handle.set_input_gain(id, f32::NAN).is_err());
    handle.set_input_gain(id, 1e9).unwrap();
    assert_eq!(handle.channel(id).unwrap().input_gain_db, 12.0);
    let twin = ChannelConfig {
        id,
        ..ChannelConfig::new("", SourceConfig::None)
    };
    assert!(matches!(
        handle.add_channel(twin),
        Err(AudioError::DuplicateChannel(_))
    ));
    for _ in 1..MAX_CHANNELS {
        handle
            .add_channel(ChannelConfig::new("", SourceConfig::None))
            .unwrap();
    }
    assert!(matches!(
        handle.add_channel(ChannelConfig::new("", SourceConfig::None)),
        Err(AudioError::LimitReached { .. })
    ));
    rig.settle();
    assert!(
        handle
            .tap(TapPoint::ChannelPreFader(ChannelId(999)))
            .is_err()
    );
}

#[test]
fn a_push_source_closes_when_its_channel_moves_on() {
    let mut rig = Rig::new();
    let id = rig
        .handle
        .add_channel(ChannelConfig::new("", SourceConfig::push("soundboard")))
        .unwrap();
    assert_eq!(rig.handle.channel_for_key("soundboard"), Some(id));
    assert_eq!(rig.handle.channel_for_key("other"), None);
    let spec = PushSpec::fed(AudioFormat::STEREO_48K);
    let first = rig.handle.push_source(id, spec).unwrap();
    let mut second = rig.handle.push_source(id, spec).unwrap();
    rig.settle();
    assert!(first.is_closed());
    assert!(!second.is_closed());
    second.push_i16(&[16_384; 960]);
    assert_eq!(second.buffered_frames(), 480);
    rig.run(1);
    assert!(rig.level(STREAM)[0] > 0.4);
    rig.settle();
    assert_eq!(second.buffered_frames(), 0, "played out");
    rig.handle.set_source(id, SourceConfig::None).unwrap();
    rig.settle();
    assert!(second.is_closed());
}

#[test]
fn taps_carry_the_right_signal() {
    let mut rig = Rig::new();
    let id = rig.constant(0.5, 0.5);
    rig.handle.set_fader(id, STREAM, -6.0206).unwrap();
    rig.handle.set_send_muted(id, MONITOR, true).unwrap();
    rig.handle.set_mix_fader(STREAM, -6.0206).unwrap();
    rig.settle();
    let tap = |point| rig.handle.tap(point).unwrap();
    let taps = [
        (tap(TapPoint::ChannelPreFader(id)), 0.5),
        (tap(TapPoint::ChannelPostFader(id, STREAM)), 0.25),
        (tap(TapPoint::ChannelPostFader(id, MONITOR)), 0.0),
        (tap(TapPoint::Mix(STREAM)), 0.125),
        (tap(TapPoint::Mix(MONITOR)), 0.0),
    ];
    rig.run(20);
    for (tap, level) in &taps {
        let chunks: Vec<_> = tap.receiver().drain().collect();
        assert_eq!(chunks.len(), 10);
        for pair in chunks.windows(2) {
            assert_eq!(pair[1].pts() - pair[0].pts(), Duration::from_millis(10));
        }
        assert!(
            chunks
                .iter()
                .flat_map(|chunk| chunk.samples())
                .all(|s| (s - level).abs() < 1e-4)
        );
        assert_eq!(tap.dropped_frames(), 0);
    }
    // Removing the channel ends its taps and no other.
    rig.handle.remove_channel(id).unwrap();
    rig.settle();
    for (tap, _) in &taps[..3] {
        tap.receiver().drain().for_each(drop);
        assert!(tap.receiver().is_disconnected());
    }
    assert!(!taps[3].0.receiver().is_disconnected());
}

#[test]
fn dropped_taps_make_room_for_new_ones() {
    let mut rig = Rig::new();
    for _ in 0..200 {
        let tap = rig.handle.tap(TapPoint::Mix(STREAM)).unwrap();
        rig.run(1);
        drop(tap);
        rig.run(1);
    }
}

/// A live channel that holds back 100 ms, with its producer.
fn slow_channel(rig: &Rig, config: ChannelConfig) -> (ChannelId, PushSource) {
    let id = rig.handle.add_channel(config).unwrap();
    let spec = PushSpec::live(AudioFormat::STEREO_48K).with_margin(Duration::from_millis(100));
    (id, rig.handle.push_source(id, spec).unwrap())
}

/// Mixes blocks on the clock push sources use, feeding `source` along the way.
fn run_live(rig: &mut Rig, blocks: u32, clock: &mut Duration, source: &mut PushSource) {
    for _ in 0..blocks {
        source.push(&[0.1; 480]);
        rig.mixer.process(*clock);
        rig.mixer.housekeeping();
        *clock += Duration::from_millis(5);
        std::thread::sleep(clock.saturating_sub(deck_core::media::MediaClock::now()));
    }
}

/// How much earlier than now the last chunk of a new tap on the stream mix is stamped.
fn stream_delay(rig: &mut Rig, clock: &mut Duration, source: &mut PushSource) -> Duration {
    let tap = rig.handle.tap(TapPoint::Mix(STREAM)).unwrap();
    run_live(rig, 4, clock, source);
    let chunk = tap.receiver().drain().last().unwrap();
    *clock - (chunk.pts() + chunk.duration())
}

#[test]
fn only_live_channels_that_are_heard_delay_a_mix() {
    let push = || ChannelConfig::new("", SourceConfig::push("x"));
    let muted = ChannelConfig {
        muted: true,
        ..push()
    };
    let mut kept_out = push();
    kept_out.stream.muted = true;
    let mut turned_down = push();
    turned_down.stream.gain_db = MIN_DB;
    let mut no_input = push();
    no_input.input_gain_db = MIN_DB;
    for config in [muted, kept_out, turned_down, no_input] {
        let mut rig = Rig::new();
        rig.constant(0.1, 0.1);
        let mut clock = deck_core::media::MediaClock::now();
        let (_, mut source) = slow_channel(&rig, config);
        run_live(&mut rig, 40, &mut clock, &mut source);
        let delay = stream_delay(&mut rig, &mut clock, &mut source);
        assert_eq!(delay, Duration::ZERO);
    }

    let mut rig = Rig::new();
    let mut clock = deck_core::media::MediaClock::now();
    let (id, mut source) = slow_channel(&rig, push());
    let recording = rig.handle.tap(TapPoint::Mix(STREAM)).unwrap();
    run_live(&mut rig, 40, &mut clock, &mut source);
    let delay = stream_delay(&mut rig, &mut clock, &mut source);
    assert!(delay > Duration::from_millis(100), "{delay:?}");

    // Shut out by solo, it no longer counts for a new recording, and does not disturb a running one.
    recording.receiver().drain().for_each(drop);
    let other = rig.constant(0.1, 0.1);
    rig.handle.set_solo_scope(SoloScope::Both).unwrap();
    rig.handle.set_solo(other, true).unwrap();
    run_live(&mut rig, 5, &mut clock, &mut source);
    let delay = stream_delay(&mut rig, &mut clock, &mut source);
    assert_eq!(delay, Duration::ZERO);
    rig.handle.set_solo(other, false).unwrap();
    rig.handle.remove_channel(id).unwrap();
    run_live(&mut rig, 5, &mut clock, &mut source);
    let delay = stream_delay(&mut rig, &mut clock, &mut source);
    assert_eq!(delay, Duration::ZERO, "removed");
    let chunks: Vec<_> = recording.receiver().drain().collect();
    assert!(chunks.len() > 5);
    for pair in chunks.windows(2) {
        assert_eq!(pair[1].pts() - pair[0].pts(), pair[0].duration());
    }
}

#[test]
fn pushing_one_block_per_block_plays_without_a_gap() {
    for rate in [48_000, 24_000] {
        let mut rig = Rig::new();
        let id = rig
            .handle
            .add_channel(ChannelConfig::new("", SourceConfig::push("x")))
            .unwrap();
        let spec = PushSpec::fed(AudioFormat::new(rate, 1));
        let mut source = rig.handle.push_source(id, spec).unwrap();
        let samples = vec![0.5; rate as usize / 200];
        for block in 0..100 {
            assert_eq!(source.push(&samples), samples.len());
            rig.run(1);
            let output = rig.mixer.output(STREAM);
            assert!(block < 5 || output.iter().all(|s| (s - 0.5).abs() < 1e-3));
        }
        assert_eq!(source.underruns(), 0);
        rig.run(1);
        assert_eq!(source.underruns(), 1);
    }
}

/// A processor that makes a sound of its own, as the player of the soundboard does.
struct Plays(f32);

impl Processor for Plays {
    fn prepare(&mut self, _: u32, _: u16, _: usize) {}

    fn process(&mut self, samples: &mut [f32]) {
        samples.iter_mut().for_each(|sample| *sample += self.0);
    }
}

/// The channel for the routes keeps a level and a mute, and nothing done to it touches the mixes.
#[test]
fn the_channel_of_the_routes_changes_no_mix() {
    use deck_audio::ROUTES_KEY;
    let mut rig = Rig::new();
    rig.constant(0.5, 0.5);
    let id = (rig.handle)
        .add_channel(ChannelConfig::new("Routes", SourceConfig::push(ROUTES_KEY)))
        .unwrap();
    rig.handle.set_solo(id, true).unwrap();
    rig.handle.set_linked(id, false).unwrap();
    rig.handle
        .set_send_muted(id, MixId::Microphone, false)
        .unwrap();
    rig.handle.set_send_muted(id, MONITOR, true).unwrap();
    rig.handle.set_muted(id, true).unwrap();
    for (mix, db) in [(STREAM, -3.3), (MONITOR, 0.7)] {
        rig.handle.set_fader(id, mix, db).unwrap();
        let channel = rig.handle.channel(id).unwrap();
        assert_eq!((channel.monitor.gain_db, channel.stream.gain_db), (db, db));
        assert!(channel.muted && !channel.solo && channel.linked && !channel.to_microphone);
        assert!(!channel.monitor.muted && !channel.stream.muted);
    }
    rig.expect([0.5; 2], [0.5; 2]);

    rig.handle.set_hidden(id, true).unwrap();
    let config = rig.handle.config();
    assert!(config.channel(id).unwrap().hidden);
    // What is saved is what is there.
    assert_eq!(config.clone().sanitized(), config);
}

/// Whatever is set, the user never hears what is for others, nor the other way round.
#[test]
fn a_split_channel_has_one_sound_for_the_user_and_one_for_others() {
    use deck_audio::{SPLIT_KEY, Side};
    let mut rig = Rig::new();
    let mut channel = ChannelConfig::new("", SourceConfig::push(SPLIT_KEY));
    channel.to_microphone = true;
    let id = rig.handle.add_channel(channel).unwrap();
    let play = |rig: &Rig, side, level| {
        let processor: Box<dyn Processor> = Box::new(Plays(level));
        (rig.handle.set_side_processor(id, side, Some(processor))).unwrap();
    };
    let hears = |rig: &mut Rig, [monitor, stream, microphone]: [f32; 3]| {
        rig.expect([monitor; 2], [stream; 2]);
        let level = rig.level(MixId::Microphone)[0];
        assert!((level - microphone).abs() < 1e-4, "{level}");
    };
    play(&rig, Side::Others, 0.5);
    hears(&mut rig, [0.0, 0.5, 0.5]);
    play(&rig, Side::User, 0.25);
    hears(&mut rig, [0.25, 0.5, 0.5]);
    play(&rig, Side::Others, 0.0);
    hears(&mut rig, [0.25, 0.0, 0.0]);
    play(&rig, Side::Others, 0.5);

    // The faders and mutes act on their mix alone.
    let half = -6.0206;
    rig.handle.set_fader(id, MONITOR, half).unwrap();
    hears(&mut rig, [0.125, 0.5, 0.5]);
    rig.handle.set_fader(id, STREAM, half).unwrap();
    hears(&mut rig, [0.125, 0.25, 0.25]);
    rig.handle.set_send_muted(id, MONITOR, true).unwrap();
    hears(&mut rig, [0.0, 0.25, 0.25]);
    (rig.handle.set_send_muted(id, MixId::Microphone, true)).unwrap();
    hears(&mut rig, [0.0, 0.25, 0.0]);
    rig.handle.set_send_muted(id, STREAM, true).unwrap();
    rig.handle.set_send_muted(id, MONITOR, false).unwrap();
    hears(&mut rig, [0.125, 0.0, 0.0]);
    rig.handle.set_send_muted(id, STREAM, false).unwrap();

    // Each side has its level and can be recorded.
    let taps = [TapPoint::ChannelForUser(id), TapPoint::ChannelPreFader(id)];
    let taps = taps.map(|point| rig.handle.tap(point).unwrap());
    rig.run(20);
    for (tap, level) in taps.iter().zip([0.25, 0.5]) {
        let chunk = tap.receiver().try_iter().last().unwrap();
        assert_eq!(chunk.samples()[0], level);
    }
    let meters = rig.handle.meters();
    assert_eq!(meters.channels[0].1.peak[0], 0.25);
    assert_eq!(meters.others[0].1.peak[0], 0.5);

    rig.handle.set_muted(id, true).unwrap();
    hears(&mut rig, [0.0; 3]);
    rig.handle.set_muted(id, false).unwrap();

    // With another source it is a channel like any other.
    (rig.handle.set_source(id, SourceConfig::push("other"))).unwrap();
    hears(&mut rig, [0.125, 0.125, 0.0]);
    assert!(rig.handle.meters().others.is_empty());
}

/// A side is muted like a whole channel: its taps are silent, and it comes back as it was.
#[test]
fn a_side_of_a_split_channel_is_muted_like_a_whole_one() {
    use deck_audio::{SPLIT_KEY, Side};
    let channel = ChannelConfig {
        to_microphone: false,
        ..ChannelConfig::new("", SourceConfig::push(SPLIT_KEY))
    };
    let mut rig = Rig::new();
    let id = rig.handle.add_channel(channel).unwrap();
    // What the taps before the faders have, and the three mixes.
    let hears = |rig: &mut Rig, taps: [f32; 2], mixes: [f32; 3]| {
        let points = [TapPoint::ChannelForUser(id), TapPoint::ChannelPreFader(id)];
        let points = points.map(|point| rig.handle.tap(point).unwrap());
        rig.run(20);
        let last = points.map(|tap| tap.receiver().try_iter().last().unwrap().samples()[0]);
        assert_eq!(last, taps);
        assert_eq!(MixId::ALL.map(|mix| rig.level(mix)[0]), mixes);
    };
    let play = |rig: &Rig| {
        for (side, level) in [(Side::User, 0.25), (Side::Others, 0.5)] {
            let processor: Box<dyn Processor> = Box::new(Plays(level));
            (rig.handle.set_side_processor(id, side, Some(processor))).unwrap();
        }
    };
    play(&rig);
    hears(&mut rig, [0.25, 0.5], [0.25, 0.5, 0.0]);
    let handle = rig.handle.clone();
    handle.set_side_muted(id, Side::Others, true).unwrap();
    handle.set_side_muted(id, Side::Others, true).unwrap();
    hears(&mut rig, [0.25, 0.0], [0.25, 0.0, 0.0]);
    // Also in another mixer.
    let config = handle.config();
    let muted = std::mem::replace(&mut rig, Rig::new());
    drop(muted);
    rig.handle.apply_config(config.clone()).unwrap();
    assert_eq!(rig.handle.config().channels, config.channels);
    let handle = rig.handle.clone();
    play(&rig);
    hears(&mut rig, [0.25, 0.0], [0.25, 0.0, 0.0]);
    handle.set_side_muted(id, Side::User, true).unwrap();
    hears(&mut rig, [0.0; 2], [0.0; 3]);
    // Muted as a whole meanwhile, it comes back as it was.
    handle.set_muted(id, true).unwrap();
    handle.set_muted(id, false).unwrap();
    hears(&mut rig, [0.0; 2], [0.0; 3]);
    handle.set_side_muted(id, Side::User, false).unwrap();
    hears(&mut rig, [0.25, 0.0], [0.25, 0.0, 0.0]);
    handle.set_side_muted(id, Side::Others, false).unwrap();
    hears(&mut rig, [0.25, 0.5], [0.25, 0.5, 0.0]);

    // Let into one mix, it is not muted, and is in no other mix because of that.
    handle.set_side_muted(id, Side::Others, true).unwrap();
    handle.set_send_muted(id, MixId::Microphone, false).unwrap();
    hears(&mut rig, [0.25, 0.5], [0.25, 0.0, 0.5]);
    assert!(handle.channel(id).unwrap().muted_sides.is_empty());
    // Taken out of a mix meanwhile, it stays out.
    handle.set_side_muted(id, Side::Others, true).unwrap();
    (handle.set_send_muted(id, MixId::Microphone, true)).unwrap();
    handle.set_side_muted(id, Side::Others, false).unwrap();
    hears(&mut rig, [0.25, 0.5], [0.25, 0.0, 0.0]);
}

/// What is pushed into a split channel is for everybody.
#[test]
fn a_split_channel_takes_pushed_sound_for_both_sides() {
    let mut rig = Rig::new();
    let channel = ChannelConfig::new("", SourceConfig::push(deck_audio::SPLIT_KEY));
    let id = rig.handle.add_channel(channel).unwrap();
    let spec = PushSpec::fed(AudioFormat::STEREO_48K).with_capacity(Duration::from_secs(5));
    let mut source = rig.handle.push_source(id, spec).unwrap();
    source.push(&[0.5, 0.25].repeat(48_000));
    rig.expect([0.5, 0.25], [0.5, 0.25]);
}
