//! Every effect there is, by category, with what it does.

use deck_dsp::{EffectCategory, EffectKind};

/// The categories, in the order of a usual chain.
pub const CATEGORIES: [EffectCategory; 8] = [
    EffectCategory::Cleanup,
    EffectCategory::Dynamics,
    EffectCategory::Tone,
    EffectCategory::Voice,
    EffectCategory::Space,
    EffectCategory::Modulation,
    EffectCategory::Color,
    EffectCategory::Utility,
];

/// What a category is called.
pub const fn category_name(category: EffectCategory) -> &'static str {
    match category {
        EffectCategory::Utility => "Level and channels",
        EffectCategory::Tone => "Tone",
        EffectCategory::Dynamics => "Dynamics",
        EffectCategory::Cleanup => "Clean-up",
        EffectCategory::Space => "Space",
        EffectCategory::Modulation => "Modulation",
        EffectCategory::Voice => "Voice",
        EffectCategory::Color => "Distortion and character",
    }
}

/// What an effect does, in a sentence.
pub const fn description(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Gain => "Louder or quieter",
        EffectKind::StereoTools => "Width, balance, mono, swapped sides and phase",
        EffectKind::Filter => "Cuts everything above or below a frequency",
        EffectKind::ParametricEq => "Shapes the tone with up to 32 bands",
        EffectKind::BassEnhancer => "Deeper bass, also on small speakers",
        EffectKind::Exciter => "Adds sparkle to dull treble",
        EffectKind::Crossfeed => "Makes headphones sound more like speakers",
        EffectKind::Compressor => "Evens out loud and quiet parts",
        EffectKind::Limiter => "A ceiling that the level never passes",
        EffectKind::Gate => "Silent while nobody speaks",
        EffectKind::Expander => "Turns quiet parts down gradually",
        EffectKind::DeEsser => "Softens sharp S sounds",
        EffectKind::MultibandCompressor => "A compressor for each of up to four frequency ranges",
        EffectKind::AutoGain => "Keeps speech at one loudness",
        EffectKind::NoiseSuppression => "Removes fans, keyboards and street noise",
        EffectKind::Reverb => "A room around the sound",
        EffectKind::Delay => "An echo",
        EffectKind::Convolver => "The sound of a recorded room or speaker",
        EffectKind::Chorus => "Several slightly detuned copies",
        EffectKind::Flanger => "A sweeping, metallic whoosh",
        EffectKind::Phaser => "Slowly moving notches",
        EffectKind::Tremolo => "A volume that wobbles",
        EffectKind::Vibrato => "A pitch that wobbles",
        EffectKind::PitchShift => "A higher or lower voice",
        EffectKind::FormantShift => "A bigger or smaller throat at the same pitch",
        EffectKind::Robot => "One fixed pitch, or ring modulation",
        EffectKind::Vocoder => "A synthesizer that speaks",
        EffectKind::Whisper => "Speech without a tone",
        EffectKind::Distortion => "Warmth, clipping or fuzz",
        EffectKind::Bitcrusher => "The sound of old games",
        EffectKind::Voicing => "Telephone, radio, megaphone and the like",
    }
}

/// The effects that match what was typed, by category. Everything for an empty search.
pub fn search(query: &str) -> Vec<(EffectCategory, Vec<EffectKind>)> {
    let query = query.trim().to_lowercase();
    let matches = |kind: &EffectKind| {
        let category = category_name(kind.category());
        [kind.name(), description(*kind), category]
            .iter()
            .any(|text| text.to_lowercase().contains(&query))
    };
    CATEGORIES
        .into_iter()
        .map(|category| {
            let kinds = EffectKind::ALL.iter().copied();
            let kinds = kinds.filter(|kind| kind.category() == category && matches(kind));
            (category, kinds.collect::<Vec<_>>())
        })
        .filter(|(_, kinds)| !kinds.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn every_effect_is_offered_once() {
        let all: Vec<_> = search("")
            .into_iter()
            .flat_map(|(_, kinds)| kinds)
            .collect();
        assert_eq!(all.len(), EffectKind::ALL.len());
        for kind in EffectKind::ALL {
            assert!(all.contains(kind), "{kind:?}");
        }
    }

    #[test]
    fn effects_are_found_by_what_they_do() {
        let find = |query| {
            let found = search(query);
            found
                .into_iter()
                .flat_map(|(_, kinds)| kinds)
                .collect::<Vec<_>>()
        };
        assert_eq!(find("fans"), [EffectKind::NoiseSuppression]);
        assert!(find("Dynamics").contains(&EffectKind::Gate));
        assert!(find("zzz").is_empty());
    }
}
