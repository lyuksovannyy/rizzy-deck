//! Pictures of Discord users, loaded in the background and kept while the page exists.
//!
//! GPUI has no client for HTTP here, so there is a small one. It only talks to Discord's own server
//! for pictures.

use deck_core::flume::{self, Receiver, Sender};
use gpui_kit::RenderImage;
use image::ImageFormat;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const CDN: &str = "https://cdn.discordapp.com/";
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SIDE: u32 = 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

/// A picture that arrived, or the address of one that did not.
pub type Loaded = (String, Option<Arc<RenderImage>>);

/// The pictures by their address.
pub struct Avatars {
    known: HashMap<String, Option<Arc<RenderImage>>>,
    /// Absent where there is no network, as in tests.
    wanted: Option<Sender<String>>,
}

impl Avatars {
    /// None yet, and where they will arrive. The thread ends with the value.
    pub fn new(online: bool) -> (Self, Receiver<Loaded>) {
        let (loaded, arrivals) = flume::unbounded();
        let (wanted, wishes) = flume::unbounded::<String>();
        let spawned = online && {
            let run = move || {
                let agent = agent();
                for url in wishes {
                    let picture = load(&agent, &url)
                        .inspect_err(|error| log::info!("no avatar from {url}: {error}"))
                        .ok();
                    if loaded.send((url, picture)).is_err() {
                        break;
                    }
                }
            };
            let thread = std::thread::Builder::new().name("avatars".into());
            thread.spawn(run).is_ok()
        };
        let avatars = Self {
            known: HashMap::new(),
            wanted: spawned.then_some(wanted),
        };
        (avatars, arrivals)
    }

    /// Notes what has arrived.
    pub fn add(&mut self, (url, picture): Loaded) {
        self.known.insert(url, picture);
    }

    /// The picture at an address, if it is there already. Otherwise it is on its way.
    pub fn get(&mut self, url: &str) -> Option<Arc<RenderImage>> {
        if !url.starts_with(CDN) {
            return None;
        }
        if let Some(known) = self.known.get(url) {
            return known.clone();
        }
        self.known.insert(url.to_owned(), None);
        if let Some(wanted) = &self.wanted {
            // Fails when the thread is gone, and then there are the initials.
            let _ = wanted.send(url.to_owned());
        }
        None
    }
}

fn agent() -> ureq::Agent {
    // Deprecated only for its lack of post-quantum key exchange, see `deck_palette`'s `HttpFetch`.
    #[allow(deprecated)]
    let crypto = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(crypto)
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(TIMEOUT))
        .https_only(true)
        .max_redirects(0)
        .build();
    config.into()
}

fn load(agent: &ureq::Agent, url: &str) -> Result<Arc<RenderImage>, String> {
    let mut response = agent.get(url).call().map_err(|error| error.to_string())?;
    let body = response.body_mut().with_config().limit(MAX_BYTES);
    let bytes = body.read_to_vec().map_err(|error| error.to_string())?;
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let mut picture = reader
        .decode()
        .map_err(|error| error.to_string())?
        .into_rgba8();
    // GPUI wants blue first.
    for pixel in picture.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_only_discord_and_only_once() {
        let (mut avatars, _) = Avatars::new(false);
        let (wanted, wishes) = flume::unbounded();
        avatars.wanted = Some(wanted);
        let url = deck_sunbird::avatar_url("80351110224678912", Some("abc"));
        assert!(avatars.get(&url).is_none());
        assert!(avatars.get(&url).is_none());
        assert!(avatars.get("https://example.com/avatars/1/a.png").is_none());
        assert_eq!(wishes.drain().collect::<Vec<_>>(), [url]);
    }

    #[test]
    fn swaps_the_colors() {
        let red = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        red.write_to(&mut png, ImageFormat::Png).unwrap();
        let picture = decode(png.get_ref()).unwrap();
        assert_eq!(&picture.as_bytes(0).unwrap()[..4], [0, 0, 255, 255]);
        assert!(decode(b"no picture").is_err());
    }
}
