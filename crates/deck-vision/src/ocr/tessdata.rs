//! The data that Tesseract needs for each language: the files that this application has downloaded, and one
//! folder for them and those of the system together.
//!
//! What is downloaded comes from one fixed state of a repository of Tesseract itself, over HTTPS, and has to
//! be the file whose size and SHA-256 are in `data/tessdata.json`. It is put in its place only then, and at
//! once. The request says which language, and nothing else about the user.

use crate::Cancel;
use crate::language::{Language, Tag};
use deck_core::fs::{FsError, write_atomic};
use deck_core::serde_json;
use sha2::{Digest as _, Sha256};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use ureq::Agent;
use ureq::tls::TlsConfig;

/// Where the data comes from. The commit is the one of `data/tessdata.json`.
pub const SOURCE: &str = "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/87416418657359cb625c412a48b6e1d6d41c29bd";

/// How long a server may take to be there, and to send anything more.
const CONNECT: Duration = Duration::from_secs(15);
const SILENCE: Duration = Duration::from_secs(30);
/// How often a cancellation is looked for.
const TICK: Duration = Duration::from_millis(20);
/// How much is read at a time.
const PART: usize = 64 * 1024;

/// Why there is no data for a language after a download.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DownloadError {
    /// The engine gets no data itself, or nobody has any for this language.
    #[error("there is nothing to download for it")]
    NotOffered,
    /// The server did not answer, or stopped.
    #[error("GitHub cannot be reached: {0}")]
    Offline(String),
    /// The server answered with this status.
    #[error("GitHub answered with the error {0}")]
    Refused(u16),
    /// It is not the file that was expected.
    #[error("what arrived is not the right file, so it was not kept. Try again later")]
    Damaged,
    /// [`Cancel::cancel`] was called.
    #[error("the download was cancelled")]
    Cancelled,
    /// It could not be stored.
    #[error("the file could not be stored: {0}")]
    File(String),
}

impl From<FsError> for DownloadError {
    fn from(error: FsError) -> Self {
        Self::File(error.to_string())
    }
}

/// A file as it was published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Published {
    pub size: u64,
    /// In small letters.
    sha256: String,
}

/// The file for a language, if there is one.
pub(super) fn published(language: &Tag) -> Option<Published> {
    static TABLE: LazyLock<serde_json::Value> = LazyLock::new(|| {
        let table = serde_json::from_str(include_str!("../../data/tessdata.json"));
        // It is a part of the program, and a test reads all of it.
        table.unwrap_or_default()
    });
    let file = &TABLE["files"][language.language()?.tesseract];
    Some(Published {
        size: file["size"].as_u64()?,
        sha256: file["sha256"].as_str()?.to_owned(),
    })
}

fn file_name(language: &Language) -> String {
    format!("{}.traineddata", language.tesseract)
}

/// The folders for data of this application.
#[derive(Debug, Clone)]
pub(super) struct Folders {
    /// What was downloaded.
    pub own: PathBuf,
    /// Links to that and to the data of the system. It can be made anew at any time.
    together: PathBuf,
}

impl Folders {
    pub fn new(data: &Path, cache: &Path) -> Self {
        Self {
            own: data.join("tessdata"),
            together: cache.join("tessdata"),
        }
    }

    /// The languages that were downloaded.
    pub fn own(&self) -> Vec<Tag> {
        let is_there = |language: &&Language| self.own.join(file_name(language)).is_file();
        let languages = Language::all().iter().filter(is_there);
        languages.map(|language| Tag::new(language.tag)).collect()
    }

    /// Makes one folder with the data for all of these, and returns it. `system` is where Tesseract has
    /// its own, if it says so.
    pub fn together(
        &self,
        languages: &[Tag],
        system: Option<&Path>,
        program: &Path,
    ) -> io::Result<PathBuf> {
        std::fs::create_dir_all(&self.together)?;
        for language in languages.iter().filter_map(Tag::language) {
            let name = file_name(language);
            let places = std::iter::once(self.own.clone())
                .chain(system.map(Path::to_owned))
                .chain(usual_places(program));
            let mut files = places.map(|place| place.join(&name));
            let file = files.find(|file| file.is_file()).ok_or_else(|| {
                let reason = format!("the data for {} was not found", language.name);
                io::Error::new(io::ErrorKind::NotFound, reason)
            })?;
            link(&std::path::absolute(file)?, &self.together.join(name))?;
        }
        Ok(self.together.clone())
    }

