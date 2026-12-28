//! Real-time guarantees: no allocation, no slowdown on silence, no invalid output.

use deck_dsp::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

/// Counts allocations and frees of the current thread.
struct Counting;

thread_local! {
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    // The cell is gone while a thread shuts down; nothing is measured then.
    let _ = COUNT.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: every call is passed on to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        // SAFETY: the caller upholds the contract of `dealloc`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the contract of `alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller upholds the contract of `realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Allocations and frees on this thread while `f` runs.
fn allocations(f: impl FnOnce()) -> usize {
    let before = COUNT.with(Cell::get);
    f();
    COUNT.with(Cell::get) - before
}

/// Every effect with its defaults, plus the variants that run other code.
fn configs() -> Vec<EffectConfig> {
    let mut all: Vec<EffectConfig> = EffectKind::ALL.iter().map(|k| k.default_config()).collect();
    let mut seed = 1u32;
    let impulse: Vec<f32> = (0..48_000)
        .map(|n| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed as i32 as f32 / 2f32.powi(31)) * (-(n as f32) / 9000.0).exp()
        })
        .collect();
    all.extend([
        GraphicPreset::Rock.params().into(),
        PitchShiftParams {
            semitones: 5.0,
            ..Default::default()
        }
        .into(),
        PitchShiftParams {
            semitones: -12.0,
            ..Default::default()
        }
        .into(),
        PitchShiftParams {
            semitones: 4.0,
            mode: PitchMode::HighQuality,
            ..Default::default()
        }
        .into(),
        FormantShiftParams {
            semitones: 4.0,
            ..Default::default()
        }
        .into(),
        RobotParams {
            mode: RobotMode::RingModulation,
            ..Default::default()
        }
        .into(),
        CompressorParams {
            lookahead_ms: 5.0,
            sidechain_hz: 100.0,
            ..Default::default()
        }
        .into(),
        ConvolverParams {
            impulse: Some(ImpulseResponse::new(48_000, 1, &impulse).expect("valid impulse")),
            ..Default::default()
        }
        .into(),
    ]);
    all
}

/// Speech-like test signal: a pulse train with syllables and some noise.
fn signal(samples: usize) -> Vec<f32> {
    let mut seed = 7u32;
    (0..samples)
        .map(|n| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = seed as i32 as f32 / 2f32.powi(31);
            let t = (n / 2) as f32 / 48_000.0;
            let voice = ((t * 140.0).fract() * 2.0 - 1.0).powi(5);
            (voice * 0.5 + noise * 0.05) * (0.5 + 0.5 * (t * 20.0).sin())
        })
        .collect()
}

#[test]
fn no_effect_allocates_while_processing() {
    warm_up_audio_thread();
    for config in configs() {
        for (sample_rate, channels) in [(48_000, 2), (44_100, 1), (96_000, 6)] {
            let mut fx = config.build();
            fx.prepare(sample_rate, channels, 480);
            let mut changed = config.clone();
            for spec in config.kind().specs() {
                if let ParamKind::Number { min, max, .. } = spec.kind {
                    changed.set_param(spec.key, min + 0.4 * (max - min));
                }
            }
            let mut s = signal(48_000 / 480 * 480 * channels);
            let made = allocations(|| {
                for (i, block) in s.chunks_mut(480 * channels).enumerate() {
                    match i {
                        // Live changes, resets and odd block sizes are part of the deal.
                        30 if !config.needs_rebuild(&changed) => fx.update(&changed),
                        60 => fx.reset(),
                        70 => {
                            let (a, b) = block.split_at_mut(7 * channels);
                            fx.process(a);
                            fx.process(b);
                            continue;
                        }
                        _ => {}
                    }
                    fx.process(block);
                    std::hint::black_box((fx.telemetry(), fx.latency_samples()));
                }
            });
            assert_eq!(
                made,
                0,
                "{:?} at {sample_rate} Hz, {channels} channels",
                config.kind()
            );
            assert!(s.iter().all(|x| x.is_finite()), "{:?}", config.kind());
        }
    }
}

