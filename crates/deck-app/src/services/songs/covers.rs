//! The covers of recognized songs: loaded in the background, a few in memory and some on the disk.
//!
//! A cover comes from the address in Shazam's answer and from nowhere else. The server there learns which
//! cover it is and the address of this computer, so nothing is loaded without the user's yes to the question
//! that says so. Failing to load one is not an error: the song is there without its picture.
//!
//! Covers wait in a line, so what was true when one was asked for may be over when its turn comes. The thread
//! that loads them looks again before each request: whether the yes still stands, and whether the song is still
//! in the history or on the screen ([`Songs`]).
//!
//! The files are named by a hash of the address. Only covers of songs in the history have one, and none if the
//! history is switched off.

use crate::services::state::lock;
use deck_core::flume::{self, Sender};
use deck_core::fs::{FsError, write_atomic};
use deck_songs::Song;
use gpui_kit::RenderImage;
use image::{ImageFormat, RgbaImage};
use sha2::{Digest as _, Sha256};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

/// The name of the thread that loads them. What a panic says there may be about a song.
pub(crate) const COVER_THREAD: &str = "songs-covers";

/// The size that is asked for, also where a cover is shown smaller: so there is one request for it.
const PIXELS: u32 = 400;
/// The largest file that is taken.
#[cfg(feature = "shazam")]
const MOST_BYTES: u64 = 2 * 1024 * 1024;
const MOST_PIXELS: u32 = 2048;
/// The size in a list, which is enough for a screen with twice the pixels.
const SMALL_PIXELS: u32 = 96;
/// The most covers in memory. Each has up to 640 kB of pixels.
const MOST_IN_MEMORY: usize = 24;
/// The same for the small ones, with 37 kB each. There have to be more than fit into a window: otherwise
/// drawing the list would load them without an end.
const MOST_SMALL: usize = 160;
/// The most files, and how large they may be together.
const MOST_FILES: usize = 500;
const MOST_ON_DISK: u64 = 40 * 1024 * 1024;

/// Gets a picture from its address. Tests have one that is not on any network.
pub trait FetchPicture: Send + Sync {
    /// The content of the picture. It blocks. The reason of an error does not name the address.
    fn fetch(&self, address: &str) -> Result<Vec<u8>, String>;
}

/// The cover of a song.
#[derive(Clone)]
pub enum Cover {
    /// There is none, it could not be loaded, or it may not be.
    Missing,
    /// It is on its way.
    Loading,
    /// The picture.
    Ready(Arc<RenderImage>),
}

/// How large a cover is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverSize {
    /// As the picture of the one song that it is about.
    Large,
    /// In a row of a list.
    Small,
}

struct Known {
    address: String,
    cover: Cover,
    /// Larger is later.
    used: u64,
}

struct Memory {
    known: Vec<Known>,
    uses: u64,
    most: usize,
}

impl Memory {
    fn new(most: usize) -> Self {
        Self {
            known: Vec::new(),
            uses: 0,
            most,
        }
    }

    fn find(&mut self, address: &str) -> Option<Cover> {
        self.uses += 1;
        let known = self
            .known
            .iter_mut()
            .find(|known| known.address == address)?;
        known.used = self.uses;
        Some(known.cover.clone())
    }

    fn put(&mut self, address: &str, cover: Cover) {
        self.uses += 1;
        self.known.retain(|known| known.address != address);
        if self.known.len() >= self.most {
            let oldest = self.known.iter().enumerate().min_by_key(|(_, it)| it.used);
            if let Some((oldest, _)) = oldest {
                self.known.swap_remove(oldest);
            }
        }
        self.known.push(Known {
            address: address.to_owned(),
            cover,
            used: self.uses,
        });
    }

    /// Forgets that a cover is on its way, so that it can be asked for again.
    fn give_up(&mut self, address: &str) {
        (self.known).retain(|it| it.address != address || !matches!(it.cover, Cover::Loading));
    }
}

/// The songs whose covers may be loaded, by the addresses of the covers.
#[derive(Default)]
struct Songs {
    /// Whether there may be files.
    is_kept: bool,
    /// Those in the history.
    listed: HashSet<String>,
    /// The one that was recognized last, which is on the screen.
    latest: Option<String>,
    /// Whether that one is about to come into the history.
    is_coming: bool,
}

impl Songs {
    fn may_load(&self, address: &str) -> bool {
        self.listed.contains(address) || self.latest.as_deref() == Some(address)
    }

