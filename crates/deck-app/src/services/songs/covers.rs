//! The covers of recognized songs: loaded in the background, a few in memory and some on the disk.
//!
//! A cover comes from the address in Shazam's answer and from nowhere else. The server there learns which
//! cover it is and the address of this computer, so nothing is loaded without the user's yes to the question
//! that says so. Failing to load one is not an error: the song is there without its picture.
//!
//! The files are named by a hash of the address, and are gone when the history is switched off.

use crate::services::state::lock;
use deck_core::flume::{self, Sender};
use deck_core::fs::write_atomic;
use deck_songs::Song;
use gpui_kit::RenderImage;
use image::ImageFormat;
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// The name of the thread that loads them. What a panic says there may be about a song.
pub(crate) const COVER_THREAD: &str = "songs-covers";

/// The size that is asked for, also where a cover is shown smaller: so there is one request for it.
const PIXELS: u32 = 400;
/// The largest file that is taken.
#[cfg(feature = "shazam")]
const MOST_BYTES: u64 = 2 * 1024 * 1024;
const MOST_PIXELS: u32 = 2048;
/// The most covers in memory. Each has up to 640 kB of pixels.
const MOST_IN_MEMORY: usize = 24;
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

struct Known {
    address: String,
    cover: Cover,
    /// Larger is later.
    used: u64,
}

#[derive(Default)]
struct Memory {
    known: Vec<Known>,
    uses: u64,
}

impl Memory {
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
        if self.known.len() >= MOST_IN_MEMORY {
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
}

/// The covers. The thread that loads them ends with the last clone.
#[derive(Clone)]
pub(super) struct Covers {
    memory: Arc<Mutex<Memory>>,
    folder: PathBuf,
    is_kept: Arc<AtomicBool>,
    wanted: Sender<String>,
}

impl Covers {
    /// None yet. `arrived` hears of each one that is loaded or missing.
    pub fn new(
        fetch: Arc<dyn FetchPicture>,
        folder: PathBuf,
        is_kept: bool,
        arrived: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (wanted, wishes) = flume::unbounded::<String>();
        let memory: Arc<Mutex<Memory>> = Arc::default();
        let is_kept = Arc::new(AtomicBool::new(is_kept));
        let covers = Self {
            memory: memory.clone(),
            folder: folder.clone(),
            is_kept: is_kept.clone(),
            wanted,
        };
        let work = move || {
            for address in wishes {
                let picture = load(&*fetch, &address, &folder, &is_kept);
                let cover = picture.map_or_else(
                    |reason| {
                        log::info!("the cover of a song was not loaded: {reason}");
                        Cover::Missing
                    },
                    Cover::Ready,
                );
                lock(&memory).put(&address, cover);
                arrived();
            }
        };
        (std::thread::Builder::new().name(COVER_THREAD.into())).spawn(work)?;
        Ok(covers)
    }

    /// The cover of a song, which begins to load if it is not known yet.
    pub fn get(&self, song: &Song) -> Cover {
        let Some(address) = song.pictures.cover_for(PIXELS) else {
            return Cover::Missing;
        };
        let mut memory = lock(&self.memory);
        if let Some(known) = memory.find(&address) {
            return known;
        }
        memory.put(&address, Cover::Loading);
        // Fails when the thread is gone, and then it stays without a picture.
        let _ = self.wanted.send(address);
        Cover::Loading
    }

    /// Whether they may be on the disk. If not, those that are there are deleted.
    pub fn keep(&self, is_kept: bool) {
        self.is_kept.store(is_kept, Ordering::Release);
        if !is_kept {
            delete_all(&self.folder);
        }
    }
}

fn delete_all(folder: &Path) {
    if let Err(error) = std::fs::remove_dir_all(folder)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("the covers of songs were not deleted: {error}");
    }
}

fn load(
    fetch: &dyn FetchPicture,
    address: &str,
    folder: &Path,
    is_kept: &AtomicBool,
) -> Result<Arc<RenderImage>, String> {
    let file = folder.join(file_name(address));
    if let Ok(content) = std::fs::read(&file) {
        if let Ok(picture) = decode(&content) {
            // The ones that are looked at stay the longest.
            let touched = std::fs::File::options().append(true).open(&file);
            let _ = touched.and_then(|file| file.set_modified(SystemTime::now()));
            return Ok(picture);
        }
        // Damaged; it is only a copy.
        let _ = std::fs::remove_file(&file);
    }
    let content = fetch.fetch(address)?;
    let picture = decode(&content)?;
    if is_kept.load(Ordering::Acquire) {
        match write_atomic(&file, &content) {
            Ok(()) => trim(folder, MOST_FILES, MOST_ON_DISK),
            Err(error) => log::warn!("the cover of a song was not kept: {error}"),
        }
        // Switched off meanwhile.
        if !is_kept.load(Ordering::Acquire) {
            delete_all(folder);
        }
    }
    Ok(picture)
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

fn decode(content: &[u8]) -> Result<Arc<RenderImage>, String> {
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
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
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
    use std::time::Duration;

    /// Answers with a green picture, and counts how often it is asked.
    #[derive(Default)]
    struct Server {
        asked: Mutex<Vec<String>>,
        is_broken: AtomicBool,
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
            match covers.get(song) {
                Cover::Loading => assert!(std::time::Instant::now() < until),
                other => return other,
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn covers(server: &Arc<Server>, folder: &Path, is_kept: bool) -> Covers {
        Covers::new(server.clone(), folder.to_owned(), is_kept, || {}).unwrap()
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
        assert!(matches!(covers.get(&bare), Cover::Missing));
    }

    #[test]
    fn memory_and_disk_have_limits() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::default());
        let covers = covers(&server, dir.path(), true);
        for number in 0..MOST_IN_MEMORY + 5 {
            wait(&covers, &song(number));
        }
        assert_eq!(lock(&covers.memory).known.len(), MOST_IN_MEMORY);
        let count = || std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(count(), MOST_IN_MEMORY + 5);
        trim(dir.path(), 3, u64::MAX);
        assert_eq!(count(), 3);
        trim(dir.path(), 3, 1);
        assert_eq!(count(), 0);
    }

    #[test]
    fn only_pictures_of_a_known_kind_are_read() {
        assert!(decode(&picture(ImageFormat::Png)).is_ok());
        assert!(decode(b"<svg></svg>").is_err());
        assert!(decode(b"GIF89a").is_err());
        assert!(decode(&picture(ImageFormat::Jpeg)[..40]).is_err());
    }
}
