//! A parser for `text/event-stream`, fed with whatever chunks the socket delivers.

use crate::AiError;

/// The longest event accepted. Real ones are a few kilobytes.
const MAX_EVENT: usize = 16 * 1024 * 1024;

/// One server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SseEvent {
    /// The `event:` field, or an empty string.
    pub name: String,
    /// The `data:` lines, joined with newlines.
    pub data: String,
}

#[derive(Default)]
pub(crate) struct SseParser {
    line: Vec<u8>,
    name: String,
    data: Option<String>,
    after_cr: bool,
    not_first: bool,
}

impl SseParser {
    /// Add bytes and return the events they complete.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, AiError> {
        let mut events = Vec::new();
        for &byte in bytes {
            // A line ends with \n, \r or \r\n.
            let after_cr = std::mem::replace(&mut self.after_cr, byte == b'\r');
            match byte {
                b'\n' if after_cr => {}
                b'\n' | b'\r' => events.extend(self.end_line()),
                _ => self.line.push(byte),
            }
        }
        if self.line.len() + self.data.as_ref().map_or(0, String::len) > MAX_EVENT {
            return Err(AiError::Protocol("an event is too long".to_owned()));
        }
        Ok(events)
    }

    /// The input is over. Servers that forget the last blank line still get their event delivered.
    pub(crate) fn finish(&mut self) -> Option<SseEvent> {
        let last = if self.line.is_empty() {
            None
        } else {
            self.end_line()
        };
        last.or_else(|| self.end_line())
    }

    fn end_line(&mut self) -> Option<SseEvent> {
        let line = std::mem::take(&mut self.line);
        let line = String::from_utf8_lossy(&line);
        let mut line = line.as_ref();
        if !std::mem::replace(&mut self.not_first, true) {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        if line.is_empty() {
            let name = std::mem::take(&mut self.name);
            return self.data.take().map(|data| SseEvent { name, data });
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.name = value.to_owned(),
            "data" => match &mut self.data {
                Some(data) => {
                    data.push('\n');
                    data.push_str(value);
                }
                None => self.data = Some(value.to_owned()),
            },
            // Comments (an empty field), `id`, `retry`, and unknown fields.
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(name: &str, data: &str) -> SseEvent {
        SseEvent {
            name: name.into(),
            data: data.into(),
        }
    }

    #[test]
    fn any_chunking_gives_the_same_events() {
        let text = "\u{feff}: hello\r\nevent: a\r\ndata: one\r\ndata:two é\r\n\r\ndata: x\n\nevent: empty\n\ndata\r\rdata: last";
        let expected = [
            event("a", "one\ntwo é"),
            event("", "x"),
            event("", ""),
            event("", "last"),
        ];
        for size in 1..text.len() {
            let mut parser = SseParser::default();
            let mut events = Vec::new();
            for chunk in text.as_bytes().chunks(size) {
                events.extend(parser.feed(chunk).unwrap());
            }
            events.extend(parser.finish());
            assert_eq!(events, expected, "chunks of {size}");
        }
    }

    #[test]
    fn endless_events_are_refused() {
        let mut parser = SseParser::default();
        let chunk = vec![b'x'; MAX_EVENT / 2 + 1];
        assert!(parser.feed(&chunk).is_ok());
        assert!(parser.feed(&chunk).is_err());
    }
}