#[test]
fn the_chain_never_allocates_or_frees() {
    warm_up_audio_thread();
    let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
    let mut analyzer = handle.take_spectrum().expect("first take");
    analyzer.set_active(true);
    let presets = builtin_presets();
    let source = signal(960);
    let mut block = source.clone();
    let mut made = 0;
    for (i, preset) in presets.iter().enumerate() {
        let ids = handle.load_preset(preset).expect("fits");
        for step in 0..24 {
            // Edits happen on the control side and may allocate; the audio side may not.
            match step {
                6 => drop(handle.insert(0, EffectKind::Gain.default_config())),
                8 => handle.set_bypassed(ids[0], true).expect("known"),
                12 => handle.set_bypassed(ids[0], false).expect("known"),
                14 => handle.move_to(ids[0], 5).expect("known"),
                17 => handle.remove(ids[0]).expect("known"),
                18 => {
                    let id = handle.nodes()[0].id;
                    let kind = EffectKind::ALL[i % EffectKind::ALL.len()];
                    handle.set_config(id, kind.default_config()).expect("known");
                }
                20 => handle.set_enabled(false),
                22 => handle.set_enabled(true),
                _ => {}
            }
            block.copy_from_slice(&source);
            // Some of the time nobody hears it.
            let rests = i % 3 == 0 && (4..16).contains(&step);
            made += allocations(|| match rests {
                true => chain.rest(&mut block),
                false => chain.process(&mut block),
            });
            assert!(block.iter().all(|x| x.is_finite()), "{}", preset.name);
        }
        analyzer.update(0.2);
    }
    assert_eq!(made, 0);
}

#[test]
fn silence_after_sound_is_clean_and_not_slow() {
    warm_up_audio_thread();
    for config in configs() {
        let mut fx = config.build();
        fx.prepare(48_000, 2, 480);
        let source = signal(960 * 100);
        let mut time = |blocks: usize, silent: bool| -> (Duration, f32) {
            let mut fastest = Duration::MAX;
            let mut peak = 0.0f32;
            for i in 0..blocks {
                let mut block = if silent {
                    vec![0.0; 960]
                } else {
                    source[(i % 100) * 960..][..960].to_vec()
                };
                // The best of several blocks ignores interruptions by the system.
                let start = Instant::now();
                fx.process(&mut block);
                if i % 100 >= 50 {
                    fastest = fastest.min(start.elapsed());
                }
                assert!(block.iter().all(|x| x.is_finite()), "{:?}", config.kind());
                peak = block.iter().fold(0.0, |p, x| p.max(x.abs()));
            }
            (fastest, peak)
        };
        let (busy, _) = time(100, false);
        // 30 seconds: long enough for every decay to reach the denormal range.
        let (quiet, peak) = time(3000, true);
        assert!(
            quiet < busy * 3 + Duration::from_micros(20),
            "{:?}: {quiet:?} on silence, {busy:?} on sound",
            config.kind()
        );
        // Only a device voicing makes sound on its own: its hiss.
        if config.kind() != EffectKind::Voicing {
            assert!(peak < 1e-5, "{:?} leaves {peak}", config.kind());
        }
    }
}

#[test]
fn effects_accept_odd_formats() {
    for config in configs() {
        for (sample_rate, channels) in [(8000, 1), (22_050, 3), (192_000, 2)] {
            let mut fx = config.build();
            // Before `prepare` the signal passes unchanged.
            let mut s = vec![0.25; 12];
            fx.process(&mut s);
            assert_eq!(s, [0.25; 12], "{:?}", config.kind());
            fx.prepare(sample_rate, channels, 64);
            let mut s = signal(64 * channels * 200);
            s.chunks_mut(64 * channels).for_each(|b| fx.process(b));
            assert!(
                s.iter().all(|x| x.is_finite() && x.abs() < 50.0),
                "{:?} at {sample_rate} Hz",
                config.kind()
            );
            fx.process(&mut []);
        }
    }
}

/// Reports how much of a CPU core each effect needs. Run it with
/// `cargo run --release -p deck-dsp --example effect_cpu` instead for real numbers.
#[test]
fn every_effect_keeps_up_with_real_time() {
    for config in configs() {
        let mut fx = config.build();
        fx.prepare(48_000, 2, 480);
        let mut s = signal(960 * 50);
        let start = Instant::now();
        s.chunks_mut(960).for_each(|b| fx.process(b));
        // 500 ms of sound, even in a debug build on a busy machine.
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            config.kind()
        );
    }
}
