//! Checks of `packaging/macos`, which only a Mac can use, but every system can read.

use super::autostart;
use deck_macos::{MINIMUM_VERSION, Permission};

const APP: &str = include_str!("../../../../packaging/macos/Info.plist");
const BARE: &str = include_str!("../../../../packaging/macos/Bare.plist");
const RIGHTS: &str = include_str!("../../../../packaging/macos/entitlements.plist");

/// The text of an entry.
fn value<'a>(plist: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = plist.split_once(&format!("<key>{key}</key>"))?;
    let (value, _) = rest
        .trim_start()
        .strip_prefix("<string>")?
        .split_once('<')?;
    Some(value)
}

#[test]
fn the_app_says_what_the_code_expects() {
    let version = Some(env!("CARGO_PKG_VERSION"));
    assert_eq!(value(APP, "CFBundleShortVersionString"), version);
    assert_eq!(value(APP, "CFBundleVersion"), version);
    assert_eq!(value(APP, "LSMinimumSystemVersion"), Some(MINIMUM_VERSION));
    assert_eq!(
        value(APP, "CFBundleExecutable"),
        Some(env!("CARGO_PKG_NAME"))
    );
    assert_eq!(value(APP, "CFBundleIdentifier"), Some(autostart::ID));
}

#[test]
fn macos_can_ask_for_every_permission() {
    let keys = Permission::ALL
        .iter()
        .filter_map(|permission| permission.description_key());
    for key in keys {
        let text = value(APP, key);
        assert!(text.is_some_and(|text| text.len() > 20), "{key}");
        assert_eq!(value(BARE, key), text, "{key}");
    }
    for right in ["audio-input", "camera"] {
        let key = format!("<key>com.apple.security.device.{right}</key>");
        assert!(RIGHTS.contains(&key), "{key}");
    }
}

/// The toolkit takes any identifier for an app, and the notification center then ends the program.
#[test]
fn the_bare_program_does_not_pass_for_an_app() {
    assert_eq!(value(BARE, "CFBundleIdentifier"), None);
    assert!(!BARE.contains("<key>CFBundleIdentifier</key>"));
}
