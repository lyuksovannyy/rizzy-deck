//! What the application and its camera extension have to agree on, and what macOS answers when it
//! does not install the extension.

/// The name that other programs show.
pub(crate) const NAME: &str = "Rizzy Deck Camera";
/// The identifier of the extension's bundle, which is also the name of its folder.
pub(crate) const EXTENSION: &str = "dev.rizzy.deck.camera";
/// The identifier of the application, the only one that may send frames.
pub(crate) const APPLICATION: &str = "dev.rizzy.deck";
/// Made up for this camera. Programs remember a camera by it, so it never changes.
pub(crate) const DEVICE_ID: &str = "B5B0E6E2-3C0B-4C39-9C7E-5D3C1C0F6A11";
pub(crate) const SOURCE_ID: &str = "2F6B0B34-7E0E-4B0C-8E53-0A3B8E1D7C22";
pub(crate) const SINK_ID: &str = "9A4D5C17-61F2-4D8B-B2A5-C7E94F20D833";
/// The one size of the camera. Every program can scale, but few follow a camera that changes.
pub(crate) const SIZE: (u32, u32) = (1920, 1080);
pub(crate) const MAX_FPS: u32 = 60;

/// What an `OSSystemExtensionErrorCode` means for the user. `text` is what macOS says.
pub(crate) fn refusal(code: isize, text: &str) -> String {
    match code {
        2 => "this copy of Rizzy Deck is not signed with the right to install a camera".into(),
        3 => "move Rizzy Deck into the Applications folder and start it from there".into(),
        8 | 9 => "macOS does not accept the signature of the camera extension".into(),
        10 => "the administrator of this Mac does not allow this camera extension".into(),
        _ => format!("macOS did not install the camera extension: {text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLIST: &str = include_str!("../../../../packaging/macos/Camera.plist");

    fn has(key: &str, value: &str) -> bool {
        let compact: String = PLIST.split('\n').map(str::trim).collect();
        compact.contains(&format!("<key>{key}</key><string>{value}</string>"))
    }

    #[test]
    fn the_bundle_of_the_extension_says_what_the_code_expects() {
        assert!(has("CFBundleIdentifier", EXTENSION));
        assert!(has("CFBundleExecutable", EXTENSION));
        assert!(has("CFBundlePackageType", "SYSX"));
        assert!(has("CFBundleShortVersionString", env!("CARGO_PKG_VERSION")));
        assert!(has("CFBundleVersion", env!("CARGO_PKG_VERSION")));
        // The script puts the team in. macOS wants the name to begin with the app group.
        let service = format!("@TEAM@.{APPLICATION}.camera");
        assert!(has("CMIOExtensionMachServiceName", &service));
        assert!(EXTENSION.starts_with(&format!("{APPLICATION}.")));
    }

    #[test]
    fn a_refusal_says_what_to_do() {
        assert!(refusal(3, "x").contains("Applications"));
        assert!(refusal(1, "no space left").contains("no space left"));
    }

    #[test]
    fn every_part_has_its_own_id() {
        assert!(DEVICE_ID != SOURCE_ID && SOURCE_ID != SINK_ID && SINK_ID != DEVICE_ID);
        for id in [DEVICE_ID, SOURCE_ID, SINK_ID] {
            let lengths: Vec<_> = id.split('-').map(str::len).collect();
            assert_eq!(lengths, [8, 4, 4, 4, 12]);
            assert!(id.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
        }
    }
}
