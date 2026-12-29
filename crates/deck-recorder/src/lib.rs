//! Scenes, compositor, encoders, per-source recording and instant replay of rizzy-deck.
//!
//! # Use
//!
//! The application implements [`SourceProvider`], which opens displays, cameras, microphones and
//! Discord sources, and starts one [`Recorder`]. Everything else goes through its
//! [`RecorderHandle`], which any thread may use and which never blocks.
//!
//! ```no_run
//! use deck_core::paths::Paths;
//! use deck_recorder::{
//!     AudioTrackSpec, BuiltinSources, NoSources, Recorder, RecorderSettings, StartOptions,
//! };
//! use std::sync::Arc;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // The application passes its own provider instead of `NoSources`.
//! let sources = Arc::new(BuiltinSources::new(NoSources));
//! let recorder = Recorder::start(&Paths::resolve()?, RecorderSettings::default(), sources)?;
//! let handle = recorder.handle();
//! let mut setup = handle.setup();
//! setup.audio.push(AudioTrackSpec::new("test:beep", "Beep"));
//! handle.set_setup(setup);
//! let folder = handle.start(StartOptions::default()).wait()?;
//! handle.mark(Some("Here".into()));
//! let saved = handle.stop().wait()?;
//! assert_eq!(saved.folder, folder);
//! # Ok(())
//! # }
//! ```
//!
//! # What is recorded
//!
//! Three things, in any combination and at the same time:
//!
//! - **The program**: the active [`Scene`] drawn at its frame rate, with the mix of all
//!   [`AudioTrackSpec`]s that are `in_program`. Each one with `record_separately` is also an audio
//!   stream of its own in the same file.
//! - **Single sources** ("ISO"): each [`IsoSource`] in its own file, pictures at their native size
//!   with their own sound.
//! - **Instant replay**: the last seconds of the same tracks as encoded packets, in memory or on
//!   disk. Saving copies packets, so the buffer goes on without a gap.
//!
//! A recording is a folder with these files and a `manifest.json` ([`Manifest`]) in the format of
//! the author's Discord call recorder. Files are named like there, too: `Ann (7)/audio.flac`,
//! `Ann (7)/camera.mkv`, `all audio.flac`.
//!
//! # Design
//!
//! ```text
//! SourceProvider -> hub: one thread per source, recent media by time
//!                    |                    |                     |
//!                 program              single sources        sample grids
//!            (compositor, pacer)      (a thread each)      (one audio thread)
//!                    |                    |                     |
//!    preview <-------+--------> tracks, one ffmpeg each <-------+
//!                                 |                |
//!                          files (Matroska)   replay buffers
//! ```
//!
//! - **Time.** Every frame and sample carries a time of the
//!   [`MediaClock`](deck_core::media::MediaClock). The program and the files ask the sources what
//!   was on *at a time*, slightly in the past, and never what came last. So all tracks agree, a
//!   source that starts late, pauses or ends is black or silent for exactly that long, and every
//!   file of a session starts at its beginning. [`Timeline`] takes out the pauses.
//! - **Late sources.** The part of a file before its source came is two black frames and silence
//!   that is written between the live frames, so that starting hours into a recording costs neither
//!   memory nor frames. If a camera comes after its microphone, the sound is recorded by itself
//!   until the first picture shows the native size, and then becomes the beginning of the video
//!   file. A camera that never comes leaves a sound file.
//! - **Sources** are opened once however many use them, and again when they fail, after a growing
//!   time. One that was refused ([`SourceError::Denied`]) waits for
//!   [`RecorderHandle::retry_source`].
//! - **Two modes.** [`RecorderMode::Standard`] composes a scene, and may record sources apart beside
//!   it. [`RecorderMode::Split`] records only sources, each with an encoder of its own, all on one
//!   timeline. A source that fails, ends or comes late is a matter of its own file:
//!   [`RecorderState::tracks`] says how each of them is doing.
//! - **Speed.** Drawing, encoding and the previews each have a thread, so that a slow one does not
//!   hold up the others, and frames that are up to 100 ms late are still made. What is lost all the
//!   same is counted in a [`FrameReport`], which also says what was too slow. `examples/frame_rate.rs`
//!   measures all of it with real encoders.
//! - **Growing sources.** A file of a single source has the size of its first picture. If the source
//!   gets larger for good, it goes on in another file with the new size, `camera 2.mkv`, which is
//!   listed in the manifest with its own time.
//! - **Still sources.** A frame that repeats the one before can be left out of the file of a single
//!   source ([`RecordingSetup::skip_unchanged`], an experiment). `still.rs` says which are written all
//!   the same, and `examples/still_screen.rs` measures what it saves. [`ManifestTrack::skips_unchanged`]
//!   says that a file is like that. What is encoded again from it, by a trim or an effect, has an even rate.
//! - **Size and frame rate** of the program are fixed while it is recorded. The replay buffer starts
//!   again when the scene gets others; a recording keeps its own
//!   ([`RecorderEvent::FormatDeferred`]).
//! - **Pacing.** [`Pacer`] computes every due time from the frame number: no drift, and after a
//!   stall no burst.
//! - **ffmpeg** gets pictures and sound of a file as one Matroska stream with exact times through
//!   its standard input, which works the same way on all systems. The documentation at the top of
//!   `ffmpeg.rs` compares this with extra pipes, named pipes and sockets.
//! - **Crashes.** Files are written as Matroska with a cluster per second, playable up to where
//!   they end; MP4 is made from it at the end without encoding again. If rizzy-deck dies, ffmpeg
//!   sees its input end and completes the file. If ffmpeg dies, the track goes on in another file
//!   with the next encoder ([`RecorderEvent::EncoderReplaced`]). The frames that were lost with it
//!   count as [dropped](RecorderState::dropped_frames).
//! - **Memory.** A replay buffer in memory is shortened when it takes more than a quarter of what
//!   the computer has ([`RecorderEvent::ReplayShortened`]).
//! - **Encoders** are only offered after a test encode ([`EncoderCatalog`]).
//!
//! # Speed
//!
//! `cargo run --release -p deck-recorder --example compositor_bench` draws 1080p frames from
//! sources of which every frame is new. On a Ryzen 7 9800X3D that was busy with other programs, the
//! median per frame was:
//!
//! | Scene | Time |
//! |---|---|
//! | A 1080p display | 0.6 ms |
//! | A 1080p display and a 720p camera with rounded corners | 1.9 ms |
//! | A 1080p source in NV12 | 1.7 ms |
//! | A 720p camera enlarged to 1080p | 2.1 ms |
//! | A 2160p display shrunk to 1080p | 4.4 ms |
//! | Nothing new since the last frame | 0.04 ms |
//! | Conversion to NV12 for the encoder, once for all | 0.9 ms |
//!
//! While other programs took all cores, one frame in a hundred took up to 15 ms.
//!
//! [`RecorderState::render_time`] is the same number for the running program.
//!
//! # Platforms
//!
//! | | Linux | Windows | macOS |
//! |---|---|---|---|
//! | Scenes, compositor, sound | tested | same code, not run on this OS yet | same code, not run on this OS yet |
//! | Recording, replay | tested | same code, not run on this OS yet | same code, not run on this OS yet |
//! | Hardware encoders | NVENC tested; VAAPI only by the test encode; Quick Sync, AMF not run yet | NVENC, AMF, Quick Sync: not run yet | VideoToolbox: not run yet |
//! | ffmpeg | `PATH` | `PATH`, or beside the program | `PATH`, Homebrew, MacPorts |
//!
//! ffmpeg 5.1 or newer is a program the user installs; without it everything but recording works, and
//! that fails with [`RecorderError::FfmpegMissing`] or [`RecorderError::FfmpegTooOld`], which say how
//! to get it on this system.

