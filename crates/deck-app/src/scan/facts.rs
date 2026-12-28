//! What a code says, in words. Everything goes through [`visible`], so that no character is hidden from the
//! user. Passwords and keys are marked, and are drawn as dots.

use deck_vision::codes::Code;
use deck_vision::payload::{Link, LinkWarning, OtpKind, Payload, visible};
use std::fmt::Write as _;

/// A line of what is in a code.
pub(super) struct Fact {
    pub label: &'static str,
    pub value: String,
    /// Whether it is shown only on request.
    pub is_secret: bool,
}

fn fact(label: &'static str, value: impl Into<String>) -> Fact {
    Fact {
        label,
        value: value.into(),
        is_secret: false,
    }
}

fn secret(label: &'static str, value: &str) -> Fact {
    Fact {
        is_secret: true,
        ..fact(label, visible(value))
    }
}

/// What kind of contents it has.
pub(super) fn kind(code: &Code) -> &'static str {
    match &code.payload {
        Payload::Link(_) => "Web link",
        Payload::Wifi(_) => "Wi-Fi network",
        Payload::OneTimePassword(_) => "One-time password",
        Payload::Mail(_) => "Mail",
        Payload::Phone(_) => "Phone number",
        Payload::Message(_) => "Message",
        Payload::Place(_) => "Place",
        Payload::Contact(_) => "Contact",
        Payload::Event(_) => "Event",
        Payload::Product(_) => "Product number",
        Payload::Address { .. } => "Address of an application",
        Payload::Binary => "Data",
        Payload::Text(_) => "Text",
    }
}

/// Its name in a list. Nothing secret is in it.
pub(super) fn heading(code: &Code) -> String {
    let name = match &code.payload {
        Payload::Link(link) => visible(&link.host),
        Payload::Wifi(wifi) => visible(&wifi.network),
        Payload::OneTimePassword(otp) => {
            let name = otp.issuer.as_ref().or(otp.account.as_ref());
            name.map_or_else(String::new, |name| visible(name))
        }
        Payload::Mail(mail) => {
            let name = mail.to.first().unwrap_or(&mail.subject);
            visible(name)
        }
        Payload::Phone(phone) => visible(&phone.number),
        Payload::Message(message) => visible(&message.number),
        Payload::Place(place) => visible(&place.name.clone().unwrap_or(place.coordinates())),
        Payload::Contact(contact) => first_line(&contact.text()),
        Payload::Event(event) => first_line(&event.text()),
        Payload::Product(number) => visible(number),
        Payload::Address { .. } => first_line(&code.text),
        Payload::Binary => String::new(),
        Payload::Text(text) => first_line(text),
    };
    match name.is_empty() {
        true => kind(code).to_owned(),
        false => name,
    }
}

fn first_line(text: &str) -> String {
    let first = text.lines().find(|line| !line.trim().is_empty());
    visible(first.unwrap_or_default().trim())
}

/// The bytes of a code that is no text.
pub(super) fn bytes(code: &Code) -> String {
    let mut shown = String::with_capacity(code.bytes.len() * 3);
    for (index, byte) in code.bytes.iter().enumerate() {
        let before = if index == 0 { "" } else { " " };
        // Writing into a string never fails.
        let _ = write!(shown, "{before}{byte:02x}");
    }
    shown
}

