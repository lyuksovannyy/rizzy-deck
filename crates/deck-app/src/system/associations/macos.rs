//! Launch Services knows the types from the `Info.plist` of the app. Not run on this OS yet.

use super::{AssociationError, Group, Standing};

pub fn look() -> Standing {
    let is_app = deck_core::executables::own()
        .is_ok_and(|program| program.to_string_lossy().contains(".app/Contents/MacOS/"));
    let text = if is_app {
        "To open files with Rizzy Deck, select one in the Finder, choose File > Get Info, choose Rizzy Deck under \
         \u{201c}Open with\u{201d} and press \u{201c}Change All\u{2026}\u{201d}. That is for all files of the same type."
    } else {
        "The Finder only knows Rizzy Deck as an app. Move Rizzy Deck.app into Applications and start that one."
    };
    Standing::ByHand(text.into())
}

pub fn make_default(_: &[Group]) -> Result<(), AssociationError> {
    Err(AssociationError::Unsupported)
}
