//! Captures the real pointer for at most two seconds and prints what it does.
//!
//! ```sh
//! cargo run -p deck-radial --example pointer -- --grab [--mode while-open|passthrough]
//!     [--seconds N]
//! cargo run -p deck-radial --example pointer -- --locate
//! ```
//!
//! Creates input devices: run it with `--grab` only when asked by the user. Without that flag, and
//! with `RIZZY_DECK_NO_INPUT_DEVICES=1`, it touches no device.
//!
//! It clicks and moves nothing. `passthrough` makes a virtual mouse that repeats what the real one
//! does, and `while-open` makes none; `--locate` only asks the desktop where the pointer is.
//!
//! Nothing on the desktop gets the mouse in the meantime. Three things give it back: the end of the
//! time, the watchdog of the capture shortly after, and a thread that ends the process if both fail.

use deck_radial::capture::{HeldPointer, TimedEvent, open};
use deck_radial::{CaptureLevel, CaptureMode, CaptureOptions, PointerEvent, PointerLocator};
use std::time::{Duration, Instant};

const LONGEST: f64 = 2.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();
    let mut mode = CaptureMode::WhileOpen;
    let mut seconds = LONGEST;
    let mut may_grab = false;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--grab" => may_grab = true,
            "--mode" => {
                mode = match arguments.next().as_deref() {
                    Some("while-open") => CaptureMode::WhileOpen,
                    Some("passthrough") => CaptureMode::Passthrough,
                    other => return Err(format!("unknown mode {other:?}").into()),
                }
            }
            "--seconds" => {
                seconds = arguments
                    .next()
                    .ok_or("--seconds needs a number")?
                    .parse()?;
            }
            "--locate" => {
                let mut locator = PointerLocator::new();
                for _ in 0..3 {
                    let start = Instant::now();
                    let position = locator.locate();
                    println!("the pointer is at {position:?} ({:?})", start.elapsed());
                }
                return Ok(());
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    if !may_grab {
        println!("This takes the mouse from the desktop for {seconds} s. Add --grab to do it.");
        return Ok(());
    }
    let time = Duration::from_secs_f64(seconds.clamp(0.1, LONGEST));

    // The last resort: the grab ends with the process.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(5));
        eprintln!("the capture did not end, so the process does");
        // Not `abort`, which would write a core dump before the mouse is free.
        // SAFETY: ends the process at once.
        unsafe { libc::_exit(1) };
    });

    let mut capture = open(CaptureOptions {
        mode,
        max_hold: time + Duration::from_millis(200),
    });
    if mode == CaptureMode::Passthrough {
        // For the virtual mice to take over.
        std::thread::sleep(Duration::from_millis(1200));
    }
    let start = Instant::now();
    let held = HeldPointer::begin(&mut *capture)?;
    println!("began in {:?}: {:#?}", start.elapsed(), held.report());
    let mut events = 0;
    if held.report().level == CaptureLevel::Exclusive {
        let channel = held.events();
        let end = Instant::now() + time;
        while let Ok(TimedEvent { event, at }) = channel.recv_deadline(end) {
            println!("{:>8.1?} {event:?}", at.saturating_duration_since(start));
            events += 1;
            if matches!(event, PointerEvent::Lost(_)) {
                break;
            }
        }
    }
    let start = Instant::now();
    drop(held);
    println!("{events} events; ended in {:?}", start.elapsed());
    Ok(())
}
