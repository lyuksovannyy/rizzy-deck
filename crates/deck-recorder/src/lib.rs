//! wip
mod audio;
mod builtin;
mod compositor;
mod disk;
mod encoder;
mod error;
mod events;
mod ffmpeg;
mod hub;
mod manifest;
mod mkv;
mod naming;
mod pacing;
mod pipeline;
mod program;
mod recorder;
mod ring;
mod scene;
mod session;
mod settings;
mod setup;
mod source;
mod timeline;
mod track;
pub use builtin::*;
pub use compositor::Compositor;
pub use encoder::*;
pub use error::*;
pub use events::*;
pub use ffmpeg::Ffmpeg;
pub use manifest::*;
pub use naming::*;
pub use pacing::*;
pub use program::PreviewOptions;
pub use recorder::{Recorder, RecorderHandle, Reply, SavedRecording, StartOptions};
pub use scene::*;
pub use settings::*;
pub use setup::*;
pub use source::*;
pub use timeline::Timeline;
#[doc(hidden)]
pub fn convert_to_nv12(frame: &deck_core::media::VideoFrame, out: &mut Vec<u8>) {
    compositor::bgra_to_nv12(frame, out);
}
