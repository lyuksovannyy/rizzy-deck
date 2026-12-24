//! Parameter descriptions: the range, default, unit and label of every effect parameter.
//!
//! The parameter structs (`GainParams`, `CompressorParams`, ...) are plain serde structs. The
//! `params!` macro that declares them also produces a static [`ParamSpec`] table, so a UI can draw
//! the controls of any effect without knowing it, and `clamped()`, which brings values from a file
//! back into range before they reach the signal path.

/// How a control should spread a numeric range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    /// Equal steps, for decibels, percentages and semitones.
    Linear,
    /// Equal ratios, for frequencies and times. The minimum is always above zero.
    Log,
}

/// The type and limits of one parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParamKind {
    /// A number between `min` and `max`, both included.
    Number {
        /// Lowest value.
        min: f32,
        /// Highest value.
        max: f32,
        /// Default value.
        default: f32,
        /// Unit to show after the value; empty for plain ratios.
        unit: &'static str,
        /// How a slider should map its travel.
        scale: Scale,
    },
    /// An on/off switch. As a number: 0 is off, 1 is on.
    Toggle {
        /// Default state.
        default: bool,
    },
    /// One of several named options. As a number: the index into `options`.
    Choice {
        /// Option labels, in index order.
        options: &'static [&'static str],
        /// Index of the default option.
        default: usize,
    },
}

/// One parameter of an effect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamSpec {
    /// The serde field name, also the key for `EffectConfig::param` and `set_param`.
    pub key: &'static str,
    /// Label for the UI.
    pub label: &'static str,
    /// Type and limits.
    pub kind: ParamKind,
}

/// Clamps to a range and replaces NaN and infinities by the default.
pub(crate) fn clamp_number(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

/// Declares an enum usable as a `choice` parameter.
macro_rules! choice_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $label:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$vmeta])* $variant),+ }

        impl $name {
            /// Every option, in index order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            /// Labels of every option, in index order.
            pub const LABELS: &'static [&'static str] = &[$($label),+];

            /// Label for the UI.
            pub fn label(self) -> &'static str {
                Self::LABELS[self as usize]
            }

            /// The option at `index`, or the last one past the end.
            pub fn from_index(index: usize) -> Self {
                Self::ALL[index.min(Self::ALL.len() - 1)]
            }
        }
    };
}

/// Declares a parameter struct with its defaults, ranges and [`ParamSpec`] table.
macro_rules! params {
    (@ty num $($rest:tt)*) => { f32 };
    (@ty flag $($rest:tt)*) => { bool };
    (@ty choice $ty:ident $($rest:tt)*) => { $ty };

    (@default num $default:expr, $min:expr, $max:expr, $unit:literal, $scale:ident) => { $default };
    (@default flag $default:expr) => { $default };
    (@default choice $ty:ident, $default:ident) => { $ty::$default };

    (@doc num $default:expr, $min:expr, $max:expr, $unit:literal, $scale:ident) => {
        concat!("\n\nRange ", stringify!($min), " to ", stringify!($max), " ", $unit,
            ", default ", stringify!($default), ".")
    };
    (@doc flag $default:expr) => { concat!("\n\nDefault ", stringify!($default), ".") };
    (@doc choice $ty:ident, $default:ident) => {
        concat!("\n\nDefault [`", stringify!($ty), "::", stringify!($default), "`].")
    };

    (@kind num $default:expr, $min:expr, $max:expr, $unit:literal, $scale:ident) => {
        $crate::params::ParamKind::Number {
            min: $min, max: $max, default: $default, unit: $unit,
            scale: $crate::params::Scale::$scale,
        }
    };
    (@kind flag $default:expr) => { $crate::params::ParamKind::Toggle { default: $default } };
    (@kind choice $ty:ident, $default:ident) => {
        $crate::params::ParamKind::Choice { options: $ty::LABELS, default: $ty::$default as usize }
    };

    (@clamp $v:expr, num $default:expr, $min:expr, $max:expr, $unit:literal, $scale:ident) => {
        $v = $crate::params::clamp_number($v, $default, $min, $max);
    };
    (@clamp $v:expr, $($rest:tt)*) => {};

    (@get $v:expr, num $($rest:tt)*) => { $v };
    (@get $v:expr, flag $($rest:tt)*) => { f32::from(u8::from($v)) };
    (@get $v:expr, choice $($rest:tt)*) => { $v as usize as f32 };

    (@set $v:expr, num $default:expr, $min:expr, $max:expr, $unit:literal, $scale:ident) => {
        $crate::params::clamp_number($v, $default, $min, $max)
    };
    (@set $v:expr, flag $($rest:tt)*) => { $v >= 0.5 };
    (@set $v:expr, choice $ty:ident, $default:ident) => { $ty::from_index($v.max(0.0).round() as usize) };

    ($(#[$meta:meta])* $name:ident {
        $($(#[$fmeta:meta])* $field:ident : $kind:ident($($args:tt)*) $label:literal;)*
        $(@extra { $($(#[$emeta:meta])* $efield:ident : $ety:ty = $edefault:expr;)* })?
    }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(default)]
        pub struct $name {
            $($(#[$fmeta])* #[doc = params!(@doc $kind $($args)*)] pub $field: params!(@ty $kind $($args)*),)*
            $($($(#[$emeta])* pub $efield: $ety,)*)?
        }

        impl Default for $name {
            fn default() -> Self {
                Self {
                    $($field: params!(@default $kind $($args)*),)*
                    $($($efield: $edefault,)*)?
                }
            }
        }

        impl $name {
            /// Label, type and limits of every numeric, toggle and choice parameter.
            pub const SPECS: &'static [$crate::params::ParamSpec] = &[
                $($crate::params::ParamSpec {
                    key: stringify!($field), label: $label, kind: params!(@kind $kind $($args)*),
                },)*
            ];

            /// Brings every value into its range; NaN and infinities become the default.
            #[must_use]
            pub fn clamped(mut self) -> Self {
                $(params!(@clamp self.$field, $kind $($args)*);)*
                self
            }

            /// Reads a parameter as a number; `None` for an unknown key.
            pub fn param(&self, key: &str) -> Option<f32> {
                match key {
                    $(stringify!($field) => Some(params!(@get self.$field, $kind $($args)*)),)*
                    _ => None,
                }
            }

            /// Sets a parameter from a number, clamped to its range. Returns false for an unknown key.
            pub fn set_param(&mut self, key: &str, value: f32) -> bool {
                match key {
                    $(stringify!($field) => { self.$field = params!(@set value, $kind $($args)*); true })*
                    _ => false,
                }
            }
        }
    };
}
