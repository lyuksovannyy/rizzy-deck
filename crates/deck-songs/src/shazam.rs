//! Shazam, over the interface that its own apps use. Apple does not offer it to others.
//!
//! There is one route, `match/v1`. What is sent is in [`Request`], and nothing else goes out: no
//! location, no name of a source or application, and nothing about the computer but the version of this
//! app. The path has the name of a phone system in it, as no route without one is known.
//!
//! The form of the answer is known from a description (see `data/NOTICE.txt`) and from one real answer;
//! `data/answer.json` has the same form. A match without a title and an artist where they were then is
//! [`ServiceError::Changed`], and never "not found". Everything else may be missing.

use crate::fingerprint::Signature;
use crate::limits::LONGEST_PAUSE;
use crate::service::{Answer, CancelToken, Ids, RecognitionService, ServiceError};
use crate::song::{Pictures, Song, is_plain_page};
use deck_core::serde_json::{self, Value, json};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read as _};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ureq::Agent;
use ureq::config::AutoHeaderValue;
use ureq::http::HeaderMap;
use ureq::tls::TlsConfig;

/// Where the requests go.
const HOST: &str = "https://amp.shazam.com";
/// The longest answer that is read.
const LONGEST_ANSWER: u64 = 1024 * 1024;

/// Asks Shazam.
#[derive(Debug)]
pub struct Shazam {
    base: String,
    connect: Duration,
    whole: Duration,
}

/// A request, with everything that is sent, apart from the `host` and `content-length` that belong to
/// every request.
///
/// It tells which song was heard, so it has no `Debug` and must not be logged.
#[derive(Clone)]
pub struct Request {
    /// The address, for a `POST`.
    pub url: String,
    /// The headers.
    pub headers: Vec<(&'static str, String)>,
    /// The body, which is JSON.
    pub body: String,
}

/// What came back. Not to be logged, either.
#[derive(Clone)]
pub struct Reply {
    /// The HTTP status.
    pub status: u16,
    /// How long to wait, if the server says so.
    pub retry_after: Option<Duration>,
    /// The content.
    pub body: Vec<u8>,
}

impl Default for Shazam {
    fn default() -> Self {
        Self::new()
    }
}

impl Shazam {
    /// The real one. It sends nothing before it is asked.
    pub fn new() -> Self {
        Self::at(HOST)
    }

    fn at(base: &str) -> Self {
        // No test may ever send anything to the service.
        #[cfg(test)]
        assert!(base.starts_with("http://127.0.0.1:"), "a real address");
        Self {
            base: base.to_owned(),
            connect: Duration::from_secs(5),
            whole: Duration::from_secs(10),
        }
    }

    /// Makes the request for a signature.
    pub fn request(&self, ids: &Ids, signature: &Signature) -> Request {
        let Ids { installation, tag } = ids;
        let body = json!({
            "signatures": [{ "uri": signature.uri(), "samplems": signature.milliseconds() }],
            "timezone": "GMT",
        });
        let agent = concat!("RizzyDeck/", env!("CARGO_PKG_VERSION"));
        Request {
            url: format!("{}/match/v1/en/US/android/{installation}/{tag}", self.base),
            headers: vec![
                ("accept", "*/*".to_owned()),
                ("content-type", "application/json".to_owned()),
                ("user-agent", agent.to_owned()),
            ],
            body: body.to_string(),
        }
    }

    /// Sends a request once, and waits for the answer.
    pub fn send(&self, request: &Request, cancel: &CancelToken) -> Result<Reply, ServiceError> {
        let agent = self.agent();
        let to_stop = agent.clone();
        // This closes the connection, which ends the waiting.
        cancel.on_cancel(move || to_stop.shutdown());
        let started = Instant::now();
        let result = exchange(&agent, request);
        let took = started.elapsed().as_millis();
        match &result {
            Ok(reply) => log::info!("Shazam answered {} after {took} ms", reply.status),
            Err(_) if cancel.is_cancelled() => {}
            Err(ServiceError::Offline(reason)) => log::warn!("Shazam cannot be reached: {reason}"),
            Err(error) => log::warn!("{error} (after {took} ms)"),
        }
        result
    }

