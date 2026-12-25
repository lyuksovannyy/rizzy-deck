//! Measures the CPU use of every effect for 48 kHz stereo in blocks of 480 frames.
//!
//! `cargo run --release -p deck-dsp --example effect_cpu`

use deck_dsp::*;
use std::time::{Duration, Instant};

const BLOCK: usize = 960;
/// Playing time of one block.
const PERIOD: Duration = Duration::from_millis(10);

fn noise(samples: usize) -> Vec<f32> {
    let mut seed = 7u32;
    (0..samples)
        .map(|n| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let t = (n / 2) as f32 / 48_000.0;
            let voice = ((t * 140.0).fract() * 2.0 - 1.0).powi(5);
            voice * 0.5 + seed as i32 as f32 / 2f32.powi(31) * 0.05
        })
        .collect()
}

fn measure(name: &str, latency: usize, mut process: impl FnMut(&mut [f32])) {
    let source = noise(BLOCK * 100);
    let mut block = vec![0.0; BLOCK];
    let mut times = Vec::with_capacity(1000);
    for i in 0..1100 {
        block.copy_from_slice(&source[(i % 100) * BLOCK..][..BLOCK]);
        let start = Instant::now();
        process(&mut block);
        if i >= 100 {
            times.push(start.elapsed());
        }
    }
    times.sort_unstable();
    let share = |t: Duration| 100.0 * t.as_secs_f64() / PERIOD.as_secs_f64();
    let median = times[times.len() / 2];
    let p99 = times[times.len() * 99 / 100];
    println!(
        "{name:<34} {:>9.1} us {:>7.2} % {:>9.1} us {:>7.1} ms",
        median.as_secs_f64() * 1e6,
        share(median),
        p99.as_secs_f64() * 1e6,
        latency as f64 / 48.0,
    );
}

fn main() {
    warm_up_audio_thread();
    println!(
        "{:<34} {:>12} {:>9} {:>12} {:>10}",
        "effect", "median", "core", "99th", "latency"
    );
    let mut cases: Vec<(String, EffectConfig)> = EffectKind::ALL
        .iter()
        .map(|k| (k.name().to_owned(), k.default_config()))
        .collect();
    let bands = (0..32)
        .map(|i| EqBand::bell(40.0 * 1.2f32.powi(i), 3.0, 2.0))
        .collect();
    let hall: Vec<f32> = noise(96_000 * 2)
        .iter()
        .enumerate()
        .map(|(n, x)| x * (-(n as f32) / 40_000.0).exp())
        .collect();
    let impulse = ImpulseResponse::new(48_000, 2, &hall).ok();
    cases.extend([
        (
            "Equalizer, 32 bands".to_owned(),
            ParametricEqParams {
                bands,
                ..Default::default()
            }
            .into(),
        ),
        (
            "Pitch Shift, low latency, +5".to_owned(),
            PitchShiftParams {
                semitones: 5.0,
                ..Default::default()
            }
            .into(),
        ),
        (
            "Pitch Shift, high quality, +5".to_owned(),
            PitchShiftParams {
                semitones: 5.0,
                mode: PitchMode::HighQuality,
                ..Default::default()
            }
            .into(),
        ),
        (
            "Formant Shift, +4".to_owned(),
            FormantShiftParams {
                semitones: 4.0,
                ..Default::default()
            }
            .into(),
        ),
        (
            "Convolver, 2 s stereo".to_owned(),
            ConvolverParams {
                impulse,
                ..Default::default()
            }
            .into(),
        ),
    ]);
    for (name, config) in &cases {
        let mut fx = config.build();
        fx.prepare(48_000, 2, 480);
        let latency = fx.latency_samples();
        measure(name, latency, |b| fx.process(b));
    }
    println!();
    let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
    measure("Empty chain with meters", 0, |b| chain.process(b));
    for preset in builtin_presets() {
        if handle.load_preset(&preset).is_err() {
            continue;
        }
        chain.process(&mut [0.0; BLOCK]);
        let latency = handle.latency_samples();
        measure(&format!("Preset: {}", preset.name), latency, |b| {
            chain.process(b)
        });
    }
}
