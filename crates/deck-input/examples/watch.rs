//! Prints the open windows, and then the focused window whenever it changes, for a number of seconds (10 by default).
//!
//! `cargo run -p deck-input --example watch -- 30`

use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();
    let seconds = std::env::args().nth(1).map_or(Ok(10), |arg| arg.parse())?;
    let started = Instant::now();
    let watcher = deck_input::open_watcher()?;
    println!(
        "backend {} after {:?}",
        watcher.backend(),
        started.elapsed()
    );
    match watcher.windows() {
        Ok(windows) => println!("open: {windows:#?}"),
        Err(error) => println!("{error}"),
    }
    let events = watcher.watch()?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while let Ok(window) = events.recv_deadline(deadline) {
        println!("{:>8.3} {window:#?}", started.elapsed().as_secs_f64());
    }
    Ok(())
}
