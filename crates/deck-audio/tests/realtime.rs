//! Proves that the mix function and both ends of the ring buffers never touch the heap.

use deck_audio::{
    ChannelConfig, EngineConfig, MixId, OfflineMixer, Processor, PushSpec, SourceConfig, TapPoint,
};
use deck_core::media::AudioFormat;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Duration;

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

#[test]
fn the_counter_works() {
    assert!(operations(|| drop(std::hint::black_box(vec![1u8; 100]))) >= 2);
}

#[test]
fn mixing_never_allocates_or_frees() {
    let mut mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
    let handle = mixer.handle();
    let at = |step: u32| Duration::from_secs(1) + Duration::from_millis(5) * step;

    let tone = SourceConfig::Tone {
        frequency: 440.0,
        level_db: -12.0,
    };
    let tone_channel = handle
        .add_channel(ChannelConfig::new("Tone", tone))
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
            .add_channel(ChannelConfig::new("", SourceConfig::push("x")))
            .unwrap();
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
        match step % 200 {
            10 => handle.set_fader(tone_channel, MixId::Stream, -3.0).unwrap(),
            20 => handle.set_muted(tone_channel, true).unwrap(),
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
