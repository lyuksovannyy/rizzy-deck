//! Effect implementations. Build them through [`EffectConfig`](crate::EffectConfig).

pub mod convolver;
pub mod delay;
pub mod denoise;
pub mod dynamics;
pub mod eq;
pub mod filter;
pub mod formant;
pub mod loudness;
pub mod modulation;
pub mod pitch;
pub mod reverb;
pub mod shaper;
pub mod tone;
pub mod utility;
pub mod voice;

/// Takes the parameters out of a config of the wanted type, clamped, or returns from `update`.
macro_rules! params_or_return {
    ($config:expr, $variant:ident) => {
        match $config {
            crate::config::EffectConfig::$variant(p) => p,
            _ => return,
        }
    };
}
pub(crate) use params_or_return;
