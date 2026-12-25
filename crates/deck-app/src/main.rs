//! The `rizzy-deck` executable.

// A console window would open next to the app when it starts from the Start menu.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    rizzy_deck::app::main(std::env::args_os().skip(1))
}