    fn may_keep(&self, address: &str) -> bool {
        let is_coming = self.is_coming && self.latest.as_deref() == Some(address);
        self.is_kept && (is_coming || self.listed.contains(address))
    }
}

/// A cover that is to be loaded.
struct Wish {
    address: String,
    size: CoverSize,
}

/// What the thread that loads them shares with [`Covers`].
struct Shelf {
    large: Mutex<Memory>,
    small: Mutex<Memory>,
    folder: PathBuf,
    /// Held while files are written or deleted, so never wait for it on the main thread.
    songs: Mutex<Songs>,
}

impl Shelf {
    fn memory(&self, size: CoverSize) -> MutexGuard<'_, Memory> {
        lock(match size {
            CoverSize::Large => &self.large,
            CoverSize::Small => &self.small,
        })
    }

    fn file(&self, address: &str) -> PathBuf {
        self.folder.join(file_name(address))
    }
}

/// The covers. The thread that loads them ends with the last clone.
#[derive(Clone)]
pub(super) struct Covers {
    shelf: Arc<Shelf>,
    wanted: Sender<Wish>,
}

impl Covers {
    /// None yet. `may_ask` says whether there may be a request now, and `arrived` hears of each cover that is
    /// loaded or missing.
    pub fn new(
        fetch: Arc<dyn FetchPicture>,
        folder: PathBuf,
        is_kept: bool,
        may_ask: impl Fn() -> bool + Send + 'static,
        arrived: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (wanted, wishes) = flume::unbounded::<Wish>();
        let shelf = Arc::new(Shelf {
            large: Mutex::new(Memory::new(MOST_IN_MEMORY)),
            small: Mutex::new(Memory::new(MOST_SMALL)),
            folder,
            songs: Mutex::new(Songs {
                is_kept,
                ..Songs::default()
            }),
        });
        let covers = Self {
            shelf: shelf.clone(),
            wanted,
        };
        let work = move || {
            for wish in wishes {
                // Nobody is told of one that was given up: they would only ask again.
                if fulfil(&wish, &*fetch, &may_ask, &shelf) {
                    arrived();
                }
            }
        };
        (std::thread::Builder::new().name(COVER_THREAD.into())).spawn(work)?;
        Ok(covers)
    }

    /// The cover of a song, which begins to load if it is not known yet.
    pub fn get(&self, song: &Song, size: CoverSize) -> Cover {
        let Some(address) = address_of(song) else {
            return Cover::Missing;
        };
        let mut memory = self.shelf.memory(size);
        if let Some(known) = memory.find(&address) {
            return known;
        }
        memory.put(&address, Cover::Loading);
        // Fails when the thread is gone, and then it stays without a picture.
        let _ = self.wanted.send(Wish { address, size });
        Cover::Loading
    }

    /// Whether they may be on the disk. If not, those that are there are deleted.
    pub fn keep(&self, is_kept: bool) {
        let mut songs = lock(&self.shelf.songs);
        songs.is_kept = is_kept;
        if !is_kept {
            delete_all(&self.shelf.folder);
        }
    }

    /// A song was recognized. It is shown, and comes into the history next.
    pub fn expect(&self, song: &Song) {
        let mut songs = lock(&self.shelf.songs);
        songs.latest = address_of(song);
        songs.is_coming = true;
    }

    /// These songs are in the history now, and no others. The files of those that are gone are deleted, whether
    /// the user removed them or there were too many; songs of one album may share one. A cover stays in memory,
    /// so that nobody is asked again if the song comes back.
    pub fn follow<'a>(&self, history: impl IntoIterator<Item = &'a Song>) {
        let listed = history.into_iter().filter_map(address_of).collect();
        let mut songs = lock(&self.shelf.songs);
        let mut gone = std::mem::replace(&mut songs.listed, listed);
        if std::mem::take(&mut songs.is_coming) {
            gone.extend(songs.latest.clone());
        }
        for address in gone.difference(&songs.listed) {
            delete(&self.shelf.file(address));
        }
    }

    /// Deletes the files that belong to no song of the history, such as those that were left behind when the
    /// program was ended.
    pub fn tidy(&self) {
        let songs = lock(&self.shelf.songs);
        let names: HashSet<_> = songs.listed.iter().map(|it| file_name(it)).collect();
        let files = std::fs::read_dir(&self.shelf.folder).into_iter().flatten();
        for file in files.flatten() {
            if !(file.file_name().to_str()).is_some_and(|name| names.contains(name)) {
                delete(&file.path());
            }
        }
    }

    /// Forgets all of them, in memory and on the disk. What still waits is not asked for.
    pub fn clear(&self) {
        let mut songs = lock(&self.shelf.songs);
        *songs = Songs {
            is_kept: songs.is_kept,
            ..Songs::default()
        };
        for size in [CoverSize::Large, CoverSize::Small] {
            self.shelf.memory(size).known.clear();
        }
        delete_all(&self.shelf.folder);
    }
}