#![warn(missing_docs)]

mod audio;
mod builtin;
pub mod commands;
mod compositor;
mod disk;
mod early;
mod encoder;
mod error;
mod events;
mod feed;
mod ffmpeg;
mod hub;
mod manifest;
mod mkv;
mod naming;
mod pacing;
mod pipeline;
mod program;
mod rates;
mod recorder;
mod ring;
mod scene;
mod session;
mod settings;
mod setup;
mod source;
mod still;
pub mod takes;
mod timeline;
mod track;

pub use builtin::{BuiltinSources, draw_letters, font_families, letters_room};
pub use compositor::Compositor;
pub use encoder::{
    AUDIO_BITRATES, AudioCodec, AudioFileFormat, AudioSupport, Backend, BitDepth, Encoder,
    EncoderCatalog, EncoderPreference, Quality, SampleRate, VideoCodec,
};
pub use error::{RecorderError, SourceError, ffmpeg_install_hint};
pub use events::{Phase, RecorderEvent, RecorderState, ReplayState, TrackHealth, TrackState};
pub use ffmpeg::Ffmpeg;
pub use hub::SourceStatus;
pub use manifest::*;
pub use naming::{NameContext, expand_template, local_time, sanitize};
pub use pacing::{Clock, FrameRate, Pacer, SystemClock, Tick};
pub use program::PreviewOptions;
pub use rates::{FrameReport, Shortfall};
pub use recorder::{
    Recorder, RecorderHandle, Reply, SavedRecording, SceneFeed, StartOptions, UnreadableFile,
};
pub use scene::*;
pub use settings::{Container, RecorderSettings, ReplayStorage};
pub use setup::{
    AudioTrackSpec, CallRule, IsoMedia, IsoSource, RecorderMode, RecordingSetup, SplitRules,
    SplitSetup,
};
pub use source::{AudioStream, NoSources, SourceEnd, SourceGuard, SourceProvider, VideoStream};
pub use timeline::Timeline;

/// The conversion for the encoders, public only to be measured by the example.
#[doc(hidden)]
pub fn convert_to_nv12(frame: &deck_core::media::VideoFrame, out: &mut Vec<u8>) {
    compositor::bgra_to_nv12(compositor::Purpose::Recording, frame, out);
}
