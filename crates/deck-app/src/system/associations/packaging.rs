//! Checks that every package lists the program for the files that the viewer shows, and that none makes it the
//! default. The packages of Windows and macOS can only be read here.

use deck_media::kind::TYPES;

const ENTRY: &str = include_str!("../../../../../packaging/linux/rizzy-deck.desktop");
const ENTRY_SCRIPT: &str = include_str!("../../../../../scripts/make-desktop-entry.sh");
const PLIST: &str = include_str!("../../../../../packaging/macos/Info.plist");
const INSTALLER: &str = include_str!("../../../../../packaging/windows/associations.iss");
const SETUP: &str = include_str!("../../../../../scripts/setup.ps1");

fn extensions() -> Vec<&'static str> {
    let all = TYPES.iter().flat_map(|it| it.extensions);
    all.copied().collect()
}

/// What is between these in a text.
fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let (_, rest) = text.split_once(start).expect(start);
    rest.split_once(end).expect(end).0
}

/// What is between these, each time.
fn each<'a>(text: &'a str, start: &'a str, end: &str) -> Vec<&'a str> {
    let parts = text.split(start).skip(1);
    parts.map(|part| part.split(end).next().unwrap()).collect()
}

#[test]
fn the_launcher_entries_have_every_type() {
    let mimes: Vec<_> = TYPES.iter().flat_map(|it| it.mimes).copied().collect();
    let line = format!("MimeType={};", mimes.join(";"));
    for entry in [ENTRY, ENTRY_SCRIPT] {
        let found = entry.lines().find(|it| it.starts_with("MimeType="));
        assert_eq!(found, Some(&*line));
    }
    // Without a file, it starts the application as before.
    assert!(ENTRY.contains("\nExec=rizzy-deck %F\n"));
    assert!(ENTRY_SCRIPT.contains("\nExec=$exec_path %F\n"));
}

#[test]
fn both_launcher_entries_are_the_same() {
    let script = between(ENTRY_SCRIPT, "entry=\"", "\"\n");
    let script = script
        .replace("$exec_path", "rizzy-deck")
        .replace("$NAME", "rizzy-deck");
    let is_comment = |line: &&str| line.starts_with('#');
    let entry: Vec<_> = ENTRY.lines().filter(|it| !is_comment(it)).collect();
    assert_eq!(script.lines().collect::<Vec<_>>(), entry);
}

#[test]
fn the_app_for_macos_offers_itself_for_every_extension() {
    let types = between(
        PLIST,
        "<key>CFBundleDocumentTypes</key>",
        "LSMinimumSystemVersion",
    );
    let (about, list) = types
        .split_once("<key>CFBundleTypeExtensions</key>")
        .unwrap();
    assert_eq!(each(list, "<string>", "<"), extensions());
    assert!(each(about, "<string>", "<").ends_with(&["Viewer", "Alternate"]));
}

#[test]
fn windows_lists_every_extension() {
    // First the key of the extension, so that it is taken away last, and only if it is empty by then.
    let lines = INSTALLER.lines().filter(|it| it.contains(r"Classes\."));
    let lines: Vec<_> = lines.collect();
    let expected = extensions().into_iter().flat_map(|it| {
        let key = format!(r#"Root: HKLM; Subkey: "Software\Classes\.{it}"#);
        let own = format!(r#"{key}"; Flags: uninsdeletekeyifempty"#);
        let value = r#"ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: """#;
        let flags = "Flags: uninsdeletevalue uninsdeletekeyifempty";
        [own, format!(r#"{key}\OpenWithProgids"; {value}; {flags}"#)]
    });
    assert_eq!(lines, expected.collect::<Vec<_>>());
    let capabilities = each(INSTALLER, r#"ValueName: "."#, "\"");
    assert_eq!(capabilities, extensions());
    let list = between(SETUP, "$extensions = @(", ")");
    assert_eq!(
        list.split(',')
            .map(|it| it.trim().trim_matches('"'))
            .collect::<Vec<_>>(),
        extensions()
    );
    // The name that `windows.rs` looks for.
    assert!(INSTALLER.contains(
        r#"Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Rizzy Deck""#
    ));
    assert!(SETUP.contains(r#"@($registered, "Rizzy Deck", "Software\rizzy-deck\Capabilities")"#));
}

/// A value of the key of an extension itself would make the program its default.
#[test]
fn no_package_takes_the_files() {
    for line in INSTALLER.lines().filter(|it| it.contains(r"Classes\.")) {
        let has_value = line.contains("ValueType") || line.contains("ValueData");
        assert!(line.contains(r"\OpenWithProgids") || !has_value, "{line}");
    }
    for word in ["UserChoice", "OpenWithList", "assoc "] {
        assert!(!INSTALLER.contains(word) && !SETUP.contains(word), "{word}");
    }
    // They name the command that brings another program back, for the user to run.
    let install = include_str!("../../../../../packaging/linux/install.sh");
    for script in [install, ENTRY_SCRIPT] {
        let mut calls = script.lines().filter(|it| it.contains("xdg-mime default"));
        assert!(calls.all(|it| it.trim().starts_with("taken+=")));
        assert!(
            script.contains("\n  tell_changes \"$OPENERS\"\n")
                || script.contains("\ntell_changes \"$OPENERS\"\n")
        );
    }
    let setup = include_str!("../../../../../scripts/setup.sh");
    for word in ["mimeapps", "gio mime"] {
        for script in [install, ENTRY_SCRIPT, setup] {
            assert!(!script.contains(word), "{word}");
        }
    }
    assert!(!setup.contains("xdg-mime"));
}