    /// Gets the file for a language, see [`super::TextReader::download`].
    pub fn download(
        &self,
        source: &str,
        language: &Tag,
        progress: &mut dyn FnMut(u64),
        cancel: &Cancel,
    ) -> Result<(), DownloadError> {
        let known = language.language().ok_or(DownloadError::NotOffered)?;
        let expected = published(language).ok_or(DownloadError::NotOffered)?;
        self.fetch(source, known, &expected, progress, cancel)
    }

    fn fetch(
        &self,
        source: &str,
        language: &Language,
        expected: &Published,
        progress: &mut dyn FnMut(u64),
        cancel: &Cancel,
    ) -> Result<(), DownloadError> {
        // No test may get anything from the real one.
        #[cfg(test)]
        assert!(source.starts_with("http://127.0.0.1:"), "a real address");
        let name = file_name(language);
        let content = fetch(&format!("{source}/{name}"), expected.size, progress, cancel)?;
        let sum: String = (Sha256::digest(&content).iter())
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if content.len() as u64 != expected.size || sum != expected.sha256 {
            return Err(DownloadError::Damaged);
        }
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        Ok(write_atomic(self.own.join(name), content)?)
    }
}

/// Where the data of the system may be, for a Tesseract that does not say it.
fn usual_places(program: &Path) -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = std::env::var_os("TESSDATA_PREFIX")
        .map(PathBuf::from)
        .into_iter()
        .flat_map(|place| [place.join("tessdata"), place])
        .collect();
    // Beside the program, as on Windows, and where Homebrew has it.
    if let Some(folder) = program.parent() {
        places.extend([folder.join("tessdata"), folder.join("../share/tessdata")]);
    }
    places.extend(
        [
            "/usr/share/tessdata",
            "/usr/share/tesseract-ocr/5/tessdata",
            "/usr/share/tesseract-ocr/4.00/tessdata",
            "/usr/share/tesseract/tessdata",
        ]
        .map(PathBuf::from),
    );
    places
}

/// Puts `file` at `place` as well, unless it is there already.
#[cfg(unix)]
fn link(file: &Path, place: &Path) -> io::Result<()> {
    match std::fs::read_link(place) {
        Ok(target) if target == file => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        // Another link, or no link.
        _ => std::fs::remove_file(place)?,
    }
    std::os::unix::fs::symlink(file, place)
}

/// The same with a copy, as links need a permission on Windows.
#[cfg(not(unix))]
fn link(file: &Path, place: &Path) -> io::Result<()> {
    let from = file.metadata()?;
    let is_there = place.metadata().is_ok_and(|copy| {
        let is_newer = copy.modified().ok() >= from.modified().ok();
        copy.is_file() && copy.len() == from.len() && is_newer
    });
    if is_there {
        return Ok(());
    }
    write_atomic(place, std::fs::read(file)?).map_err(io::Error::other)
}

/// Ends the requests of an agent, wherever they are.
struct Ending(Option<Agent>);

impl Drop for Ending {
    fn drop(&mut self) {
        if let Some(agent) = self.0.take() {
            agent.shutdown();
        }
    }
}

type Part = Result<Vec<u8>, DownloadError>;

/// What is at an address, if that is not more than `size` bytes.
fn fetch(
    address: &str,
    size: u64,
    progress: &mut dyn FnMut(u64),
    cancel: &Cancel,
) -> Result<Vec<u8>, DownloadError> {
    let agent = agent(address.starts_with("https://"));
    let ending = Ending(Some(agent.clone()));
    let (sender, parts) = flume::bounded::<Part>(4);
    let address = address.to_owned();
    // On a thread of its own, as waiting for a server cannot be interrupted from this one.
    std::thread::Builder::new()
        .name("language data".into())
        .spawn(move || {
            if let Err(error) = read(&agent, &address, &sender) {
                // Nobody waits for it after a cancellation.
                let _ = sender.send(Err(error));
            }
        })
        .map_err(|error| DownloadError::File(error.to_string()))?;
    let mut content = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        match parts.recv_timeout(TICK) {
            Ok(part) => content.extend(part?),
            Err(flume::RecvTimeoutError::Timeout) => continue,
            Err(flume::RecvTimeoutError::Disconnected) => break,
        }
        if content.len() as u64 > size {
            return Err(DownloadError::Damaged);
        }
        progress(content.len() as u64);
    }
    drop(ending);
    Ok(content)
}