fn address_of(song: &Song) -> Option<String> {
    song.pictures.cover_for(PIXELS)
}

/// Loads a cover into the memory, unless it may not be loaded any more: then it is false, and the cover can be
/// asked for again. One that came over the network is there in both sizes then, so that it is not asked for twice
/// where there are no files.
fn fulfil(
    wish: &Wish,
    fetch: &dyn FetchPicture,
    may_ask: &dyn Fn() -> bool,
    shelf: &Shelf,
) -> bool {
    let Wish { address, size } = wish;
    // It came with the other size meanwhile.
    if let Some(Cover::Ready(_)) = shelf.memory(*size).find(address) {
        return true;
    }
    let may_load = || may_ask() && lock(&shelf.songs).may_load(address);
    let loaded = may_load().then(|| load(fetch, address, shelf));
    // The user may have deleted everything while the server took its time.
    let Some(loaded) = loaded.filter(|_| may_load()) else {
        shelf.memory(*size).give_up(address);
        return false;
    };
    let put = |size: CoverSize, picture: RgbaImage| {
        let frame = image::Frame::new(picture);
        let cover = Cover::Ready(Arc::new(RenderImage::new(vec![frame])));
        shelf.memory(size).put(address, cover);
    };
    match loaded {
        Ok((picture, is_new)) => {
            if is_new || *size == CoverSize::Small {
                put(CoverSize::Small, shrunk(&picture));
            }
            if is_new || *size == CoverSize::Large {
                put(CoverSize::Large, picture);
            }
        }
        Err(reason) => {
            log::info!("the cover of a song was not loaded: {reason}");
            shelf.memory(*size).put(address, Cover::Missing);
        }
    }
    true
}

fn shrunk(picture: &RgbaImage) -> RgbaImage {
    if picture.width().max(picture.height()) <= SMALL_PIXELS {
        return picture.clone();
    }
    let largest = f64::from(picture.width().max(picture.height()));
    let side = |side: u32| {
        let side = f64::from(side) * f64::from(SMALL_PIXELS) / largest;
        (side.round() as u32).max(1)
    };
    let (width, height) = (side(picture.width()), side(picture.height()));
    image::imageops::thumbnail(picture, width, height)
}

fn delete_all(folder: &Path) {
    if let Err(error) = std::fs::remove_dir_all(folder)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("the covers of songs were not deleted: {error}");
    }
}

fn delete(file: &Path) {
    if let Err(error) = std::fs::remove_file(file)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        let error = error.kind();
        log::warn!("the cover of a song was not deleted: {error}");
    }
}

/// The picture, and whether it came over the network.
fn load(
    fetch: &dyn FetchPicture,
    address: &str,
    shelf: &Shelf,
) -> Result<(RgbaImage, bool), String> {
    let file = shelf.file(address);
    if let Ok(content) = std::fs::read(&file) {
        if let Ok(picture) = decode(&content) {
            // The ones that are looked at stay the longest.
            let touched = std::fs::File::options().append(true).open(&file);
            let _ = touched.and_then(|file| file.set_modified(SystemTime::now()));
            return Ok((picture, false));
        }
        // Damaged; it is only a copy.
        let _ = std::fs::remove_file(&file);
    }
    let content = fetch.fetch(address)?;
    let picture = decode(&content)?;
    // Held until it is written, so that whoever deletes the song meanwhile deletes the file after it.
    let songs = lock(&shelf.songs);
    if songs.may_keep(address) {
        match write_atomic(&file, &content) {
            Ok(()) => trim(&shelf.folder, MOST_FILES, MOST_ON_DISK),
            Err(error) => log::warn!("the cover of a song was not kept: {}", why(&error)),
        }
    }
    Ok((picture, true))
}

/// What went wrong with a file, without its name: that is made from the address of the cover, and whoever has
/// the log could try the covers there are.
fn why(error: &FsError) -> String {
    match error {
        FsError::Read { source, .. } | FsError::Write { source, .. } => source.kind().to_string(),
        _ => "the file is not as it should be".to_owned(),
    }
}

