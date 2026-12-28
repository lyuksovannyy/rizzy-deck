//! What can be done with what was read. The buttons, the menus and the keys all take it from here.

use crate::builtin_keys::{self, BuiltinKey};
use crate::services::Delivery;
use deck_vision::codes::Code;
use deck_vision::payload::Payload;

/// Something to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Act {
    /// Hands the text over, with the changes of the user.
    Deliver(Delivery),
    /// Copies a part of a code.
    Copy(Part),
    /// Opens the application that the code is for: a browser, a mail program, a map.
    Open,
    /// Looks for the number of a product with the search engine of the palette.
    Search,
    /// Shows the password or the key, or hides it again.
    Reveal(bool),
    /// Shows what is in the code as it is, or no longer.
    ShowRaw(bool),
    EditText,
    /// Keeps the line breaks of the picture, or joins the lines of each paragraph.
    KeepLines(bool),
    /// Lets the user choose a language to read in.
    ReadAgain,
    SaveAs,
    /// Shows the code that is in the picture of a text.
    ShowCode,
    /// Goes back to the text.
    ShowText,
    /// Removes the picture from the clipboard history, which it was read from.
    RemoveEntry,
}

/// A part of a code to copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// All of it, or the most useful of its fields: whom a mail is to, the numbers of a place.
    Whole,
    /// The password of a network, or the key of a one-time password.
    Secret,
    /// The name of a network.
    Network,
    /// The text of a mail or a message.
    Body,
}

/// An action as it is shown.
#[derive(Debug, Clone, Copy)]
pub(super) struct Item {
    pub act: Act,
    pub title: &'static str,
    pub key: Option<&'static BuiltinKey>,
    /// Whether a line sets it apart from the one before.
    pub starts_group: bool,
}

const fn item(act: Act, title: &'static str, key: Option<&'static BuiltinKey>) -> Item {
    Item {
        act,
        title,
        key,
        starts_group: false,
    }
}

const fn delivering(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::Copy => "Copy",
        Delivery::Paste => "Paste",
        Delivery::CopyAndPaste => "Copy and Paste",
    }
}

fn deliveries(delivery: Delivery) -> [Item; 2] {
    let other = delivery.other();
    [
        item(
            Act::Deliver(delivery),
            delivering(delivery),
            Some(&builtin_keys::ACCEPT_SCAN),
        ),
        item(
            Act::Deliver(other),
            delivering(other),
            Some(&builtin_keys::ACCEPT_SCAN_OTHERWISE),
        ),
    ]
}

const SAVE: Item = item(
    Act::SaveAs,
    "Save as File\u{2026}",
    Some(&builtin_keys::SAVE_SCAN),
);

/// What the actions for a text depend on.
#[derive(Debug, Clone, Copy)]
pub(super) struct TextSituation {
    pub delivery: Delivery,
    /// Whether there is a text.
    pub has_text: bool,
    /// Whether the lines of the picture are kept now; `None` if joining them changes nothing.
    pub keeps_lines: Option<bool>,
    /// Whether there is a picture that can be read again.
    pub can_read: bool,
    /// Whether there is a code in the picture, too.
    pub has_code: bool,
}

/// What can be done with a text. The first is what Enter does.
pub(super) fn for_text(now: TextSituation) -> Vec<Item> {
    let mut items = Vec::new();
    if now.has_text {
        items.extend(deliveries(now.delivery));
        let edit = item(Act::EditText, "Edit Text", Some(&builtin_keys::EDIT_SCAN));
        items.push(Item {
            starts_group: true,
            ..edit
        });
        items.extend(now.keeps_lines.map(|keeps| {
            let title = match keeps {
                true => "Join Lines",
                false => "Keep Line Breaks",
            };
            item(
                Act::KeepLines(!keeps),
                title,
                Some(&builtin_keys::JOIN_LINES),
            )
        }));
        items.push(SAVE);
    }
    let mut more = Vec::new();
    if now.can_read {
        let again = "Read Again in\u{2026}";
        more.push(item(Act::ReadAgain, again, Some(&builtin_keys::READ_AGAIN)));
    }
    if now.has_code {
        more.push(item(Act::ShowCode, "Show the Code", None));
    }
    if let Some(first) = more.first_mut() {
        first.starts_group = !items.is_empty();
    }
    items.extend(more);
    items
}

/// What the actions for a code depend on besides the code.
#[derive(Debug, Clone, Copy)]
pub(super) struct CodeSituation {
    pub delivery: Delivery,
    pub is_revealed: bool,
    pub is_raw: bool,
    /// Whether the picture was read for a text.
    pub has_text: bool,
    /// Whether the picture is in the clipboard history.
    pub has_entry: bool,
}

