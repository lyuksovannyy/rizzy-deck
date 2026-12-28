//! Contacts and events: vCard, MECARD and iCalendar. Only the main fields are read; the file that is saved has
//! all that the code has.

use super::message::private;
use super::{split_escaped, strip_prefix_any_case, unescape};
use std::fmt;

private!(Contact, Event);

/// A person or a company.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Contact {
    /// Its name, or empty.
    pub name: String,
    /// Where the person works, or empty.
    pub organization: String,
    /// What the person does there, or empty.
    pub title: String,
    /// Telephone numbers.
    pub phones: Vec<String>,
    /// Mail addresses.
    pub mails: Vec<String>,
    /// Postal addresses, each on one line.
    pub addresses: Vec<String>,
    /// Web sites.
    pub sites: Vec<String>,
    /// Something else about it, or empty.
    pub note: String,
    /// The contents of a `.vcf` file.
    pub file: String,
}

impl Contact {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let contact = match strip_prefix_any_case(text, "MECARD:") {
            Some(fields) => Self::of_mecard(fields),
            None => Self::of_vcard(strip_prefix_any_case(text, "BEGIN:VCARD").map(|_| text)?),
        };
        let mut lines = contact.lines();
        lines.next()?;
        drop(lines);
        Some(contact)
    }

    fn of_vcard(text: &str) -> Self {
        let mut contact = Self {
            file: file(text),
            ..Self::default()
        };
        let mut parts = String::new();
        for Property { name, value, .. } in properties(text) {
            let plain = || plain(&value);
            match name.as_str() {
                "FN" => contact.name = plain(),
                "N" => {
                    // Family, given, more, before and after, which are said in another order.
                    let part: Vec<String> = split_escaped(&value).map(self::plain).collect();
                    let order = [3, 1, 2, 0, 4].map(|at| part.get(at).map_or("", String::as_str));
                    parts = join(&order, " ");
                }
                "ORG" => {
                    let part: Vec<String> = split_escaped(&value).map(self::plain).collect();
                    contact.organization = join(&part, ", ");
                }
                "TITLE" => contact.title = plain(),
                "TEL" => {
                    let number = plain();
                    let number = strip_prefix_any_case(&number, "tel:").unwrap_or(&number);
                    contact.phones.push(number.to_owned());
                }
                "EMAIL" => contact.mails.push(plain()),
                "ADR" => {
                    let part: Vec<String> = split_escaped(&value).map(self::plain).collect();
                    contact.addresses.push(join(&part, ", "));
                }
                "URL" => contact.sites.push(plain()),
                "NOTE" => contact.note = plain(),
                // Only the first card counts.
                "END" => break,
                _ => {}
            }
        }
        if contact.name.is_empty() {
            contact.name = parts;
        }
        contact.tidy()
    }

    fn of_mecard(fields: &str) -> Self {
        let mut contact = Self::default();
        let mut name = (String::new(), String::new());
        for field in split_escaped(fields) {
            let Some((key, value)) = field.split_once(':') else {
                continue;
            };
            let text = unescape(value).trim().to_owned();
            match key.trim().to_ascii_uppercase().as_str() {
                // The family has the first place.
                "N" => {
                    name = match text.split_once(',') {
                        Some((family, given)) => (family.trim().into(), given.trim().into()),
                        None => (String::new(), text),
                    };
                }
                "ORG" => contact.organization = text,
                "TITLE" => contact.title = text,
                "TEL" => contact.phones.push(text),
                "EMAIL" => contact.mails.push(text),
                "ADR" => contact.addresses.push(text),
                "URL" => contact.sites.push(text),
                "NOTE" => contact.note = text,
                _ => {}
            }
        }
        let (family, given) = name;
        contact.name = join(&[&given, &family], " ");
        let mut contact = contact.tidy();
        let mut lines = vec![
            "BEGIN:VCARD".to_owned(),
            "VERSION:3.0".to_owned(),
            format!("N:{};{};;;", escape(&family), escape(&given)),
        ];
        let one = |text: &String| match text.is_empty() {
            true => Vec::new(),
            false => vec![text.clone()],
        };
        // A card has to have a name.
        lines.push(format!(
            "FN:{}",
            escape(contact.lines().next().unwrap_or(""))
        ));
        for (key, values) in [
            ("ORG:", one(&contact.organization)),
            ("TITLE:", one(&contact.title)),
            ("TEL:", contact.phones.clone()),
            ("EMAIL:", contact.mails.clone()),
            ("ADR:;;", contact.addresses.clone()),
            ("URL:", contact.sites.clone()),
            ("NOTE:", one(&contact.note)),
        ] {
            let end = if key == "ADR:;;" { ";;;;" } else { "" };
            lines.extend((values.iter()).map(|value| format!("{key}{}{end}", escape(value))));
        }
        lines.push("END:VCARD".into());
        contact.file = file(&lines.join("\n"));
        contact
    }

    /// Without empty values, and with each only once.
    fn tidy(mut self) -> Self {
        for values in [
            &mut self.phones,
            &mut self.mails,
            &mut self.addresses,
            &mut self.sites,
        ] {
            let mut kept: Vec<String> = Vec::new();
            for value in values.drain(..) {
                if !value.is_empty() && !kept.contains(&value) {
                    kept.push(value);
                }
            }
            *values = kept;
        }
        self
    }

    /// What there is of the fields, in their order.
    fn lines(&self) -> impl Iterator<Item = &str> {
        let one = [&self.name, &self.title, &self.organization];
        let several = [&self.phones, &self.mails, &self.addresses, &self.sites];
        let all = (one.into_iter())
            .chain(several.into_iter().flatten())
            .chain([&self.note]);
        all.map(String::as_str).filter(|line| !line.is_empty())
    }

    /// The fields as a text, each on its line.
    pub fn text(&self) -> String {
        self.lines().collect::<Vec<_>>().join("\n")
    }
}

