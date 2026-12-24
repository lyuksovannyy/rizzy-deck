//! Changes every setting of every effect while sound plays and listens for clicks.

use deck_dsp::*;

const RATE: usize = 48_000;
/// Blocks before the change, long enough for every effect to settle.
const BEFORE: usize = 40;
const AFTER: usize = 40;

/// A quiet sine; the right channel is a little softer, so stereo effects have something to do.
fn tone(freq: f32) -> Vec<f32> {
    (0..(BEFORE + AFTER) * 480)
        .flat_map(|n| {
            let x = 0.25 * (std::f32::consts::TAU * freq * n as f32 / RATE as f32).sin();
            [x, 0.7 * x]
        })
        .collect()
}

/// Largest step from one sample to the next on either channel.
fn steepest(s: &[f32]) -> f32 {
    s.windows(3)
        .fold(0.0, |top, w| top.max((w[2] - w[0]).abs()))
}

fn play(from: &EffectConfig, to: Option<&EffectConfig>, freq: f32) -> f32 {
    let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
    let id = handle.replace_all(&[from.clone().into()]).expect("fits")[0];
    let mut s = tone(freq);
    for (i, block) in s.chunks_mut(960).enumerate() {
        if let Some(to) = to.filter(|_| i == BEFORE) {
            handle.set_config(id, to.clone()).expect("known");
        }
        chain.process(block);
    }
    steepest(&s[(BEFORE - 1) * 960..])
}

/// Values worth switching between: both ends and the default, or every choice.
fn values(spec: &ParamSpec) -> Vec<f32> {
    match spec.kind {
        ParamKind::Number {
            min, max, default, ..
        } => vec![default, min, max],
        ParamKind::Toggle { .. } => vec![0.0, 1.0],
        ParamKind::Choice { options, .. } => (0..options.len()).map(|i| i as f32).collect(),
    }
}

/// Settings whose change bends the pitch of what is in a delay line, like a tape that changes its
/// speed. That is not a click, but it can be steep.
fn bends_pitch(kind: EffectKind, key: &str) -> bool {
    matches!(
        (kind, key),
        (EffectKind::Delay, "time_ms")
            | (EffectKind::Reverb, "size" | "predelay_ms")
            | (EffectKind::Chorus, "delay_ms" | "depth_ms")
            | (EffectKind::Flanger, "delay_ms" | "depth_ms")
            | (EffectKind::Vibrato, _)
    )
}

/// How much steeper than at both ends the signal may get on the way, as a factor.
fn slack(kind: EffectKind, key: &str) -> f32 {
    match (kind, key) {
        _ if bends_pitch(kind, key) => 8.0,
        // A tone that moves into another band is not compressed there until the attack is over.
        (EffectKind::MultibandCompressor, "crossover1_hz" | "crossover2_hz" | "crossover3_hz") => {
            2.5
        }
        // The resonance between the notches passes over the tone, as it also does without a change.
        (EffectKind::Phaser, "spread") => 2.5,
        _ => 1.5,
    }
}

/// The bitcrusher turns any sound into steps. Their size belongs to the setting, and on the way from
/// one resolution to another there are bigger ones than at either end.
fn is_made_of_steps(kind: EffectKind, key: &str) -> bool {
    kind == EffectKind::Bitcrusher && key != "mix"
}

fn check(kinds: &[EffectKind]) {
    warm_up_audio_thread();
    let mut clicks = Vec::new();
    for kind in kinds {
        let mut base = kind.default_config();
        if let EffectConfig::Convolver(p) = &mut base {
            let decay: Vec<f32> = (0..4800).map(|n| (-(n as f32) / 600.0).exp()).collect();
            p.impulse = Some(ImpulseResponse::new(48_000, 1, &decay).expect("valid"));
        }
        for freq in [200.0, 1000.0] {
            for spec in kind.specs() {
                if is_made_of_steps(*kind, spec.key) {
                    continue;
                }
                let configs: Vec<(f32, EffectConfig)> = values(spec)
                    .into_iter()
                    .map(|v| {
                        let mut config = base.clone();
                        assert!(config.set_param(spec.key, v));
                        (v, config)
                    })
                    .collect();
                let steady: Vec<f32> = configs.iter().map(|(_, c)| play(c, None, freq)).collect();
                for (i, (from, a)) in configs.iter().enumerate() {
                    for (j, (to, b)) in configs.iter().enumerate() {
                        if i == j {
                            continue;
                        }
                        let step = play(a, Some(b), freq);
                        let allowed = slack(*kind, spec.key) * steady[i].max(steady[j]) + 0.004;
                        if step > allowed {
                            clicks.push(format!(
                                "{kind:?} {} {from} -> {to} at {freq} Hz: step {step:.4}, steady \
                                 {:.4} and {:.4}",
                                spec.key, steady[i], steady[j]
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(clicks.is_empty(), "{clicks:#?}");
}

fn kinds(category: impl Fn(EffectCategory) -> bool) -> Vec<EffectKind> {
    let all = EffectKind::ALL.iter().copied();
    all.filter(|k| category(k.category())).collect()
}

#[test]
fn tone_and_utility_settings_do_not_click() {
    check(&kinds(|c| {
        matches!(c, EffectCategory::Tone | EffectCategory::Utility)
    }));
}

#[test]
fn dynamics_settings_do_not_click() {
    check(&kinds(|c| {
        matches!(c, EffectCategory::Dynamics | EffectCategory::Cleanup)
    }));
}

#[test]
fn space_settings_do_not_click() {
    check(&kinds(|c| matches!(c, EffectCategory::Space)));
}

#[test]
fn modulation_settings_do_not_click() {
    check(&kinds(|c| matches!(c, EffectCategory::Modulation)));
}

#[test]
fn voice_settings_do_not_click() {
    check(&kinds(|c| matches!(c, EffectCategory::Voice)));
}

#[test]
fn color_settings_do_not_click() {
    check(&kinds(|c| matches!(c, EffectCategory::Color)));
}
