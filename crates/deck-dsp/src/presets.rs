//! Chain presets: the built-in library and helpers for the user's own.

use crate::chain::{ChainSlot, ProcessSpec};
use crate::config::*;
use deck_core::fs::{FsError, load_json, save_json};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where a preset is offered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetCategory {
    /// Makes a microphone sound better.
    Microphone,
    /// Changes the voice into something else.
    Voice,
    /// Saved by the user.
    #[default]
    User,
}

/// A named effect chain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChainPreset {
    /// Name for the UI.
    pub name: String,
    /// One sentence about the sound.
    #[serde(default)]
    pub description: String,
    /// Where the preset is offered.
    #[serde(default)]
    pub category: PresetCategory,
    /// The effects in order.
    pub effects: Vec<ChainSlot>,
}

/// A user preset that could not be saved or removed.
#[derive(Debug, thiserror::Error)]
pub enum PresetError {
    /// The name has no letter or digit, so no file can be named after it.
    #[error("a preset name needs at least one letter or digit")]
    BadName,
    /// Too many other presets already use file names made from this name.
    #[error("too many presets are called {0}; choose another name")]
    NameTaken(String),
    /// Reading or writing the file failed.
    #[error(transparent)]
    File(#[from] FsError),
    /// The directory could not be read, or a file could not be removed.
    #[error("cannot access {path}: {source}")]
    Access {
        /// The directory or file.
        path: PathBuf,
        /// What the system said.
        source: std::io::Error,
    },
}

/// Most presets whose names lead to the same file name.
const MAX_SAME_NAME: u32 = 1000;

/// The result of [`load_presets`].
#[derive(Debug, Default)]
pub struct LoadedPresets {
    /// Every readable preset with its file, sorted by name.
    pub presets: Vec<(PathBuf, ChainPreset)>,
    /// Files that are not valid presets.
    pub errors: Vec<FsError>,
}

impl ChainPreset {
    /// Creates a user preset, for example from [`ChainHandle::slots`](crate::ChainHandle::slots).
    pub fn new(name: impl Into<String>, effects: Vec<ChainSlot>) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            category: PresetCategory::User,
            effects,
        }
    }

    /// How much later a sound comes out of a chain with this preset. It makes every effect for that, so do
    /// not ask while drawing.
    pub fn latency(&self, spec: ProcessSpec) -> Duration {
        let effects = self.effects.iter().filter(|slot| !slot.bypassed);
        let frames: usize = effects
            .map(|slot| {
                let mut effect = slot.effect.clone().clamped().build();
                effect.prepare(spec.sample_rate, spec.channels, spec.max_block);
                effect.latency_samples()
            })
            .sum();
        Duration::from_secs_f64(frames as f64 / f64::from(spec.sample_rate.max(1)))
    }

    /// File name without extension: lowercase letters and digits, words joined by dashes.
    fn slug(&self) -> Option<String> {
        let mut slug = String::new();
        for c in self.name.chars().flat_map(char::to_lowercase).take(64) {
            if c.is_alphanumeric() {
                slug.push(c);
            } else if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
        }
        let slug = slug.trim_end_matches('-').to_owned();
        if slug.is_empty() {
            return None;
        }
        // Windows keeps these names for devices.
        let device = matches!(slug.as_str(), "con" | "prn" | "aux" | "nul")
            || (slug.len() == 4
                && (slug.starts_with("com") || slug.starts_with("lpt"))
                && slug.ends_with(|c: char| c.is_ascii_digit()));
        Some(if device {
            format!("{slug}-preset")
        } else {
            slug
        })
    }

    /// Saves the preset as `<name>.json` in `dir` and returns the path.
    ///
    /// A preset of the same name is replaced. If another name leads to the same file name, a number
    /// is added. A file of that name that is not a valid preset is left alone in the same way.
    pub fn save(&self, dir: &Path) -> Result<PathBuf, PresetError> {
        let slug = self.slug().ok_or(PresetError::BadName)?;
        for number in 1..=MAX_SAME_NAME {
            let path = if number == 1 {
                dir.join(format!("{slug}.json"))
            } else {
                dir.join(format!("{slug}-{number}.json"))
            };
            match load_json::<Self>(&path) {
                Ok(other) if other.name != self.name => continue,
                Err(FsError::ParseJson { .. }) => continue,
                // What cannot be read cannot be judged, and the next name would fail the same way.
                Err(e) if !e.is_not_found() => return Err(e.into()),
                _ => {}
            }
            save_json(&path, self)?;
            return Ok(path);
        }
        Err(PresetError::NameTaken(self.name.clone()))
    }

    /// Loads one preset and brings its values into range.
    pub fn load(path: &Path) -> Result<Self, FsError> {
        let mut preset: Self = load_json(path)?;
        for slot in &mut preset.effects {
            slot.effect = slot.effect.clone().clamped();
        }
        Ok(preset)
    }
}