fn agent(is_secure: bool) -> Agent {
    // See deck-ai's `http.rs` for the choice of `ring`.
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(crypto))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .https_only(is_secure)
        // The file is at this address and nowhere else.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .user_agent(concat!("rizzy-deck/", env!("CARGO_PKG_VERSION")))
        .timeout_resolve(Some(CONNECT))
        .timeout_connect(Some(CONNECT))
        .timeout_per_read(Some(SILENCE))
        .build()
        .new_agent()
}

fn read(agent: &Agent, address: &str, sender: &flume::Sender<Part>) -> Result<(), DownloadError> {
    let mut answer = agent.get(address).call().map_err(offline)?;
    let status = answer.status().as_u16();
    if status != 200 {
        return Err(DownloadError::Refused(status));
    }
    let mut body = answer.body_mut().as_reader();
    loop {
        let mut part = vec![0; PART];
        let count = match body.read(&mut part) {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(offline(error.into())),
        };
        part.truncate(count);
        if count == 0 || sender.send(Ok(part)).is_err() {
            return Ok(());
        }
    }
}

fn offline(error: ureq::Error) -> DownloadError {
    DownloadError::Offline(match error {
        ureq::Error::Timeout(_) => "it does not answer".into(),
        ureq::Error::HostNotFound => "its name is not known. Is there a connection?".into(),
        error => error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;

    /// Answers one request with this, and returns what was asked for. It then holds the connection open for
    /// as long as the other side does, if it `hangs`.
    fn server(answer: Vec<u8>, hangs: bool) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") && reader.read_line(&mut request).unwrap() > 0 {}
            let mut stream = stream;
            // Fails if the other side does not want all of it.
            let _ = stream.write_all(&answer);
            if hangs {
                let _ = reader.read_line(&mut String::new());
            }
            request
        });
        (address, thread)
    }

    fn answer(status: &str, size: usize, body: &[u8]) -> Vec<u8> {
        let head =
            format!("HTTP/1.1 {status}\r\ncontent-length: {size}\r\nconnection: close\r\n\r\n");
        [head.as_bytes(), body].concat()
    }

    fn expected(content: &[u8]) -> Published {
        let sum = Sha256::digest(content);
        Published {
            size: content.len() as u64,
            sha256: sum.iter().map(|byte| format!("{byte:02x}")).collect(),
        }
    }

    struct Stage {
        folder: tempfile::TempDir,
        folders: Folders,
        /// What was told on the way.
        told: Vec<u64>,
    }

    impl Stage {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let (data, cache) = (folder.path().join("data"), folder.path().join("cache"));
            Self {
                folders: Folders::new(&data, &cache),
                folder,
                told: Vec::new(),
            }
        }

        fn fetch(
            &mut self,
            source: &str,
            expected: &Published,
            cancel: &Cancel,
        ) -> Result<(), DownloadError> {
            let ukrainian = Language::of_tag("uk").unwrap();
            let told = &mut self.told;
            let mut tell = |count| told.push(count);
            (self.folders).fetch(source, ukrainian, expected, &mut tell, cancel)
        }

        /// Whether nothing at all was left behind.
        fn is_clean(&self) -> bool {
            let files = std::fs::read_dir(&self.folders.own);
            files.map_or(true, |mut files| files.next().is_none())
        }
    }

    #[test]
    fn a_right_file_is_put_in_its_place() {
        let mut stage = Stage::new();
        let content: Vec<u8> = (0..300_000_u32).map(|i| (i % 251) as u8).collect();
        let (source, server) = server(answer("200 OK", content.len(), &content), false);
        assert_eq!(stage.folders.own(), []);
        let done = stage.fetch(&source, &expected(&content), &Cancel::new());
        assert_eq!(done, Ok(()));
        let request = server.join().unwrap();
        assert!(
            request.starts_with("GET /ukr.traineddata HTTP/1.1\r\n"),
            "{request}"
        );
        let file = stage.folders.own.join("ukr.traineddata");
        assert_eq!(std::fs::read(file).unwrap(), content);
        assert_eq!(std::fs::read_dir(&stage.folders.own).unwrap().count(), 1);
        assert_eq!(stage.folders.own(), [Tag::new("uk")]);
        assert!(stage.told.is_sorted() && stage.told.last() == Some(&300_000));
    }

    #[test]
    fn a_wrong_file_is_not_kept() {
        let right = expected(b"the right content");
        for (what, answer, error) in [
            (
                "other",
                answer("200 OK", 17, b"the wrong content"),
                DownloadError::Damaged,
            ),
            ("short", answer("200 OK", 3, b"the"), DownloadError::Damaged),
            (
                "long",
                answer("200 OK", 99_999, &[0; 99_999]),
                DownloadError::Damaged,
            ),
            (
                "none",
                answer("404 Not Found", 0, b""),
                DownloadError::Refused(404),
            ),
            (
                "elsewhere",
                b"HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:1/\r\ncontent-length: 0\r\n\r\n"
                    .to_vec(),
                DownloadError::Refused(302),
            ),
        ] {
            let mut stage = Stage::new();
            let (source, server) = server(answer, false);
            let done = stage.fetch(&source, &right, &Cancel::new());
            assert_eq!(done, Err(error), "{what}");
            assert!(stage.is_clean(), "{what}");
            server.join().unwrap();
        }
        // It breaks off, and there is no server at all.
        let mut stage = Stage::new();
        let (source, server) = server(answer("200 OK", 17, b"the"), false);
        let done = stage.fetch(&source, &right, &Cancel::new());
        assert!(matches!(done, Err(DownloadError::Offline(_))), "{done:?}");
        server.join().unwrap();
        let done = stage.fetch(&source, &right, &Cancel::new());
        assert!(matches!(done, Err(DownloadError::Offline(_))), "{done:?}");
        assert!(stage.is_clean());
    }

    #[test]
    fn a_download_can_be_cancelled_while_nothing_comes() {
        let mut stage = Stage::new();
        let (source, server) = server(answer("200 OK", 17, b"the"), true);
        let cancel = Cancel::new();
        let later = cancel.clone();
        let started = std::time::Instant::now();
        let waiting = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            later.cancel();
        });
        let done = stage.fetch(&source, &expected(b"the right content"), &cancel);
        assert_eq!(done, Err(DownloadError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(10));
        // The connection is closed, too, or the server would wait for ever.
        server.join().unwrap();
        waiting.join().unwrap();
        assert!(stage.is_clean());
    }

    #[test]
    fn every_language_has_a_file_of_the_commit_of_the_address() {
        for language in Language::all() {
            let file = published(&Tag::new(language.tag)).unwrap();
            assert!(
                (100_000..20_000_000).contains(&file.size),
                "{}",
                language.name
            );
            assert_eq!(file.sha256.len(), 64);
        }
        assert_eq!(published(&Tag::new("tlh")), None);
        let table: serde_json::Value =
            serde_json::from_str(include_str!("../../data/tessdata.json")).unwrap();
        assert!(SOURCE.ends_with(table["commit"].as_str().unwrap()));
        assert!(SOURCE.starts_with("https://"));
    }

    #[test]
    fn the_data_of_two_folders_is_put_together() {
        let stage = Stage::new();
        let system = stage.folder.path().join("system");
        for (folder, name) in [
            (&system, "eng"),
            (&system, "deu"),
            (&stage.folders.own, "ukr"),
        ] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(format!("{name}.traineddata")), name).unwrap();
        }
        let together = |tags: &[&str], system: &Path| {
            let tags: Vec<Tag> = tags.iter().map(|tag| Tag::new(tag)).collect();
            (stage.folders).together(&tags, Some(system), Path::new("/nowhere/bin/tesseract"))
        };
        let read = |folder: &Path, name: &str| {
            std::fs::read_to_string(folder.join(format!("{name}.traineddata"))).unwrap()
        };
        for _ in 0..2 {
            let folder = together(&["uk", "en"], &system).unwrap();
            assert_eq!(
                (read(&folder, "ukr"), read(&folder, "eng")),
                ("ukr".into(), "eng".into())
            );
        }
        // The system has them elsewhere after an update.
        let moved = stage.folder.path().join("moved");
        std::fs::rename(&system, &moved).unwrap();
        std::fs::write(moved.join("eng.traineddata"), "new english").unwrap();
        let folder = together(&["en", "de"], &moved).unwrap();
        assert_eq!(read(&folder, "eng"), "new english");
        // Not one that Tesseract has here, or the usual places would have it.
        let missing = together(&["chr"], &moved).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }
}