/// The name says nothing about the song.
fn file_name(address: &str) -> String {
    let mut name = String::new();
    for byte in Sha256::digest(address.as_bytes()) {
        // Writing into a string does not fail.
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// Deletes the files that were not looked at for the longest time, until the rest is within the limits.
fn trim(folder: &Path, most_files: usize, most_bytes: u64) {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<_> = files
        .filter_map(|file| {
            let about = file.metadata().ok()?;
            Some((about.modified().ok()?, about.len(), file.path()))
        })
        .collect();
    files.sort_by_key(|(modified, ..)| std::cmp::Reverse(*modified));
    let mut bytes = 0;
    for (index, (_, size, file)) in files.into_iter().enumerate() {
        bytes += size;
        if index >= most_files || bytes > most_bytes {
            // One that stays is deleted with the next one.
            let _ = std::fs::remove_file(file);
        }
    }
}

fn decode(content: &[u8]) -> Result<RgbaImage, String> {
    let format = image::guess_format(content).map_err(|_| "it is no picture".to_owned())?;
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
        return Err("it is another kind of picture".to_owned());
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(content), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MOST_PIXELS);
    limits.max_image_height = Some(MOST_PIXELS);
    reader.limits(limits);
    let picture = reader.decode();
    let mut picture = picture.map_err(|error| error.to_string())?.into_rgba8();
    // GPUI wants blue first.
    for pixel in picture.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(picture)
}

/// Gets pictures over the network.
#[cfg(feature = "shazam")]
pub(crate) struct Http(ureq::Agent);

#[cfg(feature = "shazam")]
impl Http {
    pub fn new() -> Self {
        // Deprecated only for its lack of post-quantum key exchange, see `deck_palette`'s `HttpFetch`.
        #[allow(deprecated)]
        let crypto = Arc::new(rustls::crypto::ring::default_provider());
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(crypto)
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(std::time::Duration::from_secs(10)))
            .https_only(true)
            // Not to another address than the one in the answer.
            .max_redirects(0)
            .user_agent(concat!("RizzyDeck/", env!("CARGO_PKG_VERSION")))
            .build();
        Self(config.into())
    }
}

