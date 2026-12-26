//! Proves that the mix function, the device callbacks and both ends of the ring buffers never touch
//! the heap: once block by block with an [`OfflineMixer`], and once in a running [`AudioEngine`].

use deck_audio::{
    AudioEngine, AudioError, Backend, CaptureSink, ChannelConfig, DeviceId, DeviceInfo, DeviceList,
    DeviceSelection, Direction, Endpoint, EngineConfig, MixId, MixerHandle, OfflineMixer,
    OpenStream, PlaybackFeed, Processor, PushSpec, SPLIT_KEY, Side, SoloScope, SourceConfig,
    StreamRequest, StreamState, TapPoint,
};
use deck_core::media::{AudioFormat, MediaClock};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Counts what the current thread allocates and frees.
struct Counting;

thread_local! {
    static OPERATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    OPERATIONS.with(|operations| operations.set(operations.get() + 1));
}

// SAFETY: every call is passed on unchanged to the system allocator, which upholds the contract.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's obligations are passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        // SAFETY: the caller's obligations are passed on.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller's obligations are passed on.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn operations(body: impl FnOnce()) -> u64 {
    let before = OPERATIONS.with(Cell::get);
    body();
    OPERATIONS.with(Cell::get) - before
}

struct Halve;

impl Processor for Halve {
    fn prepare(&mut self, _: u32, _: u16, _: usize) {}

    fn process(&mut self, samples: &mut [f32]) {
        samples.iter_mut().for_each(|s| *s *= 0.5);
    }
}

const TONE: SourceConfig = SourceConfig::Tone {
    frequency: 440.0,
    level_db: -12.0,
};

/// Changes every parameter now and then.
fn parameters(handle: &MixerHandle, id: deck_audio::ChannelId, step: u32) {
    let on = step / 200 % 2 == 0;
    let db = if on { -3.0 } else { 0.0 };
    match step % 200 {
        11 => handle.set_fader(id, MixId::Stream, db),
        21 => handle.set_muted(id, on),
        31 => handle.set_muted(id, false),
        41 => handle.set_input_gain(id, db),
        51 => handle.set_send_muted(id, MixId::Monitor, on),
        61 => handle.set_mix_fader(MixId::Monitor, db),
        71 => handle.set_mix_muted(MixId::Stream, on),
        81 => handle.set_mix_muted(MixId::Stream, false),
        91 => handle.set_solo_scope(if on {
            SoloScope::Both
        } else {
            SoloScope::Monitor
        }),
        _ => Ok(()),
    }
    .unwrap();
}

#[test]
fn the_counter_works() {
    assert!(operations(|| drop(std::hint::black_box(vec![1u8; 100]))) >= 2);
}

