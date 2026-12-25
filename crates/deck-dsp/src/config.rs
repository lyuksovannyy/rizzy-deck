//! [`EffectConfig`]: the serializable description of any effect, and the factory that builds it.

use crate::effect::Effect;
use crate::effects::{
    convolver::Convolver, delay::Delay, denoise::NoiseSuppression, dynamics, eq::ParametricEq,
    filter::Filter, formant::FormantShift, loudness::AutoGain, modulation, pitch::PitchShift,
    reverb::Reverb, shaper, tone, utility, voice,
};
use crate::params::ParamSpec;
use serde::{Deserialize, Serialize};

pub use crate::effects::convolver::{ConvolverParams, ImpulseResponse};
pub use crate::effects::delay::DelayParams;
pub use crate::effects::denoise::NoiseSuppressionParams;
pub use crate::effects::dynamics::{
    CompressorParams, DeEsserParams, Detection, ExpanderParams, GateParams, LimiterParams,
    MultibandCompressorParams,
};
pub use crate::effects::eq::{BandShape, EqBand, GraphicPreset, MAX_BANDS, ParametricEqParams};
pub use crate::effects::filter::{FilterKind, FilterParams, FilterSlope};
pub use crate::effects::formant::FormantShiftParams;
pub use crate::effects::loudness::AutoGainParams;
pub use crate::effects::modulation::{
    ChorusParams, FlangerParams, PhaserParams, TremoloParams, VibratoParams,
};
pub use crate::effects::pitch::{PitchMode, PitchShiftParams};
pub use crate::effects::reverb::ReverbParams;
pub use crate::effects::shaper::{
    BitcrusherParams, DistortionKind, DistortionParams, VoicingParams, VoicingStyle,
};
pub use crate::effects::tone::{BassEnhancerParams, CrossfeedParams, ExciterParams};
pub use crate::effects::utility::{GainParams, StereoToolsParams};
pub use crate::effects::voice::{Carrier, RobotMode, RobotParams, VocoderParams, WhisperParams};
pub use crate::util::osc::LfoShape;

/// Group an effect belongs to, for menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EffectCategory {
    /// Level and channel tools.
    Utility,
    /// Filters and equalizers.
    Tone,
    /// Compressors, gates and limiters.
    Dynamics,
    /// Noise removal.
    Cleanup,
    /// Reverbs and echoes.
    Space,
    /// Moving effects.
    Modulation,
    /// Pitch, robots and other voice changers.
    Voice,
    /// Saturation and lo-fi.
    Color,
}

macro_rules! effects {
    ($($(#[$meta:meta])* $variant:ident($params:ident) => $build:path, $name:literal, $category:ident;)*) => {
        /// Settings of one effect. Serialized with a `type` tag, for example
        /// `{"type": "gain", "gain_db": 3.0}`; missing fields take their defaults.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum EffectConfig { $($(#[$meta])* $variant($params),)* }

        /// The type of an effect, without settings.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum EffectKind { $($(#[$meta])* $variant,)* }

        impl EffectKind {
            /// Every effect.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// Name for the UI.
            pub fn name(self) -> &'static str {
                match self { $(Self::$variant => $name,)* }
            }

            /// Group for menus.
            pub fn category(self) -> EffectCategory {
                match self { $(Self::$variant => EffectCategory::$category,)* }
            }

            /// Label, type and limits of every parameter.
            pub fn specs(self) -> &'static [ParamSpec] {
                match self { $(Self::$variant => $params::SPECS,)* }
            }

            /// The effect with its default settings.
            pub fn default_config(self) -> EffectConfig {
                match self { $(Self::$variant => EffectConfig::$variant($params::default()),)* }
            }
        }

        impl EffectConfig {
            /// The type of this effect.
            pub fn kind(&self) -> EffectKind {
                match self { $(Self::$variant(_) => EffectKind::$variant,)* }
            }

            /// Brings every value into its documented range.
            #[must_use]
            pub fn clamped(self) -> Self {
                match self { $(Self::$variant(p) => Self::$variant(p.clamped()),)* }
            }

            /// Reads a parameter as a number; `None` for an unknown key.
            pub fn param(&self, key: &str) -> Option<f32> {
                match self { $(Self::$variant(p) => p.param(key),)* }
            }

            /// Sets a parameter from a number, clamped to its range. Returns false for an unknown
            /// key. Toggles read 0.5 and above as on; choices take the option index.
            pub fn set_param(&mut self, key: &str, value: f32) -> bool {
                match self { $(Self::$variant(p) => p.set_param(key, value),)* }
            }

            /// Creates the effect. Call [`Effect::prepare`] before processing.
            pub fn build(&self) -> Box<dyn Effect> {
                match self.clone().clamped() {
                    $(Self::$variant(p) => Box::new($build(p)),)*
                }
            }
        }

        $(impl From<$params> for EffectConfig {
            fn from(params: $params) -> Self { Self::$variant(params) }
        })*
    };
}

