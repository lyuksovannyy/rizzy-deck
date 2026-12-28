//! Codes that write to somebody, call them or show a place, and addresses of other applications.
//!
//! What such an address opens is made anew from what is shown to the user. The code may ask for more, such as
//! a hidden recipient or a file to attach, and that never gets to the other application.

use super::{percent_decode, split_escaped, strip_prefix_any_case, unescape};
use std::fmt;

macro_rules! private {
    ($($name:ident),*) => {$(
        // The contents stay out of logs.
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(..)"))
            }
        }
    )*};
}
pub(super) use private;

private!(Mail, Phone, Message, Place);

/// A mail to write.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Mail {
    /// Whom it is to. Copies to others that the code asks for are left out.
    pub to: Vec<String>,
    /// Its subject, or empty.
    pub subject: String,
    /// Its text, or empty.
    pub body: String,
}

impl Mail {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let mail = if let Some(rest) = strip_prefix_any_case(text, "mailto:") {
            let (to, query) = rest.split_once('?').unwrap_or((rest, ""));
            let also = value(query, "to").unwrap_or_default();
            Self {
                to: (to.split(',').map(percent_decode))
                    .chain(also.split(',').map(str::to_owned))
                    .collect(),
                subject: value(query, "subject").unwrap_or_default(),
                body: value(query, "body").unwrap_or_default(),
            }
        } else if let Some(fields) = strip_prefix_any_case(text, "MATMSG:") {
            let mut mail = Self::default();
            for field in split_escaped(fields) {
                let Some((name, value)) = field.split_once(':') else {
                    continue;
                };
                match name.trim().to_ascii_uppercase().as_str() {
                    "TO" => mail.to.push(unescape(value)),
                    "SUB" => mail.subject = unescape(value),
                    "BODY" => mail.body = unescape(value),
                    _ => {}
                }
            }
            mail
        } else {
            let mut parts = strip_prefix_any_case(text, "SMTP:")?.splitn(3, ':');
            let mut part = || parts.next().unwrap_or_default().to_owned();
            Self {
                to: vec![part()],
                subject: part(),
                body: part(),
            }
        };
        let to = mail.to.iter().map(|to| to.trim().to_owned());
        let to: Vec<String> = to.filter(|to| !to.is_empty()).collect();
        let is_empty = to.is_empty() && mail.subject.is_empty() && mail.body.is_empty();
        (!is_empty).then_some(Self { to, ..mail })
    }

    /// Opens a mail program with it.
    pub fn address(&self) -> String {
        let to: Vec<String> = self.to.iter().map(|to| encode(to, "@")).collect();
        // Mails end their lines like this.
        let body = self.body.replace("\r\n", "\n").replace('\n', "\r\n");
        let fields = [("subject", &self.subject), ("body", &body)];
        let fields = fields.iter().filter(|(_, value)| !value.is_empty());
        let fields: Vec<String> = fields
            .map(|(name, value)| format!("{name}={}", encode(value, "")))
            .collect();
        let query = match fields.is_empty() {
            true => String::new(),
            false => format!("?{}", fields.join("&")),
        };
        format!("mailto:{}{query}", to.join(","))
    }
}

/// A number to call.
#[derive(Clone, PartialEq, Eq)]
pub struct Phone {
    /// As it is written in the code.
    pub number: String,
}

impl Phone {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let rest = strip_prefix_any_case(text, "tel:")?;
        let number = rest.split([';', '?']).next()?;
        phone_number(&percent_decode(number)).map(|number| Self { number })
    }

    /// Opens a program for calls with it.
    pub fn address(&self) -> String {
        format!("tel:{}", digits(&self.number))
    }
}

/// A short message to write.
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    /// Whom it is to, as it is written in the code. Several have commas between them.
    pub number: String,
    /// Its text, or empty.
    pub body: String,
}