/// Something in a calendar.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Event {
    /// What it is, or empty.
    pub title: String,
    /// When it begins, or empty: "2026-12-28 19:00 UTC". Without a zone it is the time at the place.
    pub start: String,
    /// When it ends, or empty. Of whole days, the last one.
    pub end: String,
    /// Where it is, or empty.
    pub place: String,
    /// More about it, or empty.
    pub about: String,
    /// The contents of an `.ics` file.
    pub file: String,
}

impl Event {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let is_calendar = strip_prefix_any_case(text, "BEGIN:VCALENDAR").is_some();
        if !is_calendar && strip_prefix_any_case(text, "BEGIN:VEVENT").is_none() {
            return None;
        }
        let mut event = Self {
            file: match is_calendar {
                true => file(text),
                false => file(&format!(
                    "BEGIN:VCALENDAR\nVERSION:2.0\nPRODID:-//Rizzy Deck//Scan//EN\n{}\nEND:VCALENDAR",
                    text.trim()
                )),
            },
            ..Self::default()
        };
        // A calendar has other things in it, such as time zones, and an event may have alarms.
        let mut inside: Vec<String> = Vec::new();
        let mut last_day = None;
        for Property {
            name,
            parameters,
            value,
        } in properties(text)
        {
            match name.as_str() {
                "BEGIN" => inside.push(value.trim().to_ascii_uppercase()),
                "END" => {
                    if inside.pop().as_deref() == Some("VEVENT") {
                        break;
                    }
                }
                _ if inside.last().map(String::as_str) != Some("VEVENT") => {}
                "SUMMARY" => event.title = plain(&value),
                "LOCATION" => event.place = plain(&value),
                "DESCRIPTION" => event.about = plain(&value),
                "DTSTART" => event.start = when(&value, &parameters),
                "DTEND" => {
                    event.end = when(&value, &parameters);
                    last_day = day_before(&value);
                }
                _ => {}
            }
        }
        // The day that is named is the first one after it.
        event.end = last_day.unwrap_or(event.end);
        if event.end == event.start {
            event.end.clear();
        }
        let is_empty = event.title.is_empty() && event.start.is_empty() && event.place.is_empty();
        (!is_empty).then_some(event)
    }

    /// The fields as a text, each on its line.
    pub fn text(&self) -> String {
        let time = join(&[&self.start, &self.end], " \u{2013} ");
        join(&[&self.title, &time, &self.place, &self.about], "\n")
    }
}