/// Loads every `.json` preset in `dir`. A missing directory is an empty library; a broken file is
/// reported and does not hide the others.
pub fn load_presets(dir: &Path) -> Result<LoadedPresets, PresetError> {
    let access = |source| PresetError::Access {
        path: dir.to_owned(),
        source,
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LoadedPresets::default()),
        Err(e) => return Err(access(e)),
    };
    let mut loaded = LoadedPresets::default();
    for entry in entries {
        let path = entry.map_err(access)?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        match ChainPreset::load(&path) {
            Ok(preset) => loaded.presets.push((path, preset)),
            Err(e) => {
                log::warn!("skipping effect preset: {e}");
                loaded.errors.push(e);
            }
        }
    }
    loaded
        .presets
        .sort_by_cached_key(|(_, p)| p.name.to_lowercase());
    Ok(loaded)
}

/// Deletes a preset file returned by [`load_presets`] or [`ChainPreset::save`].
pub fn delete_preset(path: &Path) -> Result<(), PresetError> {
    std::fs::remove_file(path).map_err(|source| PresetError::Access {
        path: path.to_owned(),
        source,
    })
}

/// Every built-in preset: microphones first, then voices.
pub fn builtin_presets() -> Vec<ChainPreset> {
    let mut all = microphone_presets();
    all.extend(voice_presets());
    all
}

fn preset(
    category: PresetCategory,
    name: &str,
    description: &str,
    effects: Vec<ChainSlot>,
) -> ChainPreset {
    ChainPreset {
        name: name.to_owned(),
        description: description.to_owned(),
        category,
        effects,
    }
}

// Short builders for the library below.

fn eq(bands: &[EqBand]) -> ChainSlot {
    ParametricEqParams {
        bands: bands.to_vec(),
        ..Default::default()
    }
    .into()
}

fn denoise(strength: f32) -> ChainSlot {
    NoiseSuppressionParams {
        strength,
        ..Default::default()
    }
    .into()
}

fn compress(threshold_db: f32, ratio: f32, makeup_db: f32) -> ChainSlot {
    CompressorParams {
        threshold_db,
        ratio,
        makeup_db,
        sidechain_hz: 90.0,
        ..Default::default()
    }
    .into()
}

fn de_ess(threshold_db: f32) -> ChainSlot {
    DeEsserParams {
        threshold_db,
        ..Default::default()
    }
    .into()
}

fn limit() -> ChainSlot {
    LimiterParams::default().into()
}

fn gate(threshold_db: f32) -> ChainSlot {
    GateParams {
        threshold_db,
        ..Default::default()
    }
    .into()
}

fn pitch(semitones: f32) -> ChainSlot {
    PitchShiftParams {
        semitones,
        ..Default::default()
    }
    .into()
}

/// Pitch and formants set apart from each other.
fn morph(semitones: f32, formant_semitones: f32) -> ChainSlot {
    PitchShiftParams {
        semitones,
        formant_semitones,
        mode: PitchMode::HighQuality,
        preserve_formants: true,
        ..Default::default()
    }
    .into()
}