impl Message {
    /// `sms:number?body=text`, and `SMSTO:number:text` with the text as it is.
    pub(super) fn parse(text: &str) -> Option<Self> {
        let prefixes = ["smsto:", "sms:", "mmsto:", "mms:"];
        let rest = (prefixes.iter()).find_map(|prefix| strip_prefix_any_case(text, prefix))?;
        let end = rest.find([':', '?', '&', ';']).unwrap_or(rest.len());
        let (number, rest) = rest.split_at(end);
        let body = match rest.strip_prefix(':') {
            Some(body) => body.to_owned(),
            // iPhones want "&" or ";" in front of it.
            None => value(rest.trim_start_matches([';', '?', '&']), "body").unwrap_or_default(),
        };
        let number = phone_number(&percent_decode(number))?;
        Some(Self { number, body })
    }

    /// Opens a program for messages with it.
    pub fn address(&self) -> String {
        let number = digits(&self.number);
        match self.body.is_empty() {
            true => format!("sms:{number}"),
            false => format!("sms:{number}?body={}", encode(&self.body, "")),
        }
    }
}

/// A place on the earth.
#[derive(Clone, PartialEq)]
pub struct Place {
    /// Degrees north, from -90 to 90.
    pub latitude: f64,
    /// Degrees east, from -180 to 180.
    pub longitude: f64,
    /// Its name or its postal address, if the code has one.
    pub name: Option<String>,
}

impl Place {
    /// `geo:52.5163,13.3777?q=name`. Where only the name is known, both numbers are 0.
    pub(super) fn parse(text: &str) -> Option<Self> {
        let rest = strip_prefix_any_case(text, "geo:")?;
        let (place, query) = rest.split_once('?').unwrap_or((rest, ""));
        let mut parts = place.split(';');
        let mut numbers = parts.next()?.split(',');
        let mut number = |most: f64| {
            let number: f64 = numbers.next()?.trim().parse().ok()?;
            // Neither infinite nor no number at all.
            (-most..=most).contains(&number).then_some(number)
        };
        let (latitude, longitude) = (number(90.0)?, number(180.0)?);
        // Numbers that mean something else, as on another planet.
        let mut parts = parts.filter_map(|part| part.split_once('='));
        let system = parts.find(|(name, _)| name.eq_ignore_ascii_case("crs"));
        if system.is_some_and(|(_, system)| !system.eq_ignore_ascii_case("wgs84")) {
            return None;
        }
        let name = value(&query.replace('+', " "), "q").filter(|name| !name.trim().is_empty());
        Some(Self {
            latitude,
            longitude,
            name,
        })
    }

    /// Whether only the name says where it is.
    pub fn is_only_named(&self) -> bool {
        self.name.is_some() && self.latitude == 0.0 && self.longitude == 0.0
    }

    /// The numbers as maps take them, or else the name.
    pub fn coordinates(&self) -> String {
        match &self.name {
            Some(name) if self.is_only_named() => name.clone(),
            _ => format!("{}, {}", self.latitude, self.longitude),
        }
    }

    /// Opens a program for maps with it.
    pub fn address(&self) -> String {
        match &self.name {
            Some(name) if self.is_only_named() => format!("geo:0,0?q={}", encode(name, "")),
            _ => format!("geo:{},{}", self.latitude, self.longitude),
        }
    }
}

