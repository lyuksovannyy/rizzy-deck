//! Builds the native library of the Discord plugin and puts it into the program, so that every copy
//! of the program can install the plugin. Sunbird needs the library as a file, but a package would
//! have to remember to bring one.
//!
//! Only release builds do that: others take the library that lies next to the program, if there is one.
//! `RIZZY_DECK_BUNDLE_PLUGIN` set to `1` or `0` decides otherwise, `0` for example where a library
//! for the target cannot be linked.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const SWITCH: &str = "RIZZY_DECK_BUNDLE_PLUGIN";

fn main() {
    println!("cargo::rustc-check-cfg=cfg(bundled_plugin)");
    println!("cargo::rerun-if-env-changed={SWITCH}");
    println!("cargo::rerun-if-changed=build.rs");
    let is_wanted = match env::var(SWITCH).as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        Ok(other) if !other.is_empty() => panic!("{SWITCH} is {other:?}, and can be 0 or 1"),
        _ => variable("PROFILE") == "release",
    };
    if !is_wanted {
        return;
    }
    let crates = Path::new(&variable("CARGO_MANIFEST_DIR")).join("..");
    for part in ["deck-sunbird-native", "deck-sunbird"] {
        for path in ["src", "Cargo.toml"] {
            let path = crates.join(part).join(path);
            println!("cargo::rerun-if-changed={}", path.display());
        }
    }
    let library = build(&crates);
    println!("cargo::rustc-cfg=bundled_plugin");
    println!(
        "cargo::rustc-env=RIZZY_DECK_PLUGIN_LIBRARY={}",
        library.display()
    );
}

/// Cargo sets all that is asked for here.
fn variable(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("cargo did not set {name}"))
}

fn build(crates: &Path) -> PathBuf {
    let target = variable("TARGET");
    // A folder of its own: the cargo that runs this has locked the other.
    let out = PathBuf::from(variable("OUT_DIR")).join("plugin");
    let mut cargo = Command::new(variable("CARGO"));
    cargo
        .current_dir(crates)
        .args([
            "build",
            "--release",
            "--locked",
            "--package",
            "deck-sunbird-native",
        ])
        .args(["--target", &target])
        .arg("--target-dir")
        .arg(&out)
        .env("CARGO_BUILD_BUILD_DIR", &out)
        // Of clippy, if that runs this.
        .env_remove("RUSTC_WORKSPACE_WRAPPER");
    let status = cargo.status();
    let is_built = status.as_ref().is_ok_and(|status| status.success());
    assert!(
        is_built,
        "the native library of the Discord plugin was not built ({status:?}); {SWITCH}=0 leaves it out"
    );
    let name = match variable("CARGO_CFG_TARGET_OS").as_str() {
        "windows" => "deck_sunbird_native.dll",
        "macos" => "libdeck_sunbird_native.dylib",
        _ => "libdeck_sunbird_native.so",
    };
    let library = out.join(target).join("release").join(name);
    assert!(library.is_file(), "there is no {}", library.display());
    library
}
