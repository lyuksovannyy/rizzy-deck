//! Ending the process from outside.
//!
//! On Unix, `kill`, Ctrl+C, a closed terminal and the end of the session arrive as signals, whose
//! default is to end the process on the spot, with settings not yet written. On Windows GPUI answers
//! the end of the session itself and runs the handlers of `App::on_app_quit`, which save.

use crate::services::Request;
use deck_core::flume::Sender;

/// Turns the first signal to end into a request to quit. A second one ends the process at once.
#[cfg(unix)]
pub fn quit_on_signals(requests: Sender<Request>) -> std::io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use signal_hook::iterator::Signals;

    let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let mut asked = false;
            for signal in signals.forever() {
                if asked || requests.send(Request::Quit).is_err() {
                    // Fails only for signals that cannot be handled, which these are not.
                    let _ = signal_hook::low_level::emulate_default_handler(signal);
                }
                asked = true;
            }
        })?;
    Ok(())
}

/// Nothing to do; see the module's description.
#[cfg(not(unix))]
pub fn quit_on_signals(_: Sender<Request>) -> std::io::Result<()> {
    Ok(())
}