/// The scheme of an address that another application opens. Only for one with slashes behind it and for
/// those that are known, because "Shelf:7" is one as well by its form.
pub(super) fn other_scheme(text: &str) -> Option<&str> {
    const KNOWN: [&str; 34] = [
        "bitcoin",
        "bitcoincash",
        "blob",
        "data",
        "dogecoin",
        "ethereum",
        "facetime",
        "facetime-audio",
        "fido",
        "file",
        "geo",
        "intent",
        "javascript",
        "lightning",
        "litecoin",
        "magnet",
        "mailto",
        "market",
        "matrix",
        "mms",
        "mmsto",
        "monero",
        "openpgp4fpr",
        "sip",
        "sips",
        "skype",
        "sms",
        "smsto",
        "spotify",
        "ssh",
        "tel",
        "vbscript",
        "view-source",
        "xmpp",
    ];
    let (scheme, rest) = text.split_once(':')?;
    let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && (scheme.bytes()).all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    let is_known = || KNOWN.iter().any(|known| scheme.eq_ignore_ascii_case(known));
    let is_whole = !rest.trim_start_matches('/').is_empty()
        && !text.contains(|c: char| c.is_whitespace() || c.is_control());
    // A broken link to a web page is no address of another application.
    let is_web = ["http", "https"]
        .iter()
        .any(|web| scheme.eq_ignore_ascii_case(web));
    (is_scheme && is_whole && !is_web && (rest.starts_with("//") || is_known())).then_some(scheme)
}

/// The value of a field in `a=b&c=d`.
fn value(query: &str, name: &str) -> Option<String> {
    let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
    let (_, value) = pairs.find(|(key, _)| key.eq_ignore_ascii_case(name))?;
    Some(percent_decode(value))
}

/// The number, if it is one that can be called.
fn phone_number(text: &str) -> Option<String> {
    let text = text.trim();
    let is_fine = |c: char| c.is_ascii_digit() || "+*#-.()/, \u{a0}".contains(c);
    (text.contains(|c: char| c.is_ascii_digit()) && text.chars().all(is_fine))
        .then(|| text.to_owned())
}

/// What a telephone needs of a number.
fn digits(number: &str) -> String {
    let needed = number
        .chars()
        .filter(|c| c.is_ascii_digit() || "+*#,".contains(*c));
    needed.collect::<String>().replace('#', "%23")
}

