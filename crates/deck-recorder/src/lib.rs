//! wip
mod audio;
pub mod encoder;
pub mod ffmpeg;
mod mkv;
pub mod compositor;
pub mod error;
pub mod naming;
pub mod pacing;
pub mod scene;
pub mod timeline;
pub use compositor::*;
pub use error::*;
pub use pacing::*;
pub use scene::*;
#[doc(hidden)]
pub fn convert_to_nv12(frame: &deck_core::media::VideoFrame, out: &mut Vec<u8>) {
    compositor::bgra_to_nv12(frame, out);
}