    fn agent(&self) -> Agent {
        // See deck-ai's `http.rs` for the choice of `ring`.
        #[allow(deprecated)]
        let crypto = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(crypto))
            .build();
        // One agent for each request, as `shutdown` is for good.
        Agent::config_builder()
            .http_status_as_error(false)
            .https_only(self.base.starts_with("https:"))
            .max_redirects(0)
            .max_redirects_will_error(false)
            // Other crates of the app switch on a feature that adds this header, and the probe is built
            // without them. Both have to send the same.
            .accept_encoding(AutoHeaderValue::None)
            .tls_config(tls)
            .timeout_resolve(Some(self.connect))
            .timeout_connect(Some(self.connect))
            .timeout_global(Some(self.whole))
            .build()
            .new_agent()
    }
}

impl RecognitionService for Shazam {
    fn recognize(
        &self,
        ids: &Ids,
        signature: &Signature,
        cancel: &CancelToken,
    ) -> Result<Answer, ServiceError> {
        self.send(&self.request(ids, signature), cancel)?.read()
    }
}

fn exchange(agent: &Agent, request: &Request) -> Result<Reply, ServiceError> {
    let mut call = agent.post(&request.url);
    for (name, value) in &request.headers {
        call = call.header(*name, value);
    }
    let response = call.send(&request.body).map_err(failure)?;
    let status = response.status().as_u16();
    let retry_after = retry_after(response.headers(), SystemTime::now());
    let mut body = Vec::new();
    let read = response
        .into_body()
        .into_reader()
        .take(LONGEST_ANSWER + 1)
        .read_to_end(&mut body);
    // The page that comes with an error is of no interest, so it does not matter if it breaks off.
    if let Err(error) = read
        && status == 200
    {
        return Err(failure(error.into()));
    }
    Ok(Reply {
        status,
        retry_after,
        body,
    })
}

/// The reasons never have the address in them.
fn failure(error: ureq::Error) -> ServiceError {
    use ureq::Error;
    match error {
        Error::Timeout(_) => ServiceError::Timeout,
        Error::Protocol(_) => ServiceError::Lost,
        Error::Io(error) => match error.kind() {
            ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe
            | ErrorKind::NotConnected
            | ErrorKind::UnexpectedEof => ServiceError::Lost,
            _ => ServiceError::Offline(error.to_string()),
        },
        Error::HostNotFound => ServiceError::Offline("its name is not known".to_owned()),
        Error::Tls(reason) => ServiceError::Offline(reason.to_owned()),
        Error::Rustls(error) => ServiceError::Offline(error.to_string()),
        Error::ConnectProxyFailed(_) => ServiceError::Offline("the proxy refused".to_owned()),
        _ => ServiceError::Offline("no connection".to_owned()),
    }
}

/// How long the server wants to be left alone: it says that in seconds or as a date. What cannot be read
/// counts as the longest pause of our own.
fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let text = |name| headers.get(name).map(|value| value.to_str().unwrap_or(""));
    let wait = text("retry-after")?.trim();
    if let Ok(seconds) = wait.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let Some(until) = date(wait) else {
        return Some(LONGEST_PAUSE);
    };
    // By the server's own clock, if it tells the time: the one here may be wrong.
    let now = text("date").and_then(date).unwrap_or(now);
    // A time that is over names no pause.
    Some(until.duration_since(now).unwrap_or_default())
}

