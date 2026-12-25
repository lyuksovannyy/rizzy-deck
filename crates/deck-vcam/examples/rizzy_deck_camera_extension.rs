//! The program inside of the macOS camera extension, `dev.rizzy.deck.camera.systemextension`.
//! `scripts/bundle-macos.sh` puts it into the application, and macOS starts it. On other systems it
//! only says so.
//!
//! See `deck_vcam::extension`. Not run on this OS yet.

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    let result = deck_vcam::extension::run().map_err(|error| error.to_string());
    #[cfg(not(target_os = "macos"))]
    let result: Result<(), String> = Err("this is a part of the macOS application".into());
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
