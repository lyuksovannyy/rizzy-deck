//! `Renderer::render` must not allocate or free, whatever the voices do.

use deck_soundboard::{PlayRequest, Player, PlayerConfig, SoundId, Target};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

thread_local! {
    static CALLS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct Counting;

fn count() {
    // Threads that are ending have no counter, and are not being measured.
    let _ = CALLS.try_with(|calls| calls.set(calls.get().map(|n| n + 1)));
}

// SAFETY: every call is passed on to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller keeps the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        // SAFETY: `pointer` came from `System` through the methods here.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: `pointer` came from `System` through the methods here.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// How often this thread used the allocator during `work`.
fn allocations(work: impl FnOnce()) -> usize {
    CALLS.set(Some(0));
    work();
    CALLS.replace(None).unwrap()
}

fn wav(dir: &Path, name: &str, rate: u32, frames: u32) -> PathBuf {
    let path = dir.join(name);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    for frame in 0..frames {
        let sample = ((frame as f32 * 0.05).sin() * 8_000.0) as i16;
        writer.write_sample(sample).unwrap();
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    path
}

#[test]
fn the_counter_counts() {
    assert_eq!(allocations(|| drop(std::hint::black_box(vec![1u8; 10]))), 2);
    assert_eq!(allocations(|| ()), 0);
}

#[test]
fn rendering_never_touches_the_allocator() {
    let dir = tempfile::tempdir().unwrap();
    let short = wav(dir.path(), "short.wav", 48_000, 3_000);
    let long = wav(dir.path(), "long.wav", 44_100, 44_100 * 4);
    let player = Player::new(PlayerConfig {
        max_voices: 8,
        memory_limit: Duration::from_secs(1),
        progress_interval: Duration::from_millis(5),
        ..PlayerConfig::default()
    })
    .unwrap();
    assert!(player.load(&short).unwrap());
    let mut monitor = player.renderer(Target::Monitor);
    let mut microphone = player.renderer(Target::Microphone);
    let mut out = vec![0.0; 480 * 2];
    let mut heard = 0.0f32;
    let mut most = 0;
    let mut total = 0;
    for round in 0..300u32 {
        let file = if round % 3 == 0 { &long } else { &short };
        let request = PlayRequest {
            looped: round % 5 == 0,
            fade_out: Duration::from_millis(20),
            ..PlayRequest::new(SoundId::new("s"), file)
        };
        // Starts, steals, natural ends, pauses, volume changes and stops, all mixed up.
        if round % 4 == 0 {
            player.play(&request).unwrap();
        }
        match round % 50 {
            10 => drop(player.pause_all()),
            15 => drop(player.resume_all()),
            20 => player.set_master_volume(0.3 + (round % 100) as f32 / 200.0),
            45 => drop(player.stop_all()),
            _ => {}
        }
        // The last rounds use the rate converter.
        let rate = if round > 200 { 44_100 } else { 48_000 };
        total += allocations(|| {
            most = most.max(monitor.render(&mut out, 2, rate));
            heard = out.iter().fold(heard, |peak, s| peak.max(s.abs()));
            microphone.render(&mut out, 2, 48_000);
        });
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(total, 0);
    assert!(most > 2 && heard > 0.1, "{most} voices, peak {heard}");
}