/// Reads a date as HTTP writes it: "Thu, 24 Dec 2026 21:00:00 GMT". There are two older forms, which
/// servers must not send any more.
fn date(text: &str) -> Option<SystemTime> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (_, text) = text.trim().split_once(", ")?;
    let words: Vec<_> = text.split(' ').collect();
    let [day, month, year, time, "GMT"] = words[..] else {
        return None;
    };
    let number = |text: &str, most: u64| {
        let number: Option<u64> = text.parse().ok();
        number.filter(|number| *number <= most)
    };
    let day = number(day, 31).filter(|day| *day > 0)?;
    let month = MONTHS.iter().position(|name| *name == month)? as u64;
    let year = number(year, 9999).filter(|year| *year >= 1970)?;
    let time: Vec<_> = time.split(':').collect();
    let [hours, minutes, seconds] = time[..] else {
        return None;
    };
    let (hours, minutes) = (number(hours, 23)?, number(minutes, 59)?);
    // 60 is a leap second.
    let seconds = number(seconds, 60)?;

    // Counted from March, so that the day that some years have more comes last.
    let (year, month) = match month {
        0 | 1 => (year - 1, month + 10),
        _ => (year, month - 2),
    };
    let leap_days = year / 4 - year / 100 + year / 400;
    // From 1 March of the year 0 to 1970.
    let days = (365 * year + leap_days + (153 * month + 2) / 5 + day - 1).checked_sub(719_468)?;
    let seconds = ((days * 24 + hours) * 60 + minutes) * 60 + seconds;
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

impl Reply {
    /// What the reply means.
    pub fn read(&self) -> Result<Answer, ServiceError> {
        match self.status {
            200..=299 => self.read_answer(),
            429 => Err(ServiceError::TooMany {
                retry_after: self.retry_after,
            }),
            // It has moved or is gone.
            300..=399 | 404 | 410 => Err(changed(&format!("status {}", self.status))),
            500..=599 => Err(ServiceError::Trouble {
                status: self.status,
            }),
            status => Err(ServiceError::Refused { status }),
        }
    }

    fn read_answer(&self) -> Result<Answer, ServiceError> {
        if self.body.len() as u64 > LONGEST_ANSWER {
            return Err(changed("it is too long"));
        }
        // The parser's own words may quote the answer.
        let answer: Value =
            serde_json::from_slice(&self.body).map_err(|_| changed("it is not JSON"))?;
        let results = answer.get("results").filter(|results| results.is_object());
        let results = results.ok_or_else(|| changed("it has no results"))?;
        let matches = match results.get("matches") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(matches)) => matches,
            Some(_) => return Err(changed("the matches are not a list")),
        };
        let Some(first) = matches.first() else {
            // The second name was seen together with a match; what comes without one is not known.
            let hint = |name| results.get("retry")?.get(name)?.as_u64();
            let hint =
                hint("retryInMilliseconds").or_else(|| hint("recordingIntermissionInMilliseconds"));
            let listen_more = hint.map(Duration::from_millis);
            return Ok(Answer::NoMatch { listen_more });
        };
        let id = text(first, "/id").ok_or_else(|| changed("a match has no id"))?;
        let song = answer
            .pointer("/resources/shazam-songs")
            .and_then(|songs| songs.get(id))
            .ok_or_else(|| changed("the song of the match is missing"))?;
        let owned = |pointer| text(song, pointer).map(str::to_owned);
        let milliseconds = |pointer| milliseconds(song.pointer(pointer)?);
        let apple = owned("/relationships/songs/data/0/id");
        let album = text(song, "/relationships/albums/data/0/id")
            .and_then(|id| answer.pointer("/resources/albums")?.get(id));
        let in_album = |pointer| text(album?, pointer);
        // The address for sharing has nothing in it that only counts visits.
        let page = owned("/attributes/share/href").filter(|page| is_plain_page(page));
        let song = Song {
            title: owned("/attributes/title").unwrap_or_default(),
            artist: owned("/attributes/artist").unwrap_or_default(),
            album: in_album("/attributes/name").map(str::to_owned),
            year: in_album("/attributes/releaseDate").and_then(year),
            ids: BTreeMap::from_iter(apple.map(|id| ("apple-music".to_owned(), id))),
            genre: owned("/attributes/genres/primary"),
            record_label: owned("/attributes/label"),
            isrc: owned("/attributes/isrc"),
            is_explicit: song.pointer("/attributes/explicit") == Some(&Value::Bool(true)),
            length_ms: milliseconds("/attributes/meta/duration"),
            place_ms: milliseconds("/attributes/meta/matchOffset"),
            pictures: Pictures {
                cover: owned("/attributes/images/coverArt"),
                large_cover: owned("/attributes/images/coverArtHq"),
                any_cover: owned("/attributes/artwork/url"),
                artist: owned("/attributes/images/artistAvatar"),
            },
            preview: owned("/attributes/streaming/preview"),
            page: page.or_else(|| owned("/attributes/webUrl")),
        };
        let song = song.cleaned();
        let song = song.ok_or_else(|| changed("the song has no title or no artist"))?;
        Ok(Answer::Song(Box::new(song)))
    }
}