/// What it says, line by line. Empty for what is shown whole.
pub(super) fn facts(code: &Code) -> Vec<Fact> {
    let mut facts = Vec::new();
    match &code.payload {
        Payload::Link(_)
        | Payload::Text(_)
        | Payload::Product(_)
        | Payload::Address { .. }
        | Payload::Binary => {}
        Payload::Mail(mail) => facts.extend(filled([
            ("To", mail.to.join("\n")),
            ("Subject", mail.subject.clone()),
            ("Message", mail.body.clone()),
        ])),
        Payload::Phone(phone) => facts.push(fact("Number", visible(&phone.number))),
        Payload::Message(message) => facts.extend(filled([
            ("Number", message.number.clone()),
            ("Message", message.body.clone()),
        ])),
        Payload::Place(place) => {
            facts.extend(place.name.as_ref().map(|name| fact("Name", visible(name))));
            if !place.is_only_named() {
                facts.push(fact("Coordinates", place.coordinates()));
            }
        }
        Payload::Contact(contact) => facts.extend(filled([
            ("Name", contact.name.clone()),
            ("Title", contact.title.clone()),
            ("Company", contact.organization.clone()),
            ("Phone", contact.phones.join("\n")),
            ("Mail", contact.mails.join("\n")),
            ("Address", contact.addresses.join("\n")),
            ("Web site", contact.sites.join("\n")),
            ("Note", contact.note.clone()),
        ])),
        Payload::Event(event) => facts.extend(filled([
            ("Title", event.title.clone()),
            ("Begins", event.start.clone()),
            ("Ends", event.end.clone()),
            ("Place", event.place.clone()),
            ("About", event.about.clone()),
        ])),
        Payload::Wifi(wifi) => {
            if !wifi.network.is_empty() {
                facts.push(fact("Network", visible(&wifi.network)));
            }
            facts.push(fact("Security", wifi.security.name()));
            if wifi.is_hidden {
                facts.push(fact("Visibility", "Does not announce its name"));
            }
            if let Some(password) = &wifi.password {
                facts.push(secret("Password", password.reveal()));
            }
        }
        Payload::OneTimePassword(otp) => {
            let of = |label, value: &Option<String>| {
                let value = value.as_ref();
                value.map(|value| fact(label, visible(value)))
            };
            facts.extend(of("Issuer", &otp.issuer));
            facts.extend(of("Account", &otp.account));
            facts.push(fact("Type", type_of(otp.kind)));
            if matches!(otp.kind, OtpKind::Timed { .. } | OtpKind::Counted { .. }) {
                let digits = format!("{} digits, {}", otp.digits, visible(&otp.algorithm));
                facts.push(fact("Passwords", digits));
            }
            if let Some(key) = &otp.key {
                facts.push(secret("Setup key", key.reveal()));
            }
        }
    }
    facts
}

