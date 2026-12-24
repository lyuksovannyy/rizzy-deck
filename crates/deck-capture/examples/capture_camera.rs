//! Captures a camera for two seconds and saves the last picture.
//!
//! ```sh
//! cargo run -p deck-capture --example capture_camera -- [--portal] [--ffmpeg] [--id CAMERA]
//!     [picture.png]
//! ```
//!
//! Takes the first camera unless `--id` names one from the printed list. `--portal` goes through
//! the PipeWire camera portal of Linux.

mod shared;

use deck_capture::{BackendChoice, Capture, CaptureOptions, SourceSpec};
use deck_core::media::SourceKind;
use deck_core::paths::Paths;
use std::error::Error;
use std::path::PathBuf;
use std::time::Duration;

fn main() -> Result<(), Box<dyn Error>> {
    let mut options = CaptureOptions {
        timeout: Duration::from_secs(30),
        ..CaptureOptions::default()
    };
    let (mut portal, mut id) = (false, None);
    let mut output = PathBuf::from("camera.png");
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--portal" => portal = true,
            "--ffmpeg" => options.backend = BackendChoice::Ffmpeg,
            "--id" => id = Some(arguments.next().ok_or("--id needs a value")?),
            path => output = path.into(),
        }
    }

    let capture = Capture::new(&Paths::resolve()?);
    let listing = capture.sources();
    let cameras: Vec<_> = listing
        .sources
        .iter()
        .filter(|source| source.info.kind == SourceKind::Camera)
        .collect();
    for camera in &cameras {
        println!("{} ({})", camera.info.name, camera.info.id);
        for format in &camera.formats {
            println!("    {format}");
        }
    }
    let spec = match (portal, id) {
        (true, name) => SourceSpec::PortalCamera { name },
        (false, Some(id)) => SourceSpec::Camera { id },
        (false, None) => cameras.first().ok_or("there is no camera")?.spec.clone(),
    };
    let stream = capture.open(&spec, &options)?;
    shared::watch(
        &stream,
        Duration::from_secs(5),
        Duration::from_secs(2),
        &output,
    )
}