#[test]
fn mixing_never_allocates_or_frees() {
    let mut mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
    let handle = mixer.handle();
    let at = |step: u32| Duration::from_secs(1) + Duration::from_millis(5) * step;

    let tone_channel = handle
        .add_channel(ChannelConfig::new("Tone", TONE))
        .unwrap();
    handle
        .set_processor(tone_channel, Some(Box::new(Halve)))
        .unwrap();
    // One producer per kind of path: resampled and folded, resampled only for drift, and copied.
    let mut producers = Vec::new();
    for spec in [
        PushSpec::live(AudioFormat::new(44_100, 6)),
        PushSpec::live(AudioFormat::MONO_48K),
        PushSpec::fed(AudioFormat::new(22_050, 1)),
        PushSpec::fed(AudioFormat::STEREO_48K),
    ] {
        let id = handle
            .add_channel(ChannelConfig::new("", SourceConfig::push(SPLIT_KEY)))
            .unwrap();
        let halve = Some(Box::new(Halve) as Box<dyn Processor>);
        handle.set_side_processor(id, Side::Others, halve).unwrap();
        producers.push((id, handle.push_source(id, spec).unwrap()));
    }
    let taps = [
        TapPoint::ChannelPreFader(tone_channel),
        TapPoint::ChannelPostFader(producers[0].0, MixId::Stream),
        TapPoint::Mix(MixId::Monitor),
        TapPoint::Mix(MixId::Stream),
    ]
    .map(|point| handle.tap(point).unwrap());

    let samples = vec![0.3f32; 6 * 441];
    let mut total = 0;
    for step in 0..2_000u32 {
        // Every kind of command, spread over the run; made on "another thread", so not counted.
        // Connecting a device is left to the test below.
        parameters(&handle, tone_channel, step);
        match step % 200 {
            30 => handle.set_solo(producers[1].0, true).unwrap(),
            40 => handle.set_solo(producers[1].0, false).unwrap(),
            50 => handle.set_processor(tone_channel, None).unwrap(),
            60 => handle
                .set_processor(tone_channel, Some(Box::new(Halve)))
                .unwrap(),
            70 => handle
                .set_mix_processor(MixId::Stream, Some(Box::new(Halve)))
                .unwrap(),
            80 => {
                let extra = handle
                    .add_channel(ChannelConfig::new("", SourceConfig::push("y")))
                    .unwrap();
                drop(handle.tap(TapPoint::ChannelPreFader(extra)).unwrap());
                handle.remove_channel(extra).unwrap();
            }
            90 => {
                let (id, producer) = &mut producers[0];
                let spec = PushSpec::live(AudioFormat::new(44_100, 6));
                *producer = handle.push_source(*id, spec).unwrap();
            }
            100 => handle.set_source(tone_channel, SourceConfig::None).unwrap(),
            110 => handle.set_source(tone_channel, TONE).unwrap(),
            120 => drop(handle.tap(TapPoint::Mix(MixId::Monitor)).unwrap()),
            _ => {}
        }
        total += operations(|| {
            for (_, producer) in &mut producers {
                let format = producer.format();
                let frames = format.frames_in(Duration::from_millis(5));
                // A pause every now and then takes the reader through all its states.
                if step % 300 < 280 {
                    let frames = frames.min(producer.free_frames());
                    producer.push(&samples[..frames * usize::from(format.channels)]);
                }
            }
            mixer.process(at(step));
        });
        mixer.housekeeping();
        for tap in &taps {
            tap.receiver().drain().for_each(drop);
        }
    }
    assert_eq!(total, 0, "heap operations on the mix thread");
    assert!(handle.meters().stream.peak[0] > 0.0, "it did mix something");
}

/// Devices whose callbacks this test calls itself.
#[derive(Clone, Default)]
struct Bench {
    sinks: Arc<Mutex<HashMap<DeviceId, CaptureSink>>>,
    feeds: Arc<Mutex<HashMap<DeviceId, PlaybackFeed>>>,
}

/// The device's formats: one that is resampled and mapped, one that is not.
const DEVICES: [(&str, Direction, AudioFormat); 4] = [
    ("mic", Direction::Input, AudioFormat::new(44_100, 1)),
    ("line", Direction::Input, AudioFormat::STEREO_48K),
    ("speakers", Direction::Output, AudioFormat::new(44_100, 6)),
    ("cable", Direction::Output, AudioFormat::STEREO_48K),
];

fn device(name: &str) -> DeviceId {
    DeviceId::new(format!("bench:{name}"))
}

struct Close(Bench, DeviceId);

impl Drop for Close {
    fn drop(&mut self) {
        self.0.sinks.lock().unwrap().remove(&self.1);
        self.0.feeds.lock().unwrap().remove(&self.1);
    }
}

impl Backend for Bench {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        let devices = DEVICES.map(|(name, direction, format)| DeviceInfo {
            id: device(name),
            name: name.into(),
            direction,
            is_default: false,
            is_loopback: false,
            format: Some(format),
        });
        Ok(DeviceList(devices.into()))
    }

    fn format(&mut self, id: &DeviceId, _: Direction) -> Result<AudioFormat, AudioError> {
        let known = DEVICES.iter().find(|(name, ..)| device(name) == *id);
        known
            .map(|(_, _, format)| *format)
            .ok_or(AudioError::DeviceNotFound(id.clone()))
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        _: StreamRequest,
        sink: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        self.sinks.lock().unwrap().insert(id.clone(), sink);
        Ok(OpenStream::new(Close(self.clone(), id.clone())))
    }

    fn open_output(
        &mut self,
        id: &DeviceId,
        _: StreamRequest,
        feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        self.feeds.lock().unwrap().insert(id.clone(), feed);
        Ok(OpenStream::new(Close(self.clone(), id.clone())))
    }
}