/// For a part of an address. The characters in `keep` have no meaning there.
fn encode(text: &str, keep: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        let c = char::from(byte);
        match c.is_ascii_alphanumeric() || "-._~".contains(c) || keep.contains(c) {
            true => encoded.push(c),
            false => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::super::Payload;

    #[test]
    fn mails_are_taken_apart_in_every_form() {
        for (text, to, subject, body, address) in [
            (
                "mailto:me@example.org",
                "me@example.org",
                "",
                "",
                "mailto:me@example.org",
            ),
            (
                "MAILTO:a+b@example.org,%63@example.org?Subject=A%20b+c&body=1%0D%0A2%263",
                "a+b@example.org c@example.org",
                "A b+c",
                "1\r\n2&3",
                "mailto:a%2Bb@example.org,c@example.org?subject=A%20b%2Bc&body=1%0D%0A2%263",
            ),
            (
                "mailto:?to=me@example.org",
                "me@example.org",
                "",
                "",
                "mailto:me@example.org",
            ),
            (
                r"MATMSG:TO:me@example.org;SUB:Hi\; you;BODY:Text;;",
                "me@example.org",
                "Hi; you",
                "Text",
                "mailto:me@example.org?subject=Hi%3B%20you&body=Text",
            ),
            (
                "SMTP:me@example.org:Hi:Text: more",
                "me@example.org",
                "Hi",
                "Text: more",
                "mailto:me@example.org?subject=Hi&body=Text%3A%20more",
            ),
        ] {
            let Payload::Mail(mail) = Payload::parse(text) else {
                panic!("{text}")
            };
            assert_eq!(mail.to.join(" "), to, "{text}");
            assert_eq!(
                (mail.subject.as_str(), mail.body.as_str()),
                (subject, body),
                "{text}"
            );
            assert_eq!(mail.address(), address, "{text}");
        }
    }

    #[test]
    fn a_mail_asks_for_nothing_that_is_not_shown() {
        let text = "mailto:a@example.org?bcc=spy@example.org&attach=/etc/passwd&cc=x@example.org&subject=Hi";
        let Payload::Mail(mail) = Payload::parse(text) else {
            panic!()
        };
        assert_eq!(mail.address(), "mailto:a@example.org?subject=Hi");
        // Nor can it get in through a field.
        let Payload::Mail(mail) = Payload::parse("mailto:a%3Fattach=x@example.org") else {
            panic!()
        };
        assert_eq!(mail.address(), "mailto:a%3Fattach%3Dx@example.org");
    }

    #[test]
    fn numbers_are_called_and_written_to() {
        for (text, number, address) in [
            (
                "tel:+44 20 7946 0958",
                "+44 20 7946 0958",
                "tel:+442079460958",
            ),
            ("TEL:*100%23", "*100#", "tel:*100%23"),
            ("tel:01-23;ext=4", "01-23", "tel:0123"),
        ] {
            let Payload::Phone(phone) = Payload::parse(text) else {
                panic!("{text}")
            };
            assert_eq!(
                (phone.number.as_str(), phone.address().as_str()),
                (number, address)
            );
        }
        for (text, number, body, address) in [
            ("sms:+4912", "+4912", "", "sms:+4912"),
            (
                "SMSTO:+4912:Hi: 50% off",
                "+4912",
                "Hi: 50% off",
                "sms:+4912?body=Hi%3A%2050%25%20off",
            ),
            (
                "sms:+4912?body=a%20b",
                "+4912",
                "a b",
                "sms:+4912?body=a%20b",
            ),
            ("sms:+4912;?&body=a", "+4912", "a", "sms:+4912?body=a"),
            ("mmsto:12&body=a", "12", "a", "sms:12?body=a"),
        ] {
            let Payload::Message(message) = Payload::parse(text) else {
                panic!("{text}")
            };
            assert_eq!(
                (message.number.as_str(), message.body.as_str()),
                (number, body),
                "{text}"
            );
            assert_eq!(message.address(), address);
        }
    }

    #[test]
    fn places_have_numbers_or_a_name() {
        for (text, coordinates, name, address) in [
            (
                "geo:52.5163,13.3777",
                "52.5163, 13.3777",
                None,
                "geo:52.5163,13.3777",
            ),
            (
                "GEO:-1.5,2,300;crs=WGS84;u=9?z=5",
                "-1.5, 2",
                None,
                "geo:-1.5,2",
            ),
            (
                "geo:52.5,13.4?q=The+Gate%2C%20Berlin",
                "52.5, 13.4",
                Some("The Gate, Berlin"),
                "geo:52.5,13.4",
            ),
            (
                "geo:0,0?q=Main+St%201",
                "Main St 1",
                Some("Main St 1"),
                "geo:0,0?q=Main%20St%201",
            ),
        ] {
            let Payload::Place(place) = Payload::parse(text) else {
                panic!("{text}")
            };
            assert_eq!(
                (place.coordinates().as_str(), place.name.as_deref()),
                (coordinates, name)
            );
            assert_eq!(place.address(), address);
        }
    }

    #[test]
    fn what_is_broken_or_unknown_is_not_opened() {
        for (text, scheme) in [
            ("mailto:", None),
            ("mailto:?cc=a@example.org", Some("mailto")),
            ("tel:CALL-ME", Some("tel")),
            ("tel:", None),
            ("sms:?body=a", Some("sms")),
            ("geo:91,0", Some("geo")),
            ("geo:NaN,inf", Some("geo")),
            ("geo:1", Some("geo")),
            ("geo:1,2;crs=Moon-2011", Some("geo")),
            ("steam://run/1", Some("steam")),
            ("Javascript:alert(1)", Some("Javascript")),
            ("file:///etc/passwd", Some("file")),
            // These only look like one.
            ("Shelf:7", None),
            ("Note: buy milk", None),
            ("see://this is a text", None),
            ("12:30", None),
            ("://x", None),
        ] {
            match (Payload::parse(text), scheme) {
                (Payload::Address { scheme: found }, Some(scheme)) => assert_eq!(found, scheme),
                (Payload::Text(found), None) => assert_eq!(found, text),
                (other, _) => panic!("{text}: {other:?}"),
            }
        }
    }
}