fn room(decay_s: f32, size: f32, damping: f32, wet: f32) -> ChainSlot {
    ReverbParams {
        decay_s,
        size,
        damping,
        wet,
        ..Default::default()
    }
    .into()
}

fn echo(time_ms: f32, feedback: f32, wet: f32) -> ChainSlot {
    DelayParams {
        time_ms,
        feedback,
        wet,
        ..Default::default()
    }
    .into()
}

fn drive(kind: DistortionKind, drive_db: f32, output_db: f32, mix: f32) -> ChainSlot {
    DistortionParams {
        kind,
        drive_db,
        output_db,
        mix,
        ..Default::default()
    }
    .into()
}

fn ring(freq_hz: f32, mix: f32) -> ChainSlot {
    RobotParams {
        mode: RobotMode::RingModulation,
        freq_hz,
        mix,
    }
    .into()
}

fn monotone(freq_hz: f32) -> ChainSlot {
    RobotParams {
        freq_hz,
        ..Default::default()
    }
    .into()
}

fn device(style: VoicingStyle, noise_db: f32) -> ChainSlot {
    VoicingParams {
        style,
        noise_db,
        ..Default::default()
    }
    .into()
}

fn low_pass(freq_hz: f32, q: f32, slope: FilterSlope) -> ChainSlot {
    FilterParams {
        kind: FilterKind::LowPass,
        freq_hz,
        q,
        slope,
        ..Default::default()
    }
    .into()
}

fn crush(bits: f32, rate_hz: f32, mix: f32) -> ChainSlot {
    BitcrusherParams { bits, rate_hz, mix }.into()
}