effects! {
    /// Volume.
    Gain(GainParams) => utility::Gain::new, "Gain", Utility;
    /// Width, balance, mono, channel swap and phase.
    StereoTools(StereoToolsParams) => utility::StereoTools::new, "Stereo Tools", Utility;
    /// One filter of any common type and slope.
    Filter(FilterParams) => Filter::new, "Filter", Tone;
    /// Up to 32 freely placed bands.
    ParametricEq(ParametricEqParams) => ParametricEq::new, "Equalizer", Tone;
    /// Deeper bass, also on speakers that cannot play it.
    BassEnhancer(BassEnhancerParams) => tone::BassEnhancer::new, "Bass Enhancer", Tone;
    /// Adds sparkling harmonics to the treble.
    Exciter(ExciterParams) => tone::Exciter::new, "Exciter", Tone;
    /// Lets headphone channels bleed into each other like speakers do.
    Crossfeed(CrossfeedParams) => tone::Crossfeed::new, "Crossfeed", Tone;
    /// Evens out loud and quiet parts.
    Compressor(CompressorParams) => dynamics::Compressor::new, "Compressor", Dynamics;
    /// A ceiling the signal never passes.
    Limiter(LimiterParams) => dynamics::Limiter::new, "Limiter", Dynamics;
    /// Closes while nobody speaks.
    Gate(GateParams) => dynamics::Gate::new, "Gate", Dynamics;
    /// Turns quiet parts down gradually.
    Expander(ExpanderParams) => dynamics::Expander::new, "Expander", Dynamics;
    /// Tames sharp S sounds.
    DeEsser(DeEsserParams) => dynamics::DeEsser::new, "De-Esser", Dynamics;
    /// A compressor for each of three or four frequency bands.
    MultibandCompressor(MultibandCompressorParams) => dynamics::MultibandCompressor::new,
        "Multiband Compressor", Dynamics;
    /// Holds speech at a loudness target.
    AutoGain(AutoGainParams) => AutoGain::new, "Auto Gain", Dynamics;
    /// Removes background noise with a neural network (RNNoise).
    NoiseSuppression(NoiseSuppressionParams) => NoiseSuppression::new, "Noise Suppression", Cleanup;
    /// Algorithmic reverb.
    Reverb(ReverbParams) => Reverb::new, "Reverb", Space;
    /// Echo with feedback, filters and ping-pong.
    Delay(DelayParams) => Delay::new, "Delay", Space;
    /// Reverb or speaker simulation from a recorded impulse response.
    Convolver(ConvolverParams) => Convolver::new, "Convolver", Space;
    /// Several detuned copies.
    Chorus(ChorusParams) => modulation::Chorus::new, "Chorus", Modulation;
    /// A moving comb filter.
    Flanger(FlangerParams) => modulation::Flanger::new, "Flanger", Modulation;
    /// Moving notches.
    Phaser(PhaserParams) => modulation::Phaser::new, "Phaser", Modulation;
    /// Periodic volume changes.
    Tremolo(TremoloParams) => modulation::Tremolo::new, "Tremolo", Modulation;
    /// Periodic pitch changes.
    Vibrato(VibratoParams) => modulation::Vibrato::new, "Vibrato", Modulation;
    /// Moves the pitch up or down.
    PitchShift(PitchShiftParams) => PitchShift::new, "Pitch Shift", Voice;
    /// Moves the formants and keeps the pitch.
    FormantShift(FormantShiftParams) => FormantShift::new, "Formant Shift", Voice;
    /// Robot voices: ring modulation or one fixed pitch.
    Robot(RobotParams) => voice::Robot::new, "Robot", Voice;
    /// A synthesizer that speaks.
    Vocoder(VocoderParams) => voice::Vocoder::new, "Vocoder", Voice;
    /// Turns speech into a whisper.
    Whisper(WhisperParams) => voice::Whisper::new, "Whisper", Voice;
    /// Saturation, clipping and fuzz.
    Distortion(DistortionParams) => shaper::Distortion::new, "Distortion", Color;
    /// Fewer bits and a lower sample rate.
    Bitcrusher(BitcrusherParams) => shaper::Bitcrusher::new, "Bitcrusher", Color;
    /// Telephone, radio, megaphone and similar devices.
    Voicing(VoicingParams) => shaper::Voicing::new, "Device Voicing", Color;
}