/// Those that have a value.
fn filled<const N: usize>(fields: [(&'static str, String); N]) -> impl Iterator<Item = Fact> {
    let fields = fields.into_iter().filter(|(_, value)| !value.is_empty());
    fields.map(|(label, value)| fact(label, visible(&value)))
}

fn type_of(kind: OtpKind) -> String {
    match kind {
        OtpKind::Timed { period } => format!("A new password every {period} seconds"),
        OtpKind::Counted { counter } => format!("A new password with each use, from {counter}"),
        OtpKind::Export => "Accounts exported from an authenticator".to_owned(),
        OtpKind::Unknown => "Not known here".to_owned(),
    }
}

/// What to know about it before using it.
pub(super) fn notes(code: &Code) -> Vec<String> {
    match &code.payload {
        Payload::Link(link) => warnings(link),
        Payload::OneTimePassword(_) => vec![
            "Whoever has this can sign in as you. Copy it only into your authenticator.".to_owned(),
        ],
        Payload::Wifi(wifi) if wifi.network.is_empty() => {
            vec!["The code does not say which network the password is for.".to_owned()]
        }
        Payload::Address { scheme } => {
            vec![format!(
                "This opens another application, for \u{201c}{scheme}\u{201d}. Rizzy Deck does not know \
                 what it does there."
            )]
        }
        _ => Vec::new(),
    }
}

fn warnings(link: &Link) -> Vec<String> {
    let host = visible(&link.host);
    let say = |warning: &LinkWarning| match warning {
        LinkWarning::NameBeforeAt => format!(
            "There is a name before the \u{201c}@\u{201d} that may look like the site. The link \
             leads to {host}."
        ),
        LinkWarning::International {
            letters,
            ascii,
            is_mixed,
        } => {
            let (letters, ascii) = (visible(letters), visible(ascii));
            match is_mixed {
                true => format!(
                    "{letters} mixes letters of several alphabets, which can imitate another \
                     site. Its real name is {ascii}."
                ),
                false => {
                    format!("{letters} has letters other than a to z. Its real name is {ascii}.")
                }
            }
        }
        LinkWarning::IpAddress => "The site has a number instead of a name.".to_owned(),
        LinkWarning::NotEncrypted => {
            "The connection is not encrypted: others can read and change it on the way.".to_owned()
        }
    };
    link.warnings.iter().map(say).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_vision::codes::Format;

    fn code(format: Format, text: &str) -> Code {
        Code {
            format,
            text: text.to_owned(),
            bytes: Vec::new(),
            corners: Vec::new(),
            payload: Payload::of(format, text, text.as_bytes()),
        }
    }

    fn qr(text: &str) -> Code {
        code(Format::QrCode, text)
    }

    #[test]
    fn the_name_of_a_code_has_nothing_secret() {
        for (text, kind_of, name) in [
            ("https://example.org/a", "Web link", "example.org"),
            ("WIFI:T:WPA;S:Home;P:hunter2;;", "Wi-Fi network", "Home"),
            ("WIFI:T:WPA;P:hunter2;;", "Wi-Fi network", "Wi-Fi network"),
            (
                "otpauth://totp/Example:me?secret=HUNTER",
                "One-time password",
                "Example",
            ),
            (
                "otpauth-migration://offline?data=HUNTER",
                "One-time password",
                "One-time password",
            ),
            ("\n  two\nlines", "Text", "two"),
        ] {
            let code = qr(text);
            assert_eq!((kind(&code), heading(&code).as_str()), (kind_of, name));
        }
        for (text, kind_of, name) in [
            ("mailto:a@example.org", "Mail", "a@example.org"),
            ("tel:+44 20", "Phone number", "+44 20"),
            ("sms:12?body=x", "Message", "12"),
            ("geo:1,2?q=Here", "Place", "Here"),
            ("MECARD:N:Example,Ada;TEL:12;;", "Contact", "Ada Example"),
            ("BEGIN:VEVENT\nSUMMARY:Party", "Event", "Party"),
            (
                "steam://run/1",
                "Address of an application",
                "steam://run/1",
            ),
            ("a\0b", "Data", "Data"),
        ] {
            let code = qr(text);
            assert_eq!((kind(&code), heading(&code).as_str()), (kind_of, name));
        }
        assert_eq!(
            bytes(&Code {
                bytes: vec![0, 171],
                ..qr("a\0b")
            }),
            "00 ab"
        );
        let product = code(Format::Ean13, "4006381333931");
        assert_eq!(kind(&product), "Product number");
    }

    #[test]
    fn secrets_are_marked() {
        for text in [
            "WIFI:T:WPA;S:Home;P:HUNTER;H:true;;",
            "WIFI:T:WPA;S:;P:HUNTER;;",
            "otpauth://totp/Example:me?secret=HUNTER&digits=8",
        ] {
            let facts = facts(&qr(text));
            assert!(facts.iter().all(|fact| !fact.value.is_empty()));
            let of = |is_secret| facts.iter().filter(move |fact| fact.is_secret == is_secret);
            assert_eq!(of(true).count(), 1);
            assert!(of(true).all(|fact| fact.value == "HUNTER"));
            assert!(of(false).all(|fact| !fact.value.contains("HUNTER")));
        }
    }

    #[test]
    fn a_contact_and_a_mail_have_only_the_fields_that_are_there() {
        let shown = |text: &str| -> Vec<String> {
            let facts = facts(&qr(text)).into_iter();
            facts
                .map(|fact| format!("{}: {}", fact.label, fact.value))
                .collect()
        };
        assert_eq!(
            shown("MECARD:N:Example,Ada;TEL:1;TEL:2\u{202e};;"),
            ["Name: Ada Example", "Phone: 1\n2<U+202E>"]
        );
        assert_eq!(shown("mailto:?subject=Hi"), ["Subject: Hi"]);
        assert_eq!(shown("geo:0,0?q=Here"), ["Name: Here"]);
        assert_eq!(notes(&qr("steam://run/1")).len(), 1);
    }

    #[test]
    fn a_link_that_imitates_another_is_warned_of() {
        let notes = notes(&qr("http://bank.example@p\u{430}ypal.example"));
        assert_eq!(notes.len(), 3);
        assert!(notes[0].ends_with("The link leads to p\u{430}ypal.example."));
        assert!(notes[1].contains("xn--"), "{}", notes[1]);
        assert!(super::notes(&qr("https://example.org")).is_empty());
    }

    #[test]
    fn what_cannot_be_seen_is_shown() {
        let code = qr("WIFI:T:WPA;S:a\u{202e}b;P:x\u{1}y;;");
        let facts = facts(&code);
        assert_eq!(facts[0].value, "a<U+202E>b");
        assert_eq!(facts.last().unwrap().value, "x\u{2401}y");
    }
}
