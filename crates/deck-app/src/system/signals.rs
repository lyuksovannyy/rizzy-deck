//! Ending the process from outside.
//!
//! On Unix, `kill`, Ctrl+C, a closed terminal and the end of the session arrive as signals, whose
//! default is to end the process on the spot, with settings not yet written. On Windows GPUI answers
//! the end of the session itself and runs the handlers of `App::on_app_quit`, which save.

use crate::services::Request;
use deck_core::flume::Sender;

/// Turns the first signal to end into a request to quit, which takes as long as recordings take to
/// be completed. A later one ends the process at once, but only after five seconds: the end of a
/// session often sends two in a row, and somebody who presses Ctrl+C twice wants no broken file.
#[cfg(unix)]
pub fn quit_on_signals(requests: Sender<Request>) -> std::io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use signal_hook::iterator::Signals;
    use std::time::Instant;

    let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let mut asked = None;
            for signal in signals.forever() {
                match answer(signal, asked.map(|at: Instant| at.elapsed())) {
                    Answer::Quit => {
                        asked = Some(Instant::now());
                        if requests.send(Request::Quit).is_err() {
                            // The main thread is behind its loop, and so about to end by itself.
                            log::debug!("a signal arrived while quitting");
                        }
                    }
                    Answer::Wait => log::info!("quitting already; signal {signal} is ignored"),
                    Answer::End => {
                        log::error!("signal {signal} ends the process before it was done quitting");
                        // Fails only for signals that cannot be handled, which these are not.
                        let _ = signal_hook::low_level::emulate_default_handler(signal);
                    }
                }
            }
        })?;
    Ok(())
}

/// How long an orderly end may take before another signal cuts it short.
#[cfg(unix)]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Quit,
    Wait,
    End,
}

/// What to do about a signal, `since` the first one.
#[cfg(unix)]
fn answer(signal: i32, since: Option<std::time::Duration>) -> Answer {
    match since {
        None => Answer::Quit,
        // The terminal has closed, which says nothing about how long we may take.
        Some(_) if signal == signal_hook::consts::SIGHUP => Answer::Wait,
        Some(since) if since < PATIENCE => Answer::Wait,
        Some(_) => Answer::End,
    }
}

/// Nothing to do; see the module's description.
#[cfg(not(unix))]
pub fn quit_on_signals(_: Sender<Request>) -> std::io::Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use std::time::Duration;

    #[test]
    fn a_second_signal_leaves_time_to_quit() {
        let soon = Some(Duration::from_millis(20));
        let late = Some(Duration::from_secs(20));
        for signal in [SIGHUP, SIGINT, SIGTERM] {
            assert_eq!(answer(signal, None), Answer::Quit);
            assert_eq!(answer(signal, soon), Answer::Wait);
        }
        assert_eq!(answer(SIGHUP, late), Answer::Wait);
        assert_eq!(answer(SIGINT, late), Answer::End);
        assert_eq!(answer(SIGTERM, late), Answer::End);
    }
}
