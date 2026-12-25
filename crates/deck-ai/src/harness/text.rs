//! Cleaning up what terminal programs print.

/// Turns chunks of bytes into text without terminal control sequences.
///
/// Characters and sequences may be split between chunks.
#[derive(Default)]
pub(crate) struct TextDecoder {
    bytes: Vec<u8>,
    escape: Escape,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Escape {
    #[default]
    None,
    /// After ESC.
    Start,
    /// Inside `ESC [ ...`, until a final byte.
    Csi,
    /// Inside `ESC ] ...` and similar, until BEL or `ESC \`.
    String,
    /// After ESC inside such a string.
    StringEnd,
}

impl TextDecoder {
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> String {
        self.bytes.extend_from_slice(chunk);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.bytes) {
                Ok(text) => {
                    clean(text, &mut self.escape, &mut out);
                    self.bytes.clear();
                    return out;
                }
                Err(error) => {
                    let (valid, rest) = self.bytes.split_at(error.valid_up_to());
                    clean(
                        std::str::from_utf8(valid).unwrap_or_default(),
                        &mut self.escape,
                        &mut out,
                    );
                    let Some(bad) = error.error_len() else {
                        // The start of a character whose end is still to come.
                        self.bytes = rest.to_vec();
                        return out;
                    };
                    out.push(char::REPLACEMENT_CHARACTER);
                    self.bytes = rest[bad..].to_vec();
                }
            }
        }
    }
}

fn clean(text: &str, escape: &mut Escape, out: &mut String) {
    for c in text.chars() {
        *escape = match (*escape, c) {
            (Escape::None, '\u{1b}') => Escape::Start,
            (Escape::None, c) => {
                if !c.is_control() || matches!(c, '\n' | '\t') {
                    out.push(c);
                }
                Escape::None
            }
            (Escape::Start, '[') => Escape::Csi,
            (Escape::Start, ']' | 'P' | 'X' | '^' | '_') => Escape::String,
            // `ESC ( B` and the like have one more byte.
            (Escape::Start, ' '..='/') => Escape::Start,
            (Escape::Start, _) => Escape::None,
            (Escape::Csi, '\u{40}'..='\u{7e}') => Escape::None,
            (Escape::Csi, _) => Escape::Csi,
            (Escape::String, '\u{7}') => Escape::None,
            (Escape::String, '\u{1b}') => Escape::StringEnd,
            (Escape::String, _) => Escape::String,
            (Escape::StringEnd, '\\') => Escape::None,
            (Escape::StringEnd, _) => Escape::String,
        };
    }
}

/// The end of a program's error output: the last few lines that say something.
pub(crate) fn error_summary(stderr: &[u8]) -> String {
    // Spinners redraw one line by going back to its start; every redraw becomes a line of its own.
    let text = String::from_utf8_lossy(stderr)
        .replace("\u{1b}[1G", "\n")
        .replace('\r', "\n");
    let text = TextDecoder::default().feed(text.as_bytes());
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let is_error = |line: &&&str| line.to_lowercase().starts_with("error");
    // A line that calls itself an error beats the noise around it.
    let start = match lines.iter().rev().find(is_error) {
        Some(found) => lines.iter().rposition(|line| line == found).unwrap_or(0),
        None => lines.len().saturating_sub(4),
    };
    let summary: Vec<&str> = lines[start..].iter().take(4).copied().collect();
    summary.join("\n").chars().take(1000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_sequences_in_any_chunking() {
        let text = "\u{1b}[?25l\u{1b}[1;31mré\u{1b}[0md\u{1b}]0;title\u{7}\r\n\u{1b}]8;;http://x\u{1b}\\ok\u{1b}(B!\u{8} 😀";
        for size in 1..text.len() {
            let mut decoder = TextDecoder::default();
            let out: String = text
                .as_bytes()
                .chunks(size)
                .map(|c| decoder.feed(c))
                .collect();
            assert_eq!(out, "réd\nok! 😀", "chunks of {size}");
        }
        assert_eq!(TextDecoder::default().feed(b"a\xffb"), "a\u{fffd}b");
    }

    #[test]
    fn summaries_skip_noise() {
        let ollama = "\u{1b}[?2026h\u{1b}[1Gpulling manifest ⠋ \u{1b}[K\u{1b}[1Gpulling manifest \u{1b}[K\nError: pull model manifest: file does not exist\n";
        assert_eq!(
            error_summary(ollama.as_bytes()),
            "Error: pull model manifest: file does not exist"
        );
        assert_eq!(error_summary(b"a\nb\nc\nd\n\ne\n"), "b\nc\nd\ne");
        assert_eq!(error_summary(b""), "");
    }
}