/// A line of a file.
struct Property {
    /// In capitals, without the group in front.
    name: String,
    /// Such as `TZID=Europe/Kyiv`.
    parameters: Vec<String>,
    /// Still with its backslashes.
    value: String,
}

/// The lines of a file, whole again where they were folded.
fn properties(text: &str) -> Vec<Property> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        match lines.last_mut() {
            Some(last) if line.starts_with([' ', '\t']) => last.push_str(&line[1..]),
            // Old cards fold in this way.
            Some(last) if last.ends_with('=') && is_quoted_printable(last) => {
                last.pop();
                last.push_str(line);
            }
            _ => lines.push(line.to_owned()),
        }
    }
    let property = |line: &String| {
        let mut is_quoted = false;
        let end = line.find(|c| {
            is_quoted ^= c == '"';
            c == ':' && !is_quoted
        })?;
        let mut head = line[..end].split(';');
        let name = head.next()?;
        let name = name.rsplit('.').next().unwrap_or(name);
        let value = &line[end + 1..];
        Some(Property {
            name: name.trim().to_ascii_uppercase(),
            parameters: head.map(str::to_owned).collect(),
            value: match is_quoted_printable(line) {
                true => quoted_printable(value),
                false => value.to_owned(),
            },
        })
    };
    lines.iter().filter_map(property).collect()
}

fn is_quoted_printable(line: &str) -> bool {
    let head = line.split(':').next().unwrap_or_default();
    head.to_ascii_uppercase().contains("QUOTED-PRINTABLE")
}

/// `=C3=A4`. A character that means something in the file has a backslash then, as in newer cards.
fn quoted_printable(value: &str) -> String {
    // The same as the escapes of an address, but for the sign.
    let value = value.replace('%', "=25").replace('=', "%");
    super::percent_decode(&value)
}

/// A value without its backslashes, and on lines of its own where it says so.
fn plain(value: &str) -> String {
    let mut plain = String::with_capacity(value.len());
    let mut chars = value.trim().chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => plain.extend(chars.next().map(|c| match c {
                'n' | 'N' => '\n',
                c => c,
            })),
            c => plain.push(c),
        }
    }
    plain
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | ',' | ';' => escaped.extend(['\\', c]),
            '\n' => escaped.push_str("\\n"),
            // Nothing else may begin a line.
            c if c.is_control() => {}
            c => escaped.push(c),
        }
    }
    escaped
}

/// The parts that are not empty.
fn join(parts: &[impl AsRef<str>], between: &str) -> String {
    let parts = parts.iter().map(|part| part.as_ref().trim());
    let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
    parts.join(between)
}

/// The contents of a file, whose lines end as the standards want it.
fn file(text: &str) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    lines.join("\r\n") + "\r\n"
}

/// `20261228T190000Z` for people. What has another form stays as it is.
fn when(value: &str, parameters: &[String]) -> String {
    let value = value.trim();
    let (day, time) = value.split_once('T').unwrap_or((value, ""));
    let Some((year, month, day)) = date(day) else {
        return value.to_owned();
    };
    let date = format!("{year:04}-{month:02}-{day:02}");
    let is_utc = time.ends_with('Z');
    let digits = time.trim_end_matches('Z');
    if digits.len() < 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return date;
    }
    let zone = parameters
        .iter()
        .find_map(|it| strip_prefix_any_case(it, "TZID="));
    let zone = match (is_utc, zone) {
        (true, _) => " UTC".to_owned(),
        (false, Some(zone)) => format!(" {}", zone.trim_matches('"')),
        (false, None) => String::new(),
    };
    format!("{date} {}:{}{zone}", &digits[..2], &digits[2..4])
}

