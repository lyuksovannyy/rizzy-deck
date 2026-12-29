//! Recordings of the past: playing them, laying their videos out, editing them and saving versions.
//!
//! A [`Take`] is what a [`Manifest`](crate::Manifest) says in the terms of a player: videos
//! ([`Tile`]) and [`Sound`]s, each made of one or more files.
//!
//! - **Watching.** A [`Player`] decodes what a [`PlayView`] asks for and hands over one picture per
//!   video, not one picture of all: where each is seen is a matter of the page, which asks
//!   [`arrange`] or [`layout`]. So a video can be moved about without decoding anything again.
//! - **The layout is for watching.** It is kept in the [`TakeView`] beside the recording. Only an export has it.
//! - **Editing.** An [`Edit`] holds what is changed: the trim, which is the same for all files so that
//!   they stay in sync, and per video or sound the rest. A [`VideoDrawer`] draws one video with its texts
//!   and effects, for the player and for saving alike.
//! - **Exporting.** [`save_film`] makes one file of all: the videos as they are laid out and the sounds mixed, as the
//!   player has them, at a constant rate. It only reads the recording.
//! - **Saving.** Every video and sound becomes a file of its own again, and a sound in the file of a video stays
//!   there. A [`Version`] is a folder with these files and a [`VERSION_FILE`], which is a manifest, so it is
//!   played like the recording. [`save`] makes one, replaces one or the recording itself, or writes the files
//!   somewhere else; [`write_file`] is the part of it that writes one file, whatever it belongs to.
//!
//! A single file of somebody else is a take as well ([`Take::of_file`]), which [`save_file`] saves with changes. A
//! picture in a format that needs ffmpeg is read by [`still()`].
//!
//! ```text
//! 2026-12-26 13-52-51/
//!   manifest.json, Screen/stream.mkv, ...          the recording, which counts as v1
//!   view.json                                      TakeView
//!   edits.json                                     EditsFile
//!   versions/v2/version.json, Screen/stream.mkv    a version
//!   versions/v2/saved.json                         its Version, in case edits.json is lost
//! ```
//!
//! ```no_run
//! use deck_recorder::takes::{
//!     FfmpegMedia, Halt, LayoutMode, PlayView, Player, StageSize, Take, TakeStore, arrange,
//! };
//! use deck_recorder::{CanvasSize, Ffmpeg, Manifest};
//! use std::{path::Path, sync::Arc};
//!
//! # fn play(sound: deck_recorder::takes::SoundMaker) -> Result<(), Box<dyn std::error::Error>> {
//! let folder = Path::new("/videos/2026-12-26 13-52-51");
//! let media = Arc::new(FfmpegMedia::new(Ffmpeg::locate(None)?));
//! let mut take = Take::load(folder, &Manifest::load(folder)?)?;
//! let unreadable = take.measure(&*media, &Halt::default());
//! let view = TakeStore::open(folder, false).view;
//!
//! let shown = take.shown_tiles(&view);
//! let stage = StageSize::new(1280.0, 720.0);
//! let places = arrange(&take, &shown, &view, LayoutMode::Spiral, None, stage);
//! let sizes = places.iter().map(|place| {
//!     let size = CanvasSize::new(place.rect.width as u32, place.rect.height as u32);
//!     (shown[place.input], size)
//! });
//! let ask = PlayView {
//!     tiles: sizes.collect(),
//!     tracks: view.tracks.clone(),
//!     ..PlayView::default()
//! };
//! let player = Player::open(media, Arc::new(take), sound, Box::new(|shown| {
//!     for (tile, picture) in shown.pictures {
//!         println!("{:?}: video {tile} is {}x{}", shown.at, picture.width(), picture.height());
//!     }
//! }))?;
//! player.set_view(ask);
//! player.play();
//! player.close();
//! # Ok(())
//! # }
//! ```
//!
//! [`fake`] has files and a sound output that a test makes up, and moves by hand.

mod decode;
mod draw;
mod edit;
mod export;
pub mod fake;
mod feeds;
mod film;
mod gif;
mod look;
mod media;
mod mosaic;
mod plan;
mod player;
mod playing;
mod preview;
mod single;
mod snap;
mod sound;
mod still;
mod store;
mod strip;
mod take;
mod view;
mod write;

pub use decode::FfmpegMedia;
pub use draw::{DrawAsk, TextBox, VideoDrawer};
pub use edit::{
    Edit, EditedVideo, KeptPart, Look, MAX_DB, MIN_LENGTH, MarkLayer, NEW_TEXT, SILENT_DB,
    SoundEdit, TextLayer, TrackEdit, gain,
};
pub use export::{SaveEnd, SaveJob, SaveNews, SaveProgress, SaveTo, Saved, save};
pub use film::{
    Film, FilmFormat, FilmPiece, FilmSave, FilmShape, FilmSink, FilmSupport, USUAL_RATES,
    film_rate, film_size, film_tiles, save_film,
};
pub use gif::gif_size;
pub use look::apply_look;
pub use media::{
    About, AboutSound, Halt, KeyAsk, Media, PictureAsk, PictureInfo, PictureStream, Probe,
    SoundAsk, SoundInput, SoundStream, Stopper,
};
pub use mosaic::{
    Arrangement, GAP, Layout, LayoutMode, Placed, StageRect, StageSize, layout, ranks,
};
pub use player::{
    OnPictures, PlayView, Player, PlayerEvent, PlayerProblem, PlayerState, ProblemWith, Seek, Shown,
};
pub use preview::{
    PREVIEW_PICTURES, PREVIEW_STEP, Preview, PreviewTile, cached_preview, forget_preview, preview,
};
pub use single::{ClipFormat, FileLoss, FileSave, save_file};
pub use snap::{
    MIN_PLACE, PlaceHandle, SNAP_REACH, SnapGuides, SnapLines, grow_place, move_place, resize_place,
};
pub use sound::{SOUND_RATE, SoundChain, SoundMaker, SoundOut};
pub use still::{Still, StillError, still, still_size};
pub use store::{
    EDITS_FILE, EditsFile, OpenedTake, RECORD_FILE, TakeStore, VERSION_FILE, VERSIONS_FOLDER,
    VIEW_FILE, Version,
};
pub use strip::KeyPictures;
pub use take::{ALL_VOICES, FILE, MAX_SOUNDS, PROGRAM, Part, Sound, Take, TakeKind, Tile, inside};
pub use view::{CustomLayout, CustomPlace, TakeView, TrackView, arrange, arrange_edited};
pub use write::{
    FfmpegWriter, FileSettings, FileWriter, Foreign, KeptSound, SoundSettings, VideoSettings, Way,
    WriteAsk, Written, extension_for, write_file,
};