#[cfg(feature = "shazam")]
impl FetchPicture for Http {
    fn fetch(&self, address: &str) -> Result<Vec<u8>, String> {
        use ureq::Error;
        // Not in the words of the error, which may name the address.
        let why = |error| match error {
            Error::StatusCode(status) => format!("the server answered {status}"),
            Error::Timeout(_) => "the server did not answer in time".to_owned(),
            Error::BodyExceedsLimit(_) => "it is too large".to_owned(),
            _ => "the server cannot be reached".to_owned(),
        };
        let mut response = self.0.get(address).call().map_err(why)?;
        if response.status() != 200 {
            return Err(format!(
                "the server answered {}",
                response.status().as_u16()
            ));
        }
        let body = response.body_mut().with_config().limit(MOST_BYTES);
        body.read_to_vec().map_err(why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// Answers with a green picture, and counts how often it is asked.
    #[derive(Default)]
    struct Server {
        asked: Mutex<Vec<String>>,
        is_broken: AtomicBool,
        /// Held by a test, it lets a request wait.
        gate: Mutex<()>,
    }

    fn picture(format: ImageFormat) -> Vec<u8> {
        let red = image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]));
        let mut file = std::io::Cursor::new(Vec::new());
        red.write_to(&mut file, format).unwrap();
        file.into_inner()
    }

    impl FetchPicture for Server {
        fn fetch(&self, address: &str) -> Result<Vec<u8>, String> {
            lock(&self.asked).push(address.to_owned());
            drop(lock(&self.gate));
            match self.is_broken.load(Ordering::Relaxed) {
                true => Err("broken".into()),
                false => Ok(picture(ImageFormat::Jpeg)),
            }
        }
    }

    fn song(number: usize) -> Song {
        let mut song = Song::new("Title", "Artist");
        song.pictures.cover = Some(format!("https://images.example.com/{number}.jpg"));
        song
    }

    fn wait(covers: &Covers, song: &Song) -> Cover {
        let until = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            match covers.get(song, CoverSize::Large) {
                Cover::Loading => assert!(std::time::Instant::now() < until),
                other => return other,
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// With the songs 0 to 39 in the history.
    fn covers(server: &Arc<Server>, folder: &Path, is_kept: bool) -> Covers {
        let folder = folder.to_owned();
        let covers = Covers::new(server.clone(), folder, is_kept, || true, || {}).unwrap();
        covers.follow(&songs(0..40));
        covers
    }

    fn songs(numbers: impl IntoIterator<Item = usize>) -> Vec<Song> {
        numbers.into_iter().map(song).collect()
    }

    fn address(number: usize) -> String {
        address_of(&song(number)).unwrap()
    }

    /// Waits until this many requests were made.
    fn asked(server: &Server, count: usize) {
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while lock(&server.asked).len() < count {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn files(folder: &Path) -> usize {
        std::fs::read_dir(folder).map_or(0, Iterator::count)
    }

    #[test]
    fn a_cover_is_asked_for_once_also_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("covers");
        let server = Arc::new(Server::default());
        for _ in 0..2 {
            let covers = covers(&server, &folder, true);
            for _ in 0..2 {
                let Cover::Ready(picture) = wait(&covers, &song(1)) else {
                    panic!("no picture");
                };
                // Blue is first.
                assert!(picture.as_bytes(0).unwrap()[2] > 200);
            }
        }
        assert_eq!(
            *lock(&server.asked),
            ["https://images.example.com/1.jpg"],
            "only from the address in the answer"
        );
        let names: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().collect();
        let name = names[0].file_name().to_string_lossy().into_owned();
        assert_eq!((names.len(), name.len()), (1, 64));
    }

    #[test]
    fn without_a_history_nothing_is_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("covers");
        let server = Arc::new(Server::default());
        let covers = covers(&server, &folder, false);
        assert!(matches!(wait(&covers, &song(1)), Cover::Ready(_)));
        assert!(!folder.exists());
        covers.keep(true);
        wait(&covers, &song(2));
        assert!(folder.exists());
        covers.keep(false);
        assert!(!folder.exists());
    }

    #[test]
    fn a_cover_that_fails_is_missing_and_is_not_asked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::default());
        server.is_broken.store(true, Ordering::Relaxed);
        let covers = covers(&server, dir.path(), true);
        for _ in 0..3 {
            assert!(matches!(wait(&covers, &song(1)), Cover::Missing));
        }
        assert_eq!(lock(&server.asked).len(), 1);
        let bare = Song::new("Title", "Artist");
        assert!(matches!(
            covers.get(&bare, CoverSize::Large),
            Cover::Missing
        ));
    }

    #[test]
    fn memory_and_disk_have_limits() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::default());
        let covers = covers(&server, dir.path(), true);
        for number in 0..MOST_IN_MEMORY + 5 {
            wait(&covers, &song(number));
        }
        assert_eq!(lock(&covers.shelf.large).known.len(), MOST_IN_MEMORY);
        let count = || std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(count(), MOST_IN_MEMORY + 5);
        trim(dir.path(), 3, u64::MAX);
        assert_eq!(count(), 3);
        trim(dir.path(), 3, 1);
        assert_eq!(count(), 0);
    }

    #[test]
    fn one_request_is_enough_for_both_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::default());
        let covers = covers(&server, dir.path(), false);
        covers.get(&song(1), CoverSize::Small);
        wait(&covers, &song(1));
        assert!(matches!(
            covers.get(&song(1), CoverSize::Small),
            Cover::Ready(_)
        ));
        assert_eq!(lock(&server.asked).len(), 1);
        let small = shrunk(&RgbaImage::new(400, 200));
        assert_eq!(small.dimensions(), (SMALL_PIXELS, SMALL_PIXELS / 2));
        assert_eq!(shrunk(&RgbaImage::new(8, 8)).dimensions(), (8, 8));
    }

    #[test]
    fn the_file_goes_with_the_last_song_that_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("covers");
        let server = Arc::new(Server::default());
        let covers = covers(&server, &folder, true);
        for number in 1..=3 {
            wait(&covers, &song(number));
        }
        covers.follow(&songs([1, 1, 2, 3]));
        covers.follow(&songs([1, 2, 3]));
        assert_eq!(
            files(&folder),
            3,
            "another song of the album is still there"
        );
        covers.follow(&songs([2, 3]));
        assert_eq!(files(&folder), 2);
        assert!(matches!(wait(&covers, &song(1)), Cover::Ready(_)));
        assert_eq!(lock(&server.asked).len(), 3, "it is still in memory");
        covers.clear();
        assert!(!folder.exists());
        covers.follow(&songs([2]));
        wait(&covers, &song(2));
        assert_eq!(lock(&server.asked).len(), 4);
    }

    #[test]
    fn what_waits_is_not_asked_for_after_the_yes_is_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::default());
        let is_allowed = Arc::new(AtomicBool::new(true));
        let may_ask = {
            let is_allowed = is_allowed.clone();
            move || is_allowed.load(Ordering::Acquire)
        };
        let folder = dir.path().to_owned();
        let covers = Covers::new(server.clone(), folder, true, may_ask, || {}).unwrap();
        covers.follow(&songs(0..5));
        let gate = lock(&server.gate);
        for number in 0..5 {
            covers.get(&song(number), CoverSize::Small);
        }
        asked(&server, 1);
        is_allowed.store(false, Ordering::Release);
        drop(gate);
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while !lock(&covers.shelf.small).known.is_empty() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(*lock(&server.asked), [address(0)]);
        // With another yes they come after all.
        is_allowed.store(true, Ordering::Release);
        assert!(matches!(wait(&covers, &song(4)), Cover::Ready(_)));
    }

    #[test]
    fn what_waits_is_not_asked_for_after_its_song_was_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("covers");
        let server = Arc::new(Server::default());
        let covers = covers(&server, &folder, true);
        let gate = lock(&server.gate);
        for number in 0..5 {
            covers.get(&song(number), CoverSize::Large);
        }
        asked(&server, 1);
        // The first one is on its way, the third one stays.
        covers.follow(&songs([2]));
        drop(gate);
        assert!(matches!(wait(&covers, &song(2)), Cover::Ready(_)));
        assert_eq!(*lock(&server.asked), [address(0), address(2)]);
        assert_eq!(files(&folder), 1);
    }

    #[test]
    fn a_view_that_is_not_gone_yet_brings_nothing_back_after_clearing() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("covers");
        let server = Arc::new(Server::default());
        let covers = covers(&server, &folder, true);
        covers.expect(&song(1));
        wait(&covers, &song(1));
        covers.clear();
        covers.get(&song(1), CoverSize::Large);
        // One that may be loaded comes after it.
        covers.expect(&song(50));
        wait(&covers, &song(50));
        assert_eq!(*lock(&server.asked), [address(1), address(50)]);
        assert_eq!(files(&folder), 1);
    }

    #[test]
    fn a_new_song_has_a_file_only_if_it_comes_into_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("covers");
        let server = Arc::new(Server::default());
        let covers = covers(&server, &folder, true);
        covers.expect(&song(50));
        wait(&covers, &song(50));
        assert_eq!(files(&folder), 1, "before it is in the history");
        covers.follow(&songs([50]));
        assert_eq!(files(&folder), 1);
        covers.expect(&song(51));
        wait(&covers, &song(51));
        covers.follow(&songs([50]));
        assert_eq!(files(&folder), 1);
        // The answer had another cover than the entry that it went into. It is shown, and has no file.
        covers.expect(&song(52));
        covers.follow(&songs([50]));
        assert!(matches!(wait(&covers, &song(52)), Cover::Ready(_)));
        assert_eq!(files(&folder), 1);
    }

    #[test]
    fn files_that_belong_to_no_song_are_tidied_up() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::default());
        let covers = covers(&server, dir.path(), true);
        for number in [1, 2] {
            wait(&covers, &song(number));
        }
        let again = Covers::new(server, dir.path().to_owned(), true, || true, || {}).unwrap();
        again.follow(&songs([2]));
        again.tidy();
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].file_name().to_str(), Some(&*file_name(&address(2))));
    }

    #[test]
    fn an_error_about_a_file_does_not_name_it() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("covers");
        std::fs::write(&folder, "a file where the folder should be").unwrap();
        let name = file_name(&address(1));
        let error = write_atomic(folder.join(&name), b"x").unwrap_err();
        assert!(error.to_string().contains(&name));
        assert!(!why(&error).contains(&name), "{}", why(&error));
    }

    #[test]
    fn only_pictures_of_a_known_kind_are_read() {
        assert!(decode(&picture(ImageFormat::Png)).is_ok());
        assert!(decode(b"<svg></svg>").is_err());
        assert!(decode(b"GIF89a").is_err());
        assert!(decode(&picture(ImageFormat::Jpeg)[..40]).is_err());
    }
}
