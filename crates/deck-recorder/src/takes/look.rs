//! Effects on the picture.
//!
//! To be written (package 7): the effects. The signature is final.

use super::edit::Look;
use deck_core::media::VideoFrame;

/// The picture with these effects, in the same size; for the player and for saving alike, as
/// [`VideoDrawer`](super::VideoDrawer) calls it for both. One without any effect is returned as it is.
///
/// To be written by package 7. So far no effect is applied.
pub fn apply_look(look: &Look, picture: VideoFrame) -> VideoFrame {
    let _ = look;
    picture
}
