//! The program when it cannot start and there is no display, as over ssh or before the desktop is
//! up: it says why and ends, instead of waiting for somebody to close a window that nobody sees.
#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);
/// Makes [`the_program`] run the program, with these arguments.
const ARGUMENTS: &str = "RIZZY_DECK_TEST_ARGUMENTS";

/// The program, in a process of its own, started by [`run`]. Not the built binary: worktrees that
/// share a target directory replace each other's.
#[test]
fn the_program() {
    let Ok(arguments) = std::env::var(ARGUMENTS) else {
        return;
    };
    let code = rizzy_deck::app::main(arguments.split_whitespace().map(OsString::from));
    std::process::exit(if code == ExitCode::FAILURE { 1 } else { 0 });
}

/// Runs the program without a display until it ends. Returns what it wrote to the error output.
fn run(home: &Path, arguments: &[&str]) -> (ExitStatus, String) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "the_program", "--nocapture"])
        .env(ARGUMENTS, arguments.join(" "))
        .env("RIZZY_DECK_HOME", home)
        .env("RIZZY_DECK_NO_INPUT_DEVICES", "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let until = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > until {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the program did not end");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut said = String::new();
    let mut output = child.stderr.take().unwrap();
    output.read_to_string(&mut said).unwrap();
    (status, said)
}

#[test]
fn unreadable_settings_end_it_and_free_the_lock() {
    let folder = tempfile::tempdir().unwrap();
    // A folder cannot be read as a file, whoever runs the test.
    std::fs::create_dir_all(folder.path().join("config/settings.toml")).unwrap();
    // The second start would only talk to the first one if that still had the lock.
    for arguments in [&[][..], &["toggle-palette"]] {
        let (status, said) = run(folder.path(), arguments);
        assert_eq!(status.code(), Some(1), "{said}");
        assert!(said.contains("The settings cannot be read"), "{said}");
    }
}

#[test]
fn a_damaged_file_that_must_stay_ends_it() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("config");
    std::fs::create_dir(&config).unwrap();
    std::fs::write(config.join("settings.toml"), "x = [").unwrap();
    let allow = |mode| {
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o555);
    // Root may write anywhere, and then the program would start.
    let is_root = std::fs::write(config.join("probe"), "").is_ok();
    let ended = (!is_root).then(|| run(folder.path(), &[]));
    allow(0o755);
    let Some((status, said)) = ended else {
        return;
    };
    assert_eq!(status.code(), Some(1), "{said}");
    assert!(said.contains("The settings file is damaged"), "{said}");
    assert!(
        said.contains("settings.toml is not valid (line 1)"),
        "{said}"
    );
}

#[test]
fn unusable_folders_end_it() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().join("home");
    std::fs::write(&home, "a file where the folder should be").unwrap();
    let (status, said) = run(&home, &["toggle-palette"]);
    assert_eq!(status.code(), Some(1), "{said}");
    assert!(said.contains("cannot use its folders"), "{said}");
}