/// Built-in presets that improve a microphone.
pub fn microphone_presets() -> Vec<ChainPreset> {
    let mic =
        |name, description, effects| preset(PresetCategory::Microphone, name, description, effects);
    vec![
        mic(
            "Broadcast Voice",
            "Deep, dense and close, like a radio host.",
            vec![
                denoise(85.0),
                eq(&[
                    EqBand::high_pass(75.0),
                    EqBand::low_shelf(160.0, 3.5),
                    EqBand::bell(350.0, -3.0, 1.2),
                    EqBand::bell(3500.0, 2.5, 0.9),
                    EqBand::high_shelf(10_000.0, 2.0),
                ]),
                compress(-26.0, 4.0, 7.0),
                de_ess(-28.0),
                limit(),
            ],
        ),
        mic(
            "Podcast",
            "Clear and even speech at a constant loudness.",
            vec![
                denoise(80.0),
                eq(&[
                    EqBand::high_pass(80.0),
                    EqBand::bell(300.0, -2.0, 1.0),
                    EqBand::bell(4000.0, 2.0, 0.8),
                ]),
                compress(-24.0, 3.0, 3.0),
                de_ess(-30.0),
                AutoGainParams {
                    target_lufs: -16.0,
                    ..Default::default()
                }
                .into(),
                limit(),
            ],
        ),
        mic(
            "Noise-Free",
            "Removes fans, keyboards and street noise and is silent between words.",
            vec![
                eq(&[EqBand::high_pass(80.0)]),
                NoiseSuppressionParams {
                    voice_threshold: 60.0,
                    grace_ms: 300.0,
                    ..Default::default()
                }
                .into(),
                limit(),
            ],
        ),
        mic(
            "De-Ess",
            "Softens sharp S sounds and nothing else.",
            vec![
                DeEsserParams {
                    threshold_db: -36.0,
                    ratio: 6.0,
                    ..Default::default()
                }
                .into(),
            ],
        ),
        mic(
            "Warm",
            "Fuller low end and gentle highs for thin microphones.",
            vec![
                denoise(70.0),
                eq(&[
                    EqBand::high_pass(60.0),
                    EqBand::low_shelf(220.0, 4.0),
                    EqBand::bell(2800.0, -1.5, 0.9),
                    EqBand::high_shelf(8000.0, -2.5),
                ]),
                drive(DistortionKind::Tube, 6.0, -2.0, 25.0),
                compress(-22.0, 2.5, 3.0),
                limit(),
            ],
        ),
        mic(
            "Bright",
            "Presence and air for dull microphones.",
            vec![
                denoise(75.0),
                eq(&[
                    EqBand::high_pass(100.0),
                    EqBand::bell(280.0, -3.0, 1.0),
                    EqBand::bell(4500.0, 3.5, 0.8),
                    EqBand::high_shelf(9000.0, 3.5),
                ]),
                ExciterParams {
                    amount: 15.0,
                    ..Default::default()
                }
                .into(),
                compress(-22.0, 2.5, 2.0),
                de_ess(-30.0),
                limit(),
            ],
        ),
        mic(
            "Gaming Headset Fix",
            "Makes a cheap boom microphone sound less boxy and nasal.",
            vec![
                denoise(100.0),
                eq(&[
                    EqBand::high_pass(110.0),
                    EqBand::low_shelf(200.0, 4.0),
                    EqBand::bell(500.0, -4.0, 1.2),
                    EqBand::bell(1100.0, -3.0, 1.8),
                    EqBand::bell(3200.0, 2.5, 1.0),
                    EqBand::high_shelf(7000.0, 4.0),
                ]),
                compress(-26.0, 4.0, 6.0),
                de_ess(-28.0),
                limit(),
            ],
        ),
        mic(
            "Laptop Microphone Fix",
            "Reduces room sound and fan noise and adds body.",
            vec![
                denoise(100.0),
                ExpanderParams {
                    threshold_db: -38.0,
                    range_db: -18.0,
                    ..Default::default()
                }
                .into(),
                eq(&[
                    EqBand::high_pass(130.0),
                    EqBand::low_shelf(260.0, 5.0),
                    EqBand::bell(800.0, -3.5, 1.0),
                    EqBand::bell(3000.0, 2.0, 1.0),
                ]),
                compress(-28.0, 4.0, 8.0),
                limit(),
            ],
        ),
        mic(
            "Streaming",
            "Loud and controlled, stays clear over game sound.",
            vec![
                denoise(90.0),
                eq(&[
                    EqBand::high_pass(90.0),
                    EqBand::bell(350.0, -2.5, 1.0),
                    EqBand::bell(3800.0, 3.0, 0.9),
                    EqBand::high_shelf(10_000.0, 1.5),
                ]),
                MultibandCompressorParams {
                    band1_gain_db: 2.0,
                    band2_gain_db: 3.0,
                    band3_gain_db: 4.0,
                    band4_gain_db: 4.0,
                    ..Default::default()
                }
                .into(),
                de_ess(-26.0),
                limit(),
            ],
        ),
        mic(
            "Voice Chat",
            "Low latency and constant volume for calls.",
            vec![
                eq(&[EqBand::high_pass(100.0), EqBand::bell(3000.0, 2.0, 0.8)]),
                gate(-50.0),
                compress(-28.0, 4.0, 8.0),
                limit(),
            ],
        ),
        mic(
            "Loud Room",
            "Keeps background voices and speakers out.",
            vec![
                eq(&[EqBand::high_pass(120.0)]),
                NoiseSuppressionParams {
                    voice_threshold: 80.0,
                    grace_ms: 180.0,
                    ..Default::default()
                }
                .into(),
                ExpanderParams {
                    threshold_db: -34.0,
                    ratio: 3.0,
                    ..Default::default()
                }
                .into(),
                compress(-22.0, 3.0, 4.0),
                limit(),
            ],
        ),
        mic(
            "Singing",
            "Smooth compression and a little hall.",
            vec![
                eq(&[
                    EqBand::high_pass(85.0),
                    EqBand::bell(250.0, -1.5, 1.0),
                    EqBand::high_shelf(9000.0, 2.5),
                ]),
                compress(-20.0, 3.0, 3.0),
                de_ess(-26.0),
                room(1.6, 55.0, 40.0, 16.0),
                limit(),
            ],
        ),
        mic(
            "Late Night",
            "Quiet talking becomes loud and close.",
            vec![
                denoise(90.0),
                eq(&[
                    EqBand::high_pass(70.0),
                    EqBand::low_shelf(180.0, 3.0),
                    EqBand::high_shelf(6000.0, 2.0),
                ]),
                compress(-38.0, 5.0, 16.0),
                de_ess(-30.0),
                limit(),
            ],
        ),
        mic(
            "Steady Volume",
            "Only evens out the loudness.",
            vec![AutoGainParams::default().into(), limit()],
        ),
    ]
}

