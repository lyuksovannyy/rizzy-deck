//! Which keys are down, for the systems that do not say when a key repeats.

use crate::vault::Blank;
use deck_core::keys::Key;

/// One bit for each key, by its evdev code. All of them are below 256.
pub(super) struct Down([u8; 32]);

impl Blank for Down {
    const BLANK: Self = Self([0; 32]);
}

impl Down {
    /// Whether this changed anything.
    pub(super) fn set(&mut self, key: Key, on: bool) -> bool {
        let code = key.to_evdev();
        let Some(byte) = self.0.get_mut(usize::from(code / 8)) else {
            return false;
        };
        let bit = 1 << (code % 8);
        let was_on = *byte & bit != 0;
        *byte = if on { *byte | bit } else { *byte & !bit };
        was_on != on
    }

    pub(super) fn count(&self) -> usize {
        self.0.iter().map(|byte| byte.count_ones() as usize).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_a_place() {
        let mut down = Down::BLANK;
        for key in Key::all() {
            assert!(down.set(key, true) && !down.set(key, true));
        }
        assert!(down.count() == Key::all().len());
        for key in Key::all() {
            assert!(down.set(key, false) && !down.set(key, false));
        }
        assert!(down.count() == 0);
    }
}