/// What can be done with a code. The first is what Enter does.
pub(super) fn for_code(code: &Code, now: CodeSituation) -> Vec<Item> {
    const FIRST: Option<&BuiltinKey> = Some(&builtin_keys::ACCEPT_SCAN);
    const REST: Option<&BuiltinKey> = Some(&builtin_keys::COPY_SCAN_REST);
    const OPEN: Option<&BuiltinKey> = Some(&builtin_keys::OPEN_SCANNED);
    let copy = |part, title, key| item(Act::Copy(part), title, key);
    let mut items = Vec::new();
    match &code.payload {
        Payload::Link(_) => items.extend([
            copy(Part::Whole, "Copy", FIRST),
            item(Act::Open, "Open in Browser", OPEN),
        ]),
        Payload::Wifi(wifi) if wifi.password.is_some() => {
            items.push(copy(Part::Secret, "Copy Password", FIRST));
            if !wifi.network.is_empty() {
                items.push(copy(Part::Network, "Copy Network Name", REST));
            }
        }
        Payload::Wifi(_) => items.push(copy(Part::Network, "Copy Network Name", FIRST)),
        Payload::OneTimePassword(otp) if otp.key.is_some() => items.extend([
            copy(Part::Secret, "Copy Setup Key", FIRST),
            copy(Part::Whole, "Copy Whole Link", REST),
        ]),
        Payload::OneTimePassword(_) => items.push(copy(Part::Whole, "Copy Whole Link", FIRST)),
        Payload::Mail(mail) => {
            if !mail.to.is_empty() {
                items.push(copy(Part::Whole, "Copy Address", FIRST));
            }
            if !mail.body.is_empty() {
                let key = if items.is_empty() { FIRST } else { REST };
                items.push(copy(Part::Body, "Copy Message", key));
            }
            // With nothing but a subject, there is nothing else to do.
            let key = if items.is_empty() { FIRST } else { OPEN };
            items.push(item(Act::Open, "Write Mail", key));
        }
        Payload::Phone(_) => items.extend([
            copy(Part::Whole, "Copy Number", FIRST),
            item(Act::Open, "Call", OPEN),
        ]),
        Payload::Message(message) => {
            items.push(copy(Part::Whole, "Copy Number", FIRST));
            if !message.body.is_empty() {
                items.push(copy(Part::Body, "Copy Message", REST));
            }
            items.push(item(Act::Open, "Write Message", OPEN));
        }
        Payload::Place(place) => {
            let title = match place.is_only_named() {
                true => "Copy",
                false => "Copy Coordinates",
            };
            items.push(copy(Part::Whole, title, FIRST));
            items.push(item(Act::Open, "Open in Maps", OPEN));
        }
        Payload::Contact(_) | Payload::Event(_) => {
            items.extend([copy(Part::Whole, "Copy", FIRST), SAVE]);
        }
        Payload::Product(_) => items.extend([
            copy(Part::Whole, "Copy", FIRST),
            item(Act::Search, "Search the Web", OPEN),
        ]),
        // It may open any program with anything, so there is no way to do it.
        Payload::Address { .. } => items.push(copy(Part::Whole, "Copy", FIRST)),
        Payload::Binary => items.push(Item { key: FIRST, ..SAVE }),
        Payload::Text(_) => {
            items.extend(deliveries(now.delivery));
            items.push(SAVE);
        }
    }
    let mut looks = Vec::new();
    // The rest of an export or of a damaged one-time password is nowhere but in the raw text.
    let has_field = match &code.payload {
        Payload::Wifi(wifi) => wifi.password.is_some(),
        Payload::OneTimePassword(otp) => otp.key.is_some(),
        _ => false,
    };
    if has_field && !now.is_raw {
        let (title, act) = match (&code.payload, now.is_revealed) {
            (Payload::Wifi(_), false) => ("Show Password", Act::Reveal(true)),
            (Payload::Wifi(_), true) => ("Hide Password", Act::Reveal(false)),
            (_, false) => ("Show Setup Key", Act::Reveal(true)),
            (_, true) => ("Hide Setup Key", Act::Reveal(false)),
        };
        looks.push(item(act, title, Some(&builtin_keys::SHOW_SCANNED_SECRET)));
    }
    // The bytes are shown as they are already.
    if code.payload != Payload::Binary {
        let raw = match now.is_raw {
            true => "Hide Raw",
            false => "Show Raw",
        };
        let raw_key = Some(&builtin_keys::SHOW_RAW);
        looks.push(item(Act::ShowRaw(!now.is_raw), raw, raw_key));
    }
    if now.has_text {
        looks.push(item(Act::ShowText, "Back to the Text", None));
    }
    // Whoever sees the picture there can sign in with it.
    if now.has_entry && matches!(code.payload, Payload::OneTimePassword(_)) {
        let title = "Remove This Picture from the History";
        looks.push(item(Act::RemoveEntry, title, None));
    }
    if let Some(first) = looks.first_mut() {
        first.starts_group = true;
    }
    items.extend(looks);
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_vision::codes::Format;

    fn code(text: &str) -> Code {
        Code {
            format: Format::QrCode,
            text: text.to_owned(),
            bytes: Vec::new(),
            corners: Vec::new(),
            payload: Payload::of(Format::QrCode, text, text.as_bytes()),
        }
    }

    fn titles(items: &[Item]) -> Vec<&'static str> {
        items.iter().map(|item| item.title).collect()
    }

    const NOW: CodeSituation = CodeSituation {
        delivery: Delivery::Copy,
        is_revealed: false,
        is_raw: false,
        has_text: false,
        has_entry: false,
    };

    #[test]
    fn enter_does_the_first_thing_and_no_key_does_two() {
        let texts = [
            "https://example.org",
            "WIFI:T:WPA;S:Home;P:x;;",
            "WIFI:S:Open;;",
            "otpauth://totp/A:b?secret=ABCD",
            "otpauth-migration://offline?data=x",
            "plain",
            "mailto:a@example.org?body=x",
            "mailto:?body=x",
            "mailto:?subject=x",
            "tel:12",
            "sms:12?body=x",
            "geo:1,2",
            "MECARD:N:x;;",
            "BEGIN:VEVENT\nSUMMARY:x",
            "steam://run/1",
            "a\0b",
        ];
        let text = TextSituation {
            delivery: Delivery::Paste,
            has_text: true,
            keeps_lines: Some(true),
            can_read: true,
            has_code: true,
        };
        let lists = (texts.iter().map(|text| for_code(&code(text), NOW))).chain([for_text(text)]);
        for items in lists {
            let first = items[0].key.map(|key| key.keys);
            assert_eq!(first, Some("Enter"), "{:?}", titles(&items));
            let mut keys: Vec<_> = items.iter().filter_map(|item| item.key).collect();
            let all = keys.len();
            keys.sort_by_key(|key| key.keys);
            keys.dedup_by_key(|key| key.keys);
            assert_eq!(keys.len(), all);
        }
    }

    #[test]
    fn a_link_is_copied_first_and_a_secret_is_shown_only_on_request() {
        let of = |text: &str| titles(&for_code(&code(text), NOW));
        assert_eq!(
            of("https://example.org"),
            ["Copy", "Open in Browser", "Show Raw"]
        );
        assert_eq!(
            of("WIFI:T:WPA;S:Home;P:x;;"),
            [
                "Copy Password",
                "Copy Network Name",
                "Show Password",
                "Show Raw"
            ]
        );
        assert_eq!(
            of("WIFI:S:;P:x;;"),
            ["Copy Password", "Show Password", "Show Raw"]
        );
        assert_eq!(of("WIFI:S:Open;;"), ["Copy Network Name", "Show Raw"]);
        assert_eq!(
            of("otpauth-migration://offline?data=x"),
            ["Copy Whole Link", "Show Raw"]
        );
        for (text, expected) in [
            ("steam://run/1", &["Copy", "Show Raw"][..]),
            ("a\0b", &["Save as File\u{2026}"]),
            ("tel:12", &["Copy Number", "Call", "Show Raw"]),
            (
                "mailto:a@example.org?body=x",
                &["Copy Address", "Copy Message", "Write Mail", "Show Raw"],
            ),
            (
                "sms:12?body=x",
                &["Copy Number", "Copy Message", "Write Message", "Show Raw"],
            ),
            ("geo:1,2", &["Copy Coordinates", "Open in Maps", "Show Raw"]),
            (
                "MECARD:N:x;;",
                &["Copy", "Save as File\u{2026}", "Show Raw"],
            ),
        ] {
            assert_eq!(of(text), expected);
        }
    }

    #[test]
    fn a_setup_key_can_be_removed_from_the_history() {
        let now = CodeSituation {
            has_entry: true,
            ..NOW
        };
        let has_it = |text: &str, now| {
            let items = for_code(&code(text), now);
            items.iter().any(|item| item.act == Act::RemoveEntry)
        };
        let setup = "otpauth://totp/A:b?secret=ABCD";
        assert!(has_it(setup, now) && has_it("otpauth-migration://offline?data=x", now));
        assert!(!has_it(setup, NOW) && !has_it("plain", now));
    }

    #[test]
    fn without_a_text_it_can_only_be_read_again() {
        let mut now = TextSituation {
            delivery: Delivery::Copy,
            has_text: false,
            keeps_lines: None,
            can_read: true,
            has_code: false,
        };
        assert_eq!(titles(&for_text(now)), ["Read Again in\u{2026}"]);
        now.can_read = false;
        assert!(for_text(now).is_empty());
    }
}
