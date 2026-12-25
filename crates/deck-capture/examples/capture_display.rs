//! Captures a display or window for two seconds and saves the last picture.
//!
//! ```sh
//! cargo run -p deck-capture --example capture_display -- [--window] [--again] [--ffmpeg]
//!     [--no-cursor] [--timeout SECONDS] [--id DISPLAY] [picture.png]
//! ```
//!
//! On Wayland the system's picker opens, but only the first time: `--again` forgets the choice.
//! `--id` captures a display from the printed list, which names displays only outside of Wayland.
//! `RUST_LOG` is not read; progress is in the error message.

mod shared;

use deck_capture::{BackendChoice, Capture, CaptureOptions, PickTarget, SourceSpec};
use deck_core::paths::Paths;
use std::error::Error;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut options = CaptureOptions {
        timeout: Duration::from_secs(60),
        ..CaptureOptions::default()
    };
    let (mut target, mut again, mut id) = (PickTarget::Display, false, None);
    let mut output = PathBuf::from("display.png");
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--window" => target = PickTarget::Window,
            "--again" => again = true,
            "--ffmpeg" => options.backend = BackendChoice::Ffmpeg,
            "--no-cursor" => options.cursor = false,
            "--timeout" => options.timeout = Duration::from_secs(value()?.parse()?),
            "--id" => id = Some(value()?),
            path => output = path.into(),
        }
    }

    let capture = Capture::new(&Paths::resolve()?);
    let listing = capture.sources();
    for source in &listing.sources {
        println!(
            "{:?}: {} ({})",
            source.info.kind, source.info.name, source.info.detail
        );
    }
    for problem in &listing.problems {
        println!("problem: {problem}");
    }

    let from_list = listing.sources.iter().map(|source| &source.spec);
    let spec = match id {
        Some(id) => SourceSpec::Display { id },
        // Where the OS lists displays, take the first; elsewhere ask.
        None => match from_list.clone().find(|spec| match spec {
            SourceSpec::Display { .. } => target == PickTarget::Display,
            SourceSpec::Window { .. } => target == PickTarget::Window,
            _ => false,
        }) {
            Some(spec) => spec.clone(),
            None => SourceSpec::Picker {
                target,
                key: format!("example:{target:?}"),
            },
        },
    };
    if let SourceSpec::Picker { key, .. } = &spec {
        if again {
            capture.forget(key)?;
        }
        if capture.remembers(key) {
            println!("opening the remembered choice");
        } else {
            println!("choose a source in the dialog within {:?}", options.timeout);
        }
    }

    let start = Instant::now();
    let stream = capture
        .open(&spec, &options)
        .map_err(|error| format!("after {:.1} s: {error}", start.elapsed().as_secs_f32()))?;
    println!("open after {:.1} s", start.elapsed().as_secs_f32());
    shared::watch(
        &stream,
        Duration::from_secs(5),
        Duration::from_secs(2),
        &output,
    )
}
