//! The `rizzy-deck` executable.

// A console window would open next to the app when it starts from the Start menu.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

/// What macOS reads about a program that is not in an app; see the comment in the file.
// SAFETY: this section only holds this text, and nothing else is put into it. The system reads it as
// data.
#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__TEXT,__info_plist,regular,no_dead_strip")]
static INFO_PLIST: [u8; include_bytes!("../../../packaging/macos/Bare.plist").len()] =
    *include_bytes!("../../../packaging/macos/Bare.plist");

fn main() -> std::process::ExitCode {
    rizzy_deck::app::main(std::env::args_os().skip(1))
}