/// Built-in voice changers.
pub fn voice_presets() -> Vec<ChainPreset> {
    let voice =
        |name, description, effects| preset(PresetCategory::Voice, name, description, effects);
    vec![
        voice(
            "Robot",
            "One pitch and a metal body.",
            vec![monotone(110.0), ring(55.0, 25.0), limit()],
        ),
        voice(
            "Android",
            "A synthetic person: nearly human, with a digital shimmer.",
            vec![
                VocoderParams {
                    carrier: Carrier::Wide,
                    freq_hz: 130.0,
                    bands: 28.0,
                    mix: 65.0,
                    ..Default::default()
                }
                .into(),
                FlangerParams {
                    rate_hz: 0.15,
                    feedback: 40.0,
                    mix: 30.0,
                    ..Default::default()
                }
                .into(),
                limit(),
            ],
        ),
        voice(
            "Cyborg",
            "Machine and human at the same time.",
            vec![
                pitch(-3.0),
                VocoderParams {
                    carrier: Carrier::Square,
                    freq_hz: 80.0,
                    mix: 50.0,
                    ..Default::default()
                }
                .into(),
                crush(10.0, 16_000.0, 40.0),
                limit(),
            ],
        ),
        voice(
            "Chipmunk",
            "Small, fast and squeaky.",
            vec![pitch(9.0), limit()],
        ),
        voice(
            "Helium",
            "The pitch stays, the throat shrinks.",
            vec![
                FormantShiftParams {
                    semitones: 6.0,
                    ..Default::default()
                }
                .into(),
                eq(&[EqBand::high_pass(180.0)]),
                limit(),
            ],
        ),
        voice(
            "Baby",
            "A very small person.",
            vec![morph(8.0, 5.0), limit()],
        ),
        voice(
            "Deep",
            "A lower, calmer voice.",
            vec![
                pitch(-4.0),
                eq(&[EqBand::low_shelf(180.0, 3.0)]),
                compress(-22.0, 3.0, 4.0),
                limit(),
            ],
        ),
        voice(
            "Higher Voice",
            "A brighter voice that still sounds natural.",
            vec![
                morph(5.0, 2.5),
                eq(&[EqBand::high_pass(150.0), EqBand::high_shelf(5000.0, 2.0)]),
                limit(),
            ],
        ),
        voice(
            "Lower Voice",
            "A darker voice that still sounds natural.",
            vec![
                morph(-5.0, -2.5),
                eq(&[EqBand::low_shelf(200.0, 2.0)]),
                limit(),
            ],
        ),
        voice(
            "Giant",
            "Huge and slow, heard from far above.",
            vec![
                pitch(-8.0),
                BassEnhancerParams {
                    boost_db: 5.0,
                    harmonics: 50.0,
                    ..Default::default()
                }
                .into(),
                room(1.4, 80.0, 60.0, 20.0),
                limit(),
            ],
        ),
        voice(
            "Demon",
            "A growl from below.",
            vec![
                pitch(-7.0),
                drive(DistortionKind::Tube, 20.0, -8.0, 60.0),
                ring(35.0, 30.0),
                room(3.0, 90.0, 50.0, 25.0),
                limit(),
            ],
        ),
        voice(
            "Monster",
            "Rough and hungry.",
            vec![
                morph(-9.0, -5.0),
                drive(DistortionKind::Fuzz, 14.0, -10.0, 35.0),
                eq(&[
                    EqBand::low_shelf(150.0, 4.0),
                    EqBand::high_shelf(5000.0, -4.0),
                ]),
                limit(),
            ],
        ),
        voice(
            "Ghost",
            "Breath, echoes and nobody there.",
            vec![
                WhisperParams {
                    breath: 80.0,
                    ..Default::default()
                }
                .into(),
                VibratoParams {
                    rate_hz: 2.5,
                    depth_cents: 60.0,
                }
                .into(),
                echo(420.0, 45.0, 35.0),
                room(6.0, 95.0, 30.0, 45.0),
                limit(),
            ],
        ),
        voice(
            "Whisper",
            "Speech without a tone.",
            vec![WhisperParams::default().into(), limit()],
        ),
        voice(
            "Alien",
            "A visitor who learned to speak recently.",
            vec![
                morph(4.0, -4.0),
                ring(180.0, 45.0),
                PhaserParams {
                    rate_hz: 0.8,
                    feedback: 60.0,
                    ..Default::default()
                }
                .into(),
                limit(),
            ],
        ),
        voice(
            "Alien Queen",
            "A cold choir of insects.",
            vec![
                ChorusParams {
                    rate_hz: 3.0,
                    depth_ms: 5.0,
                    voices: 5.0,
                    mix: 60.0,
                    ..Default::default()
                }
                .into(),
                ring(320.0, 35.0),
                echo(90.0, 40.0, 30.0),
                limit(),
            ],
        ),
        voice(
            "Radio",
            "An old table radio.",
            vec![device(VoicingStyle::Radio, -48.0), limit()],
        ),
        voice(
            "Phone",
            "A bad phone line.",
            vec![device(VoicingStyle::Telephone, -58.0), limit()],
        ),
        voice(
            "Walkie-Talkie",
            "Clipped and narrow, with hiss.",
            vec![
                gate(-42.0),
                device(VoicingStyle::WalkieTalkie, -42.0),
                crush(9.0, 11_025.0, 60.0),
                limit(),
            ],
        ),
        voice(
            "Megaphone",
            "Attention, everybody.",
            vec![
                device(VoicingStyle::Megaphone, -65.0),
                echo(140.0, 15.0, 12.0),
                limit(),
            ],
        ),
        voice(
            "Station Announcement",
            "The next train is late.",
            vec![
                device(VoicingStyle::PublicAddress, -60.0),
                echo(210.0, 30.0, 25.0),
                room(3.5, 100.0, 55.0, 30.0),
                limit(),
            ],
        ),
        voice(
            "Old Record",
            "A voice from a hundred years ago.",
            vec![
                device(VoicingStyle::Gramophone, -40.0),
                VibratoParams {
                    rate_hz: 1.3,
                    depth_cents: 18.0,
                }
                .into(),
                limit(),
            ],
        ),
        voice(
            "Cave",
            "Wet stone on every side.",
            vec![
                echo(260.0, 40.0, 25.0),
                room(3.2, 85.0, 65.0, 45.0),
                limit(),
            ],
        ),
        voice(
            "Cathedral",
            "A long, bright hall.",
            vec![
                ReverbParams {
                    decay_s: 7.0,
                    size: 100.0,
                    predelay_ms: 45.0,
                    damping: 30.0,
                    wet: 45.0,
                    ..Default::default()
                }
                .into(),
                limit(),
            ],
        ),
        voice(
            "Bathroom",
            "Small, hard and shiny.",
            vec![room(0.9, 12.0, 10.0, 40.0), limit()],
        ),
        voice(
            "Underwater",
            "Muffled and drifting.",
            vec![
                low_pass(650.0, 1.4, FilterSlope::Db24),
                VibratoParams {
                    rate_hz: 1.8,
                    depth_cents: 45.0,
                }
                .into(),
                ChorusParams {
                    rate_hz: 0.5,
                    depth_ms: 6.0,
                    ..Default::default()
                }
                .into(),
                room(2.0, 60.0, 80.0, 30.0),
                limit(),
            ],
        ),
        voice(
            "Behind the Wall",
            "The neighbors are talking again.",
            vec![
                low_pass(380.0, 0.707, FilterSlope::Db36),
                room(0.6, 30.0, 70.0, 25.0),
                GainParams { gain_db: 12.0 }.into(),
                limit(),
            ],
        ),
        voice(
            "8-Bit",
            "A voice sample in an old game.",
            vec![
                crush(5.0, 6000.0, 100.0),
                low_pass(4500.0, 0.707, FilterSlope::Db12),
                limit(),
            ],
        ),
        voice(
            "Broken Robot",
            "Low on battery.",
            vec![
                monotone(70.0),
                TremoloParams {
                    rate_hz: 11.0,
                    depth: 80.0,
                    shape: LfoShape::Square,
                    ..Default::default()
                }
                .into(),
                crush(6.0, 8000.0, 70.0),
                limit(),
            ],
        ),
        voice(
            "Synth Choir",
            "Speaks in chords.",
            vec![
                VocoderParams {
                    carrier: Carrier::Chord,
                    freq_hz: 110.0,
                    bands: 24.0,
                    release_ms: 60.0,
                    ..Default::default()
                }
                .into(),
                ChorusParams::default().into(),
                room(2.5, 70.0, 40.0, 25.0),
                limit(),
            ],
        ),
        voice(
            "Anonymous",
            "Hard to recognize, easy to understand.",
            vec![
                morph(-6.0, 3.0),
                eq(&[EqBand::high_pass(100.0), EqBand::high_shelf(4500.0, -6.0)]),
                compress(-24.0, 4.0, 5.0),
                limit(),
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::Chain;
    use crate::test_util::{peak, rms, spread, voice};
    use std::collections::HashSet;

    #[test]
    fn library_is_complete_and_in_range() {
        assert!(microphone_presets().len() >= 12);
        assert!(voice_presets().len() >= 24);
        let all = builtin_presets();
        let names: HashSet<_> = all.iter().map(|p| &p.name).collect();
        assert_eq!(names.len(), all.len());
        for p in &all {
            assert!(!p.effects.is_empty() && !p.description.is_empty());
            for slot in &p.effects {
                assert_eq!(slot.effect.clone().clamped(), slot.effect, "{}", p.name);
            }
            let json = serde_json::to_string(p).unwrap();
            assert_eq!(&serde_json::from_str::<ChainPreset>(&json).unwrap(), p);
        }
    }

    /// Every preset must produce a usable level from a normal voice and stay below full scale.
    #[test]
    fn every_preset_sounds() {
        let (mut chain, mut handle) = Chain::new(ProcessSpec::default());
        let input = spread(&voice(48_000, 96_000), 2);
        let mut wrong = Vec::new();
        for p in builtin_presets() {
            handle.load_preset(&p).unwrap();
            let mut s = input.clone();
            s.chunks_mut(960).for_each(|b| chain.process(b));
            let level = 20.0 * (rms(&s[48_000..]) / rms(&input[48_000..])).log10();
            let top = peak(&s[48_000..]);
            if !(-14.0..22.0).contains(&level) || top > 1.0 {
                wrong.push(format!("{}: {level:.1} dB, peak {top:.2}", p.name));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn latency_is_that_of_the_running_chain() {
        for spec in [
            ProcessSpec::default(),
            ProcessSpec {
                sample_rate: 44_100,
                channels: 2,
                max_block: 240,
            },
        ] {
            for preset in builtin_presets() {
                let (mut chain, mut handle) = Chain::new(spec);
                handle.load_preset(&preset).unwrap();
                chain.process(&mut [0.0; 480]);
                let frames = handle.latency_samples() as f64;
                let running = frames / f64::from(spec.sample_rate);
                let told = preset.latency(spec).as_secs_f64();
                assert!(
                    (running - told).abs() < 1e-6,
                    "{}: {running} and {told}",
                    preset.name
                );
            }
        }
        let mut half = voice_presets().remove(0);
        half.effects
            .iter_mut()
            .for_each(|slot| slot.bypassed = true);
        assert_eq!(half.latency(ProcessSpec::default()), Duration::ZERO);
    }

    #[test]
    fn user_presets_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("presets");
        assert!(load_presets(&folder).unwrap().presets.is_empty());
        let mut a = ChainPreset::new("My Voice!", vec![pitch(3.0)]);
        let path = a.save(&folder).unwrap();
        assert_eq!(path.file_name().unwrap(), "my-voice.json");
        // Saving again replaces, another name with the same slug does not.
        a.effects.push(limit());
        assert_eq!(a.save(&folder).unwrap(), path);
        let b = ChainPreset::new("My voice?", vec![limit()]);
        assert_eq!(
            b.save(&folder).unwrap().file_name().unwrap(),
            "my-voice-2.json"
        );
        std::fs::write(folder.join("broken.json"), "{").unwrap();
        let loaded = load_presets(&folder).unwrap();
        assert_eq!(loaded.presets.len(), 2);
        assert_eq!(loaded.presets[0].1, a);
        assert_eq!(loaded.errors.len(), 1);
        delete_preset(&path).unwrap();
        assert_eq!(load_presets(&folder).unwrap().presets.len(), 1);
        assert!(matches!(
            ChainPreset::new("??", vec![]).save(&folder),
            Err(PresetError::BadName)
        ));
        let odd = ChainPreset::new("CON", vec![]).save(&folder).unwrap();
        assert_eq!(odd.file_name().unwrap(), "con-preset.json");
    }

    #[test]
    fn saving_reports_unreadable_places_and_keeps_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let preset = ChainPreset::new("x", vec![]);
        // This used to try one file name after the other forever.
        let file = dir.path().join("not a directory");
        std::fs::write(&file, "text").unwrap();
        assert!(matches!(preset.save(&file), Err(PresetError::File(_))));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "text");
        std::fs::write(dir.path().join("x.json"), "{").unwrap();
        let path = preset.save(dir.path()).unwrap();
        assert_eq!(path.file_name().unwrap(), "x-2.json");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("x.json")).unwrap(),
            "{"
        );
    }

    #[test]
    fn a_name_can_run_out_of_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x.json"), "{").unwrap();
        for number in 2..=MAX_SAME_NAME {
            std::fs::write(dir.path().join(format!("x-{number}.json")), "{").unwrap();
        }
        assert!(matches!(
            ChainPreset::new("x", vec![]).save(dir.path()),
            Err(PresetError::NameTaken(name)) if name == "x"
        ));
    }

    /// The description promises that only the throat changes.
    #[test]
    fn helium_keeps_the_pitch() {
        let presets = voice_presets();
        let helium = presets.iter().find(|p| p.name == "Helium").unwrap();
        assert!(helium.effects.iter().all(|s| {
            s.effect.kind() != EffectKind::PitchShift || s.effect.param("semitones") == Some(0.0)
        }));
        let shift = &helium.effects[0].effect;
        assert_eq!(shift.kind(), EffectKind::FormantShift);
        assert_eq!(shift.param("semitones"), Some(6.0));
    }

    #[test]
    fn values_out_of_range_are_fixed_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.json");
        std::fs::write(
            &path,
            r#"{"name":"x","effects":[{"effect":{"type":"gain","gain_db":900}}]}"#,
        )
        .unwrap();
        let p = ChainPreset::load(&path).unwrap();
        assert_eq!(p.effects[0].effect.param("gain_db"), Some(36.0));
    }
}