fn text<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value.pointer(pointer)?.as_str()
}

/// Reads a time in seconds, which may have a fraction.
fn milliseconds(seconds: &Value) -> Option<u64> {
    let seconds = seconds.as_f64().filter(|seconds| *seconds >= 0.0)?;
    // A number that is far too large becomes the largest one, which `Song::cleaned` drops.
    Some((seconds * 1000.0).round() as u64)
}

/// The year that a date begins with. Only the year was seen there so far.
fn year(date: &str) -> Option<String> {
    let (year, rest) = date.trim().split_at_checked(4)?;
    let is_year = year.bytes().all(|b| b.is_ascii_digit());
    (is_year && !rest.starts_with(|c: char| c.is_ascii_digit())).then(|| year.to_owned())
}

fn changed(reason: &str) -> ServiceError {
    ServiceError::Changed(reason.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;

    /// Written after the description, with an invented song. Not a recorded answer.
    const MATCH: &str = r#"{
        "results": { "matches": [{ "id": "11", "offset": 1.5 }, { "id": "12" }] },
        "resources": { "shazam-songs": {
            "12": { "attributes": { "title": "Other", "artist": "Other" } },
            "11": {
                "attributes": {
                    "title": "Paper Boats (feat. Nobody)",
                    "artist": "The Example",
                    "webUrl": "https://www.shazam.com/track/11/paper-boats"
                },
                "relationships": { "songs": { "data": [{ "id": "900", "type": "songs" }] } }
            }
        } }
    }"#;

    fn read(status: u16, body: &str) -> Result<Answer, ServiceError> {
        let body = body.as_bytes().to_vec();
        let retry_after = None;
        Reply {
            status,
            retry_after,
            body,
        }
        .read()
    }

    fn no_match(milliseconds: Option<u64>) -> Result<Answer, ServiceError> {
        let listen_more = milliseconds.map(Duration::from_millis);
        Ok(Answer::NoMatch { listen_more })
    }

    /// Serves one request, and hands over its lines and its body.
    fn server(
        respond: impl FnOnce(&mut TcpStream) + Send + 'static,
    ) -> (Shazam, mpsc::Receiver<(Vec<String>, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let shazam = Shazam::at(&format!("http://{}", listener.local_addr().unwrap()));
        let (sender, received) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut lines = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                match line.trim_end() {
                    "" => break,
                    line => lines.push(line.to_owned()),
                }
            }
            let length = lines
                .iter()
                .find_map(|l| l.strip_prefix("content-length: "));
            let mut body = vec![0; length.unwrap().parse().unwrap()];
            reader.read_exact(&mut body).unwrap();
            sender
                .send((lines, String::from_utf8(body).unwrap()))
                .unwrap();
            respond(&mut stream);
        });
        (shazam, received)
    }

    fn replies(text: String) -> (Shazam, mpsc::Receiver<(Vec<String>, String)>) {
        server(move |stream| {
            // The client may have had enough before the end.
            let _ = stream.write_all(text.as_bytes());
        })
    }

    fn http(status: &str, headers: &str, body: &str) -> String {
        let length = body.len();
        format!("HTTP/1.1 {status}\r\n{headers}content-length: {length}\r\n\r\n{body}")
    }

    fn ask(shazam: &Shazam) -> Result<Answer, ServiceError> {
        let cancel = CancelToken::default();
        shazam.recognize(&Ids::random(), &fake::signature(), &cancel)
    }

    #[test]
    fn no_test_can_reach_the_service() {
        assert_eq!(HOST, "https://amp.shazam.com");
        assert!(std::panic::catch_unwind(Shazam::new).is_err());
    }

    #[test]
    fn a_match_is_a_song() {
        let Ok(Answer::Song(song)) = read(200, MATCH) else {
            panic!("no song");
        };
        assert_eq!(song.label(), "The Example - Paper Boats (feat. Nobody)");
        assert_eq!(song.ids["apple-music"], "900");
        assert_eq!(
            song.page.as_deref(),
            Some("https://www.shazam.com/track/11/paper-boats")
        );
    }

    /// Reads [`fake::ANSWER`] after a change of its song.
    fn read_changed(change: impl FnOnce(&mut Value)) -> Song {
        let mut answer: Value = serde_json::from_str(fake::ANSWER).unwrap();
        change(&mut answer);
        match read(200, &answer.to_string()) {
            Ok(Answer::Song(song)) => *song,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn everything_known_of_a_song_is_read() {
        // Not with `assert_eq`, which would only say that both are songs.
        let song = read_changed(|_| ());
        let json = |song: &Song| serde_json::to_value(song).unwrap();
        assert_eq!(json(&song), json(&fake::song()));
    }

    #[test]
    fn whatever_else_is_missing_or_odd_a_song_is_a_song() {
        const ROOT: &str = "/resources/shazam-songs/1100000001";
        let whole = fake::song();
        for odd in [
            json!(null),
            json!([]),
            json!({}),
            json!(-1),
            json!("é"),
            json!(1e300),
        ] {
            for pointer in [
                "/results/retry",
                "/resources/albums",
                "/resources/albums/1900000002/attributes",
                "/resources/albums/1900000002/attributes/name",
                "/resources/albums/1900000002/attributes/releaseDate",
            ] {
                let song =
                    read_changed(|answer| *answer.pointer_mut(pointer).unwrap() = odd.clone());
                assert!(song.is_same(&whole), "{pointer} {odd}");
            }
            let song: Value = serde_json::from_str(fake::ANSWER).unwrap();
            let attributes = song.pointer(&format!("{ROOT}/attributes")).unwrap();
            let names = attributes.as_object().unwrap().keys();
            for name in names.filter(|name| !["title", "artist"].contains(&name.as_str())) {
                let song = read_changed(|answer| {
                    let attributes = answer.pointer_mut(&format!("{ROOT}/attributes")).unwrap();
                    attributes[name] = odd.clone();
                });
                assert!(song.is_same(&whole), "{name} {odd}");
            }
            let song = read_changed(|answer| {
                answer.pointer_mut(ROOT).unwrap()["relationships"] = odd.clone();
            });
            assert!(song.album.is_none() && song.ids.is_empty(), "{odd}");
        }
    }

    #[test]
    fn the_page_is_the_one_for_sharing_if_it_is_there() {
        const SONG: &str = "/resources/shazam-songs/1100000001/attributes";
        for href in [json!(null), json!("shazam:track")] {
            let song = read_changed(|answer| {
                answer.pointer_mut(SONG).unwrap()["share"]["href"] = href;
            });
            let page = song.page.unwrap();
            assert!(page.ends_with("?co=US&utm_source=example"), "{page}");
        }
    }

    #[test]
    fn years_and_times() {
        for (date, expected) in [
            ("2026", Some("2026")),
            ("1999-12-31", Some("1999")),
            ("19991231", None),
            ("99", None),
            ("ééé", None),
            ("soon!", None),
        ] {
            assert_eq!(year(date).as_deref(), expected, "{date}");
        }
        assert_eq!(milliseconds(&json!(187)), Some(187_000));
        assert_eq!(milliseconds(&json!(0.0004)), Some(0));
        assert_eq!(milliseconds(&json!(-0.5)), None);
        assert_eq!(milliseconds(&json!("187")), None);
    }

    #[test]
    fn only_title_and_artist_are_needed() {
        let answer = r#"{"results": {"matches": [{"id": "1"}]}, "resources": {"shazam-songs":
            {"1": {"attributes": {"title": "a", "artist": "b", "webUrl": 5}}}}}"#;
        let expected = Answer::Song(Box::new(Song::new("a", "b")));
        assert_eq!(read(200, answer), Ok(expected));
    }

    #[test]
    fn no_match_is_told_from_an_unknown_answer() {
        for (answer, hint) in [
            (r#"{"results": {}}"#, None),
            (r#"{"results": {"matches": []}}"#, None),
            (r#"{"results": {"matches": null, "retry": null}}"#, None),
            (
                r#"{"results": {"retry": {"retryInMilliseconds": 8000}}}"#,
                Some(8000),
            ),
            (
                r#"{"results": {"retry": {"recordingIntermissionInMilliseconds": 3000}}}"#,
                Some(3000),
            ),
        ] {
            assert_eq!(read(200, answer), no_match(hint), "{answer}");
        }
        for answer in [
            "",
            "{}",
            "[]",
            "<html>SECRET</html>",
            r#"{"results": []}"#,
            r#"{"results": {"matches": {}}}"#,
            r#"{"results": {"matches": [{}]}}"#,
            r#"{"results": {"matches": [{"id": "SECRET"}]}}"#,
            r#"{"results": {"matches": [{"id": "1"}]}, "resources": {"shazam-songs":
                {"1": {"attributes": {"title": "SECRET"}}}}}"#,
        ] {
            let Err(ServiceError::Changed(reason)) = read(200, answer) else {
                panic!("{answer}");
            };
            assert!(!reason.contains("SECRET"), "{reason}");
        }
    }

    #[test]
    fn a_status_is_an_error_of_its_own() {
        for status in [400, 401, 403, 451] {
            assert_eq!(read(status, MATCH), Err(ServiceError::Refused { status }));
        }
        for status in [301, 302, 404, 410] {
            let changed = matches!(read(status, MATCH), Err(ServiceError::Changed(_)));
            assert!(changed, "{status}");
        }
        let status = 503;
        assert_eq!(read(status, ""), Err(ServiceError::Trouble { status }));
    }

    #[test]
    fn exactly_this_is_sent() {
        let (shazam, received) = replies(http("200 OK", "", MATCH));
        let ids = Ids::random();
        let signature = fake::signature();
        let answer = shazam.recognize(&ids, &signature, &CancelToken::default());
        assert!(matches!(answer, Ok(Answer::Song(_))));

        let (mut lines, body) = received.recv().unwrap();
        let path = format!("/match/v1/en/US/android/{}/{}", ids.installation, ids.tag);
        assert_eq!(lines.remove(0), format!("POST {path} HTTP/1.1"));
        lines.sort();
        let host = shazam.base.strip_prefix("http://").unwrap();
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(
            lines,
            [
                "accept: */*".to_owned(),
                format!("content-length: {}", body.len()),
                "content-type: application/json".to_owned(),
                format!("host: {host}"),
                format!("user-agent: RizzyDeck/{version}"),
            ]
        );
        let uri = signature.uri();
        let expected = json!({
            "signatures": [{ "uri": uri, "samplems": 5000 }],
            "timezone": "GMT",
        });
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), expected);
    }

    #[test]
    fn too_many_requests() {
        for (header, retry_after) in [
            ("", None),
            ("retry-after: 90\r\n", Some(Duration::from_secs(90))),
            // As a date, three hours after the time of the server.
            (
                "date: Thu, 24 Dec 2026 21:00:00 GMT\r\nretry-after: Fri, 25 Dec 2026 00:00:00 GMT\r\n",
                Some(Duration::from_secs(3 * 3600)),
            ),
            ("retry-after: -1\r\n", Some(LONGEST_PAUSE)),
        ] {
            let (shazam, _received) = replies(http("429 Too Many Requests", header, "wait"));
            assert_eq!(ask(&shazam), Err(ServiceError::TooMany { retry_after }));
        }
    }

    #[test]
    fn a_pause_until_a_date() {
        let now = date("Thu, 24 Dec 2026 21:00:00 GMT").unwrap();
        let wait = |value: &str| {
            let mut headers = HeaderMap::new();
            let value = ureq::http::HeaderValue::from_bytes(value.as_bytes());
            headers.insert("retry-after", value.unwrap());
            retry_after(&headers, now)
        };
        let seconds = |seconds| Some(Duration::from_secs(seconds));
        assert_eq!(wait("Thu, 24 Dec 2026 21:00:07 GMT"), seconds(7));
        assert_eq!(wait("Sat, 26 Dec 2026 21:00:00 GMT"), seconds(48 * 3600));
        assert_eq!(wait("Thu, 24 Dec 2026 20:59:59 GMT"), seconds(0));
        for unreadable in ["soon", "", "é", "Thu, 24 Dec 2026", "1.5"] {
            assert_eq!(wait(unreadable), Some(LONGEST_PAUSE), "{unreadable}");
        }
    }

    #[test]
    fn dates() {
        let seconds = |text| Some(date(text)?.duration_since(UNIX_EPOCH).unwrap().as_secs());
        for (text, expected) in [
            ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
            ("Tue, 29 Feb 2000 23:59:59 GMT", 951_868_799),
            ("Wed, 01 Mar 2000 00:00:00 GMT", 951_868_800),
            ("Fri, 01 Jan 2027 00:00:00 GMT", 20_819 * 86_400),
        ] {
            assert_eq!(seconds(text), Some(expected), "{text}");
        }
        for text in [
            "Thu, 24 Dec 2026 21:00:00 CET",
            "Thu, 24 Dec 2026 24:00:00 GMT",
            "Thu, 24 Dez 2026 21:00:00 GMT",
            "Thu, 00 Dec 2026 21:00:00 GMT",
            "Thu, 24 Dec 1969 21:00:00 GMT",
            "Thu, 24 Dec 99999999999999999999 21:00:00 GMT",
            "Thursday, 24-Dec-26 21:00:00 GMT",
        ] {
            assert_eq!(seconds(text), None, "{text}");
        }
    }

    #[test]
    fn a_redirect_is_not_followed() {
        // It would lead back to the same server, which serves only once.
        let header = "location: /elsewhere\r\n";
        let (shazam, _received) = replies(http("302 Found", header, ""));
        let changed = ServiceError::Changed("status 302".into());
        assert_eq!(ask(&shazam), Err(changed));
    }

    #[test]
    fn an_endless_answer_is_not_read() {
        let (shazam, _received) = replies(http("200 OK", "", &" ".repeat(1024 * 1024 + 1)));
        let changed = ServiceError::Changed("it is too long".into());
        assert_eq!(ask(&shazam), Err(changed));
    }

    #[test]
    fn a_slow_answer_is_given_up() {
        let (done, wait) = mpsc::channel::<()>();
        let (mut shazam, _received) = server(move |_| {
            let _ = wait.recv();
        });
        shazam.whole = Duration::from_millis(300);
        assert_eq!(ask(&shazam), Err(ServiceError::Timeout));
        drop(done);
    }

    #[test]
    fn a_broken_connection_is_told_from_none() {
        let (shazam, _received) = server(|_| {});
        assert_eq!(ask(&shazam), Err(ServiceError::Lost));
        let whole = http("200 OK", "", MATCH);
        let (shazam, _received) = replies(whole[..whole.len() / 2].to_owned());
        assert_eq!(ask(&shazam), Err(ServiceError::Lost));

        // Nobody listens there any more.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let shazam = Shazam::at(&format!("http://{}", listener.local_addr().unwrap()));
        drop(listener);
        assert!(matches!(ask(&shazam), Err(ServiceError::Offline(_))));
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "fails on Windows: closing the connection does not wake the thread that reads from it"
    )]
    fn cancelling_ends_the_waiting() {
        let (done, wait) = mpsc::channel::<()>();
        let (shazam, received) = server(move |_| {
            let _ = wait.recv();
        });
        let cancel = CancelToken::default();
        let started = Instant::now();
        std::thread::scope(|scope| {
            let asking =
                scope.spawn(|| shazam.recognize(&Ids::random(), &fake::signature(), &cancel));
            received.recv().unwrap();
            cancel.cancel();
            assert!(asking.join().unwrap().is_err());
        });
        assert!(started.elapsed() < Duration::from_secs(8));
        // And nothing is sent after it.
        assert!(ask_cancelled(&shazam, &cancel).is_err());
        drop(done);
    }

    fn ask_cancelled(shazam: &Shazam, cancel: &CancelToken) -> Result<Answer, ServiceError> {
        shazam.recognize(&Ids::random(), &fake::signature(), cancel)
    }
}
