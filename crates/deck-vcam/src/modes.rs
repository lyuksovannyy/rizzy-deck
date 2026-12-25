//! What the Windows 11 camera offers. No Windows calls in here, so that the tests run everywhere.

const COMMON_SIZES: [(u32, u32); 4] = [(1920, 1080), (1280, 720), (960, 540), (640, 480)];

/// The highest rate of the legacy camera profile, which programs get that know no profiles.
/// [`LEGACY_FILTER`] says the same to Windows.
const LEGACY_FPS: u32 = 30;
pub(crate) const LEGACY_FILTER: &str = "((RES==;FRT<=30,1;SUT==))";
/// Everything above, so that no rate falls between the profiles.
pub(crate) const FAST_FILTER: &str = "((RES==;FRT>=31,1;SUT==))";

/// The size and rate of a media type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mode {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Mode {
    /// What the camera offers, with what the program asked for first. Every size also comes with a
    /// rate of the legacy profile.
    pub fn offered(first: Self) -> Vec<Self> {
        let mut modes = Vec::new();
        let sizes = std::iter::once((first.width, first.height)).chain(COMMON_SIZES);
        for (width, height) in sizes {
            for fps in [first.fps, first.fps.min(LEGACY_FPS)] {
                let mode = Self { width, height, fps };
                if !modes.contains(&mode) {
                    modes.push(mode);
                }
            }
        }
        modes
    }

    /// The index of the mode that programs get which do not choose: the best one that the legacy
    /// profile admits, because others are hidden from them.
    pub fn default_of(modes: &[Self]) -> usize {
        let legacy = modes.iter().position(|mode| !mode.is_fast());
        legacy.unwrap_or(0)
    }

    /// Whether it needs the profile with the [`FAST_FILTER`].
    pub fn is_fast(self) -> bool {
        self.fps > LEGACY_FPS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(fps: u32) -> Mode {
        Mode {
            width: 1280,
            height: 720,
            fps,
        }
    }

    #[test]
    fn what_was_asked_for_comes_first() {
        let modes = Mode::offered(asked(60));
        assert_eq!(modes[0], asked(60));
        assert_eq!(modes[1], asked(30));
        assert_eq!(modes.len(), 2 * COMMON_SIZES.len());
        assert_eq!(Mode::offered(asked(24)).len(), COMMON_SIZES.len());
    }

    #[test]
    fn the_default_is_the_size_asked_for_at_a_rate_every_program_may_use() {
        for (fps, default) in [(24, 24), (30, 30), (31, 30), (50, 30), (144, 30)] {
            let modes = Mode::offered(asked(fps));
            assert_eq!(modes[Mode::default_of(&modes)], asked(default));
        }
    }

    #[test]
    fn a_profile_admits_every_rate() {
        // The number in a filter such as ((RES==;FRT<=30,1;SUT==)).
        let limit = |filter: &str, operator: &str| -> u32 {
            let from = filter.find(operator).unwrap() + operator.len();
            let number = filter[from..].split(',').next().unwrap();
            number.parse().unwrap()
        };
        let (legacy, fast) = (limit(LEGACY_FILTER, "FRT<="), limit(FAST_FILTER, "FRT>="));
        for fps in 1..=240 {
            assert_eq!(fps >= fast, asked(fps).is_fast(), "{fps}");
            assert_eq!(fps <= legacy, !asked(fps).is_fast(), "{fps}");
        }
    }
}
