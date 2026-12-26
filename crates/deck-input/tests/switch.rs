//! `RIZZY_DECK_NO_INPUT_DEVICES` keeps the simulators closed.
//!
//! The environment belongs to the whole process, so this has a process of its own.

use deck_core::platform::NO_INPUT_DEVICES_ENV;
use deck_input::{BackendChoice, InputError, SimulatorOptions, open_simulator, own_input};
use std::process::Command;

/// Marks the process that has the variable.
const INNER: &str = "DECK_INPUT_TEST_INNER";

#[test]
fn nothing_opens_while_the_variable_is_set() {
    if std::env::var_os(INNER).is_some() {
        // Opening alone creates no device, so nothing happens even if the check is broken.
        for backend in [
            BackendChoice::Auto,
            BackendChoice::Uinput,
            BackendChoice::X11,
        ] {
            let options = SimulatorOptions {
                backend,
                ..SimulatorOptions::default()
            };
            let error = open_simulator(options, own_input())
                .err()
                .expect("it opened");
            assert!(matches!(error, InputError::Unsupported(_)), "{error}");
            assert!(error.to_string().contains(NO_INPUT_DEVICES_ENV), "{error}");
        }
        return;
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .arg("nothing_opens_while_the_variable_is_set")
        .env(INNER, "1")
        .env(NO_INPUT_DEVICES_ENV, "1")
        .env_remove("DISPLAY")
        .status()
        .unwrap();
    assert!(status.success());
}