/// The year, the month and the day of `20261228`.
fn date(text: &str) -> Option<(u32, u32, u32)> {
    if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = |from: usize, to: usize| text[from..to].parse::<u32>().ok();
    let (year, month, day) = (number(0, 4)?, number(4, 6)?, number(6, 8)?);
    ((1..=12).contains(&month) && (1..=days(year, month)).contains(&day))
        .then_some((year, month, day))
}

fn days(year: u32, month: u32) -> u32 {
    let is_leap = year.is_multiple_of(4) && !year.is_multiple_of(100) || year.is_multiple_of(400);
    match month {
        2 if is_leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The day before one that is given without a time.
fn day_before(value: &str) -> Option<String> {
    let (year, month, day) = match date(value.trim())? {
        (year, month, day @ 2..) => (year, month, day - 1),
        (year, month @ 2.., _) => (year, month - 1, days(year, month - 1)),
        (year, ..) => (year.checked_sub(1)?, 12, 31),
    };
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

#[cfg(test)]
mod tests {
    use super::super::Payload;
    use super::*;

    fn contact(text: &str) -> Contact {
        match Payload::parse(text) {
            Payload::Contact(contact) => contact,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn event(text: &str) -> Event {
        match Payload::parse(text) {
            Payload::Event(event) => event,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn a_vcard_is_taken_apart() {
        let text = "BEGIN:VCARD\r\nVERSION:3.0\r\nN:Example;Ada;;Dr.;\r\nFN:Dr. Ada\r\n  Example\r\n\
            ORG:Example\\, Ltd;Research\r\nTITLE:Engineer\r\nitem1.TEL;TYPE=\"a:b\",work:+44 20\r\n\
            TEL;VALUE=uri:tel:+44-21\r\nTEL:+44 20\r\nEMAIL;TYPE=INTERNET:ada@example.org\r\n\
            ADR;TYPE=home:;;1 Main St;Town;;12345;UK\r\nURL:https://example.org/a:b\r\n\
            NOTE:one\\ntwo\r\nPHOTO:xxxx\r\nEND:VCARD\r\n";
        let ada = contact(text);
        assert_eq!(ada.name, "Dr. Ada Example");
        assert_eq!(
            (ada.organization.as_str(), ada.title.as_str()),
            ("Example, Ltd, Research", "Engineer")
        );
        assert_eq!(ada.phones, ["+44 20", "+44-21"]);
        assert_eq!(ada.mails, ["ada@example.org"]);
        assert_eq!(ada.addresses, ["1 Main St, Town, 12345, UK"]);
        assert_eq!(ada.sites, ["https://example.org/a:b"]);
        assert_eq!(ada.note, "one\ntwo");
        // The file has everything, also what is not shown.
        assert_eq!(ada.file, text);
        assert!(
            ada.text()
                .starts_with("Dr. Ada Example\nEngineer\nExample, Ltd, Research\n+44 20\n")
        );
    }

    #[test]
    fn old_and_broken_cards_are_read_as_far_as_possible() {
        let old = contact(
            "begin:vcard\nVERSION:2.1\nN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BCller;J=C3=B6rg=\n;;;\nTEL;CELL:100%\nEND:VCARD",
        );
        assert_eq!(
            (old.name.as_str(), old.phones[0].as_str()),
            ("J\u{f6}rg M\u{fc}ller", "100%")
        );
        // Cut off.
        assert_eq!(contact("BEGIN:VCARD\nTEL:12").phones, ["12"]);
        for nothing in [
            "BEGIN:VCARD",
            "BEGIN:VCARD\nEND:VCARD",
            "MECARD:;;",
            "MECARD:TEL:;;",
        ] {
            assert!(
                matches!(Payload::parse(nothing), Payload::Text(_)),
                "{nothing}"
            );
        }
    }

    #[test]
    fn a_mecard_becomes_a_file_that_others_read() {
        let ada = contact(
            r"MECARD:N:Example,Ada;TEL:+4420;TEL:+4420;EMAIL:a@example.org;ADR:1 Main St\, Town;NOTE:x\;y;;",
        );
        assert_eq!((ada.name.as_str(), ada.phones.len()), ("Ada Example", 1));
        let expected = "BEGIN:VCARD\r\nVERSION:3.0\r\nN:Example;Ada;;;\r\nFN:Ada Example\r\nTEL:+4420\r\n\
            EMAIL:a@example.org\r\nADR:;;1 Main St\\, Town;;;;\r\nNOTE:x\\;y\r\nEND:VCARD\r\n";
        assert_eq!(ada.file, expected);
        let again = contact(&ada.file);
        assert_eq!(
            (again.name, again.addresses, again.note),
            (ada.name, ada.addresses, ada.note)
        );
        let no_name = contact("MECARD:TEL:12\nEND:VCARD;;");
        assert!(
            no_name.file.contains("\r\nTEL:12\\nEND:VCARD\r\n"),
            "no line of its own"
        );
    }

    #[test]
    fn an_event_is_taken_apart() {
        let text = "BEGIN:VCALENDAR\nVERSION:2.0\nBEGIN:VTIMEZONE\nTZID:Europe/Kyiv\nDTSTART:19700101T000000\nEND:VTIMEZONE\n\
            BEGIN:VEVENT\nSUMMARY:Party\\, late\nDTSTART;TZID=Europe/Kyiv:20261228T190000\nDTEND:20261228T230000Z\n\
            LOCATION:Room 4\nBEGIN:VALARM\nDESCRIPTION:Alarm\nEND:VALARM\nDESCRIPTION:Bring\\ncake\nEND:VEVENT\n\
            BEGIN:VEVENT\nSUMMARY:Another\nEND:VEVENT\nEND:VCALENDAR";
        let party = event(text);
        assert_eq!(party.title, "Party, late");
        assert_eq!(party.start, "2026-12-28 19:00 Europe/Kyiv");
        assert_eq!(party.end, "2026-12-28 23:00 UTC");
        assert_eq!(
            (party.place.as_str(), party.about.as_str()),
            ("Room 4", "Bring\ncake")
        );
        assert_eq!(party.file.lines().count(), text.lines().count());

        // Without a calendar around it, it gets one.
        let day = event(
            "BEGIN:VEVENT\nSUMMARY:Day\nDTSTART;VALUE=DATE:20270101\nDTEND;VALUE=DATE:20270102\nEND:VEVENT",
        );
        assert!(
            day.file
                .starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:")
        );
        assert!(day.file.ends_with("END:VEVENT\r\nEND:VCALENDAR\r\n"));
        assert_eq!((day.start.as_str(), day.end.as_str()), ("2027-01-01", ""));
        assert_eq!(day.text(), "Day\n2027-01-01");
    }

    #[test]
    fn days_and_times_are_told_for_people() {
        for (value, expected) in [
            ("20261228T1900", "2026-12-28 19:00"),
            ("20261228", "2026-12-28"),
            ("20261328", "20261328"),
            ("soon", "soon"),
            ("20261228T\u{e4}\u{e4}", "2026-12-28"),
        ] {
            assert_eq!(when(value, &[]), expected);
        }
        for (day, before) in [
            ("20270101", Some("2026-12-31")),
            ("20280301", Some("2028-02-29")),
            ("21000301", Some("2100-02-28")),
            ("20261231", Some("2026-12-30")),
            ("20261231T100000", None),
        ] {
            assert_eq!(day_before(day).as_deref(), before, "{day}");
        }
    }
}