/// Sits in a mix and counts what the mix thread does between two blocks, which is everything.
struct Probe {
    last: Option<u64>,
    operations: Arc<AtomicU64>,
    blocks: Arc<AtomicU64>,
}

impl Processor for Probe {
    fn prepare(&mut self, _: u32, _: u16, _: usize) {}

    fn process(&mut self, _: &mut [f32]) {
        let now = OPERATIONS.with(Cell::get);
        if let Some(last) = self.last.replace(now) {
            self.operations.fetch_add(now - last, Ordering::Relaxed);
        }
        self.blocks.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn a_running_engine_with_devices_never_allocates_or_frees() {
    let bench = Bench::default();
    let engine = AudioEngine::start_with(EngineConfig::default(), Box::new(bench.clone())).unwrap();
    let handle = engine.handle();
    let probe = Probe {
        last: None,
        operations: Arc::default(),
        blocks: Arc::default(),
    };
    let (mix_operations, blocks) = (probe.operations.clone(), probe.blocks.clone());
    handle
        .set_mix_processor(MixId::Stream, Some(Box::new(probe)))
        .unwrap();

    let by_id = |name| DeviceSelection::Id(device(name));
    let input = |name| SourceConfig::Device {
        device: by_id(name),
    };
    let channels = ["mic", "line"].map(|name| {
        let config = ChannelConfig {
            // Heard in the monitor mix as well.
            monitor: Default::default(),
            ..ChannelConfig::new(name, input(name))
        };
        handle.add_channel(config).unwrap()
    });
    handle
        .select_output(MixId::Monitor, by_id("speakers"))
        .unwrap();
    handle.select_output(MixId::Stream, by_id("cable")).unwrap();
    let tap = handle.tap(TapPoint::Mix(MixId::Stream)).unwrap();
    let endpoints = [
        Endpoint::Channel(channels[0]),
        Endpoint::Channel(channels[1]),
        Endpoint::Mix(MixId::Monitor),
        Endpoint::Mix(MixId::Stream),
    ];
    let start = Instant::now();
    while !endpoints
        .iter()
        .all(|e| matches!(handle.stream_status(*e).state, StreamState::Running { .. }))
    {
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(5));
    }

    let samples = [0.3f32; 960];
    let mut out = [0.0f32; 6 * 480];
    let mut heard = HashMap::from([(device("speakers"), 0.0f32), (device("cable"), 0.0)]);
    let mut calls = [0u32; 2];
    let mut callback_operations = 0;
    for step in 0..400u32 {
        parameters(&handle, channels[0], step);
        match step {
            // Every kind of end is replaced while the others go on.
            100 => handle.set_source(channels[0], input("line")).unwrap(),
            150 => handle.set_source(channels[0], input("mic")).unwrap(),
            200 => handle
                .select_output(MixId::Monitor, DeviceSelection::None)
                .unwrap(),
            250 => handle
                .select_output(MixId::Monitor, by_id("speakers"))
                .unwrap(),
            _ => {}
        }
        let now = MediaClock::now();
        for (id, sink) in bench.sinks.lock().unwrap().iter_mut() {
            let mono = *id == device("mic");
            let samples = if mono {
                &samples[..220]
            } else {
                &samples[..480]
            };
            callback_operations +=
                operations(|| sink.write(samples, now, Duration::from_millis(7), |s| s));
            calls[0] += 1;
        }
        for (id, feed) in bench.feeds.lock().unwrap().iter_mut() {
            let six = *id == device("speakers");
            let out = if six {
                &mut out[..6 * 220]
            } else {
                &mut out[..480]
            };
            callback_operations += operations(|| feed.fill(out, now, Duration::from_millis(5)));
            calls[1] += 1;
            let peak = heard.get_mut(id).unwrap();
            *peak = out.iter().fold(*peak, |a, b| a.max(b.abs()));
        }
        tap.receiver().drain().for_each(drop);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(calls[0] > 400 && calls[1] > 400, "{calls:?}");
    assert!(heard.values().all(|peak| *peak > 0.1), "{heard:?}");
    assert!(blocks.load(Ordering::Relaxed) > 100);
    assert_eq!(callback_operations, 0, "in the device callbacks");
    assert_eq!(
        mix_operations.load(Ordering::Relaxed),
        0,
        "on the mix thread"
    );
}
