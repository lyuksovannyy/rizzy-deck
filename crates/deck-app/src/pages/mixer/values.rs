//! Values of effects as people read and write them.

use super::level::Scale;
use crate::ui::number;
use deck_dsp::{ParamKind, ParamSpec};

/// The way of a slider through the values of a parameter.
pub fn scale_of(min: f32, max: f32, default: f32, scale: deck_dsp::Scale) -> Scale {
    match scale {
        deck_dsp::Scale::Linear => Scale::linear(min, max, default),
        deck_dsp::Scale::Log => Scale::log(min, max, default),
    }
}

/// A value with its unit: "-12.5 dB", "1.2 kHz", "4:1".
pub fn format(value: f32, unit: &str) -> String {
    let rounded = |digits: i32| {
        let factor = 10f64.powi(digits);
        number((f64::from(value) * factor).round() / factor)
    };
    match unit {
        "Hz" if value >= 1000.0 => {
            let kilo = f64::from(value) / 1000.0;
            let digits = if kilo >= 10.0 { 10.0 } else { 100.0 };
            format!("{} kHz", number((kilo * digits).round() / digits))
        }
        "Hz" if value >= 10.0 => format!("{} Hz", rounded(0)),
        "Hz" => format!("{} Hz", rounded(2)),
        "%" => format!("{} %", rounded(0)),
        "ms" if value >= 10.0 => format!("{} ms", rounded(0)),
        "ms" | "s" => format!("{} {unit}", rounded(2)),
        ":1" => format!("{}:1", rounded(1)),
        "" => rounded(2),
        _ => format!("{} {unit}", rounded(1)),
    }
}

/// Reads what somebody typed: "-12,5", "1.2k", "80 Hz", "4:1".
pub fn parse(text: &str) -> Option<f32> {
    let text = text.trim().replace(',', ".").to_lowercase();
    let end = text
        .char_indices()
        .find(|(at, c)| !(c.is_ascii_digit() || *c == '.' || (*at == 0 && matches!(c, '-' | '+'))))
        .map_or(text.len(), |(at, _)| at);
    let value: f32 = text[..end].parse().ok()?;
    let value = match text[end..].trim_start().starts_with('k') {
        true => value * 1000.0,
        false => value,
    };
    value.is_finite().then_some(value)
}

/// A group of parameters under one title, such as "Band 2", with labels that do not repeat it.
pub type Group = (&'static str, Vec<(&'static str, &'static ParamSpec)>);

/// The parameters of an effect in groups.
pub fn groups(specs: &'static [ParamSpec]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for spec in specs {
        let (title, label) = split(spec.label);
        match groups.last_mut() {
            Some((last, list)) if *last == title => list.push((label, spec)),
            _ => groups.push((title, vec![(label, spec)])),
        }
    }
    groups
}

/// "Band 2 Ratio" is "Ratio" in "Band 2".
fn split(label: &'static str) -> (&'static str, &'static str) {
    let is_band =
        label.starts_with("Band ") && label.as_bytes().get(5).is_some_and(u8::is_ascii_digit);
    match (is_band, label.get(..6), label.get(7..)) {
        (true, Some(title), Some(rest)) => (title, rest),
        _ => ("", label),
    }
}

/// The value that a parameter has at first, as a number.
pub fn default_of(spec: &ParamSpec) -> f32 {
    match spec.kind {
        ParamKind::Number { default, .. } => default,
        ParamKind::Toggle { default } => f32::from(u8::from(default)),
        ParamKind::Choice { default, .. } => default as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use deck_dsp::EffectKind;

    #[test]
    fn values_are_short() {
        for (value, unit, text) in [
            (-12.5, "dB", "-12.5 dB"),
            (1234.0, "Hz", "1.23 kHz"),
            (16_000.0, "Hz", "16 kHz"),
            (80.4, "Hz", "80 Hz"),
            (0.15, "Hz", "0.15 Hz"),
            (4.0, ":1", "4:1"),
            (150.3, "ms", "150 ms"),
            (2.5, "ms", "2.5 ms"),
            (0.707, "", "0.71"),
            (-0.01, "dB", "0 dB"),
        ] {
            assert_eq!(format(value, unit), text);
        }
    }

    #[test]
    fn what_is_shown_can_be_typed() {
        for (text, value) in [
            ("-12.5 dB", -12.5),
            ("1.23 kHz", 1230.0),
            ("2k", 2000.0),
            ("4:1", 4.0),
            ("+3,5", 3.5),
            ("80", 80.0),
        ] {
            assert_eq!(parse(text), Some(value), "{text}");
        }
        for bad in ["", "loud", "-", "kHz"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn bands_are_groups() {
        let groups = groups(EffectKind::MultibandCompressor.specs());
        let titles: Vec<_> = groups.iter().map(|(title, _)| *title).collect();
        assert_eq!(titles, ["", "Band 1", "Band 2", "Band 3", "Band 4"]);
        assert_eq!(groups[1].1[0].0, "Threshold");
        // "Bands" is a parameter and not a band.
        let vocoder = super::groups(EffectKind::Vocoder.specs());
        assert_eq!(vocoder.len(), 1);
    }

    #[test]
    fn every_parameter_has_a_way_for_its_slider() {
        for kind in EffectKind::ALL {
            for spec in kind.specs() {
                let ParamKind::Number {
                    min,
                    max,
                    default,
                    scale,
                    ..
                } = spec.kind
                else {
                    continue;
                };
                let scale = scale_of(min, max, default, scale);
                let back = scale.value(scale.position(default));
                let near = (back - default).abs() <= (max - min) * 1e-3;
                assert!(near, "{kind:?} {}: {back} for {default}", spec.key);
            }
        }
    }
}