impl EffectConfig {
    /// Whether going from `self` to `next` needs a new effect instance, because the change alters
    /// buffers, latency or the signal path, which cannot glide. All other changes go through
    /// [`Effect::update`]. The chain handle checks this for you and crossfades to the new instance.
    pub fn needs_rebuild(&self, next: &Self) -> bool {
        match (self, next) {
            (Self::Compressor(a), Self::Compressor(b)) => a.lookahead_ms != b.lookahead_ms,
            (Self::Limiter(a), Self::Limiter(b)) => {
                a.lookahead_ms != b.lookahead_ms || a.true_peak != b.true_peak
            }
            (Self::MultibandCompressor(a), Self::MultibandCompressor(b)) => {
                a.four_bands != b.four_bands
            }
            (Self::Phaser(a), Self::Phaser(b)) => a.stage_count() != b.stage_count(),
            (Self::Tremolo(a), Self::Tremolo(b)) => a.shape != b.shape,
            (Self::Distortion(a), Self::Distortion(b)) => a.kind != b.kind,
            (Self::Vocoder(a), Self::Vocoder(b)) => {
                a.carrier != b.carrier || a.band_count() != b.band_count()
            }
            (Self::PitchShift(a), Self::PitchShift(b)) => a.mode != b.mode,
            (Self::Robot(a), Self::Robot(b)) => a.mode != b.mode,
            (Self::Convolver(a), Self::Convolver(b)) => a.impulse != b.impulse,
            (a, b) => a.kind() != b.kind(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ParamKind;

    #[test]
    fn every_effect_round_trips_through_json_and_toml() {
        for kind in EffectKind::ALL {
            let config = kind.default_config();
            assert_eq!(config.kind(), *kind);
            let json = serde_json::to_string(&config).unwrap();
            assert_eq!(serde_json::from_str::<EffectConfig>(&json).unwrap(), config);
            let text = toml::to_string(&config).unwrap();
            assert_eq!(toml::from_str::<EffectConfig>(&text).unwrap(), config);
        }
    }

    #[test]
    fn missing_fields_take_defaults() {
        let c: EffectConfig = serde_json::from_str(r#"{"type":"gain"}"#).unwrap();
        assert_eq!(c, EffectKind::Gain.default_config());
    }

    #[test]
    fn specs_describe_defaults_and_limits() {
        for kind in EffectKind::ALL {
            let mut config = kind.default_config();
            assert_eq!(
                config.clone().clamped(),
                config,
                "{kind:?} default is in range"
            );
            for spec in kind.specs() {
                let value = config.param(spec.key).unwrap();
                match spec.kind {
                    ParamKind::Number {
                        min, max, default, ..
                    } => {
                        assert_eq!(value, default);
                        assert!(min < max);
                        assert!(config.set_param(spec.key, f32::MAX));
                        assert_eq!(config.param(spec.key), Some(max));
                        assert!(config.set_param(spec.key, f32::NAN));
                        assert_eq!(config.param(spec.key), Some(default));
                    }
                    ParamKind::Toggle { default } => {
                        assert_eq!(value >= 0.5, default);
                        config.set_param(spec.key, 1.0 - value);
                        assert_eq!(config.param(spec.key), Some(1.0 - value));
                    }
                    ParamKind::Choice { options, default } => {
                        assert_eq!(value as usize, default);
                        config.set_param(spec.key, 99.0);
                        assert_eq!(config.param(spec.key), Some(options.len() as f32 - 1.0));
                    }
                }
            }
            assert!(!config.set_param("no such key", 1.0));
        }
    }
}
