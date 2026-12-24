//! Turning a harness's output into events. One module per output format, each with fixtures that
//! were recorded from the real tool where it is installed.

mod claude;
mod codex;
mod gemini;
mod opencode;
mod pi;

use super::OutputFormat;
use super::text::TextDecoder;
use crate::types::one_line;
use crate::{ChatEvent, Completion, StopReason, ToolActivity, ToolStatus, Usage};
use serde_json::Value;

/// The longest line accepted. Tool results, which can be large, are part of some streams.
const MAX_LINE: usize = 64 * 1024 * 1024;

/// Reads one JSON object per line.
trait JsonParser: Send {
    fn line(&mut self, value: &Value, out: &mut Output);
}

/// What was understood so far.
#[derive(Default)]
pub(super) struct Output {
    events: Vec<ChatEvent>,
    has_text: bool,
    has_thinking: bool,
    /// The next text starts a new paragraph.
    text_break: bool,
    thinking_break: bool,
    /// The model that answers.
    model: Option<String>,
    stop: Option<StopReason>,
    /// What went wrong. May be taken back if the harness tries again.
    error: Option<String>,
    /// Nothing but the exit follows.
    is_final: bool,
}

impl Output {
    /// Start a new block of text. Harnesses write several messages, which must not run together.
    fn begin_text(&mut self) {
        self.text_break = self.has_text;
    }

    fn text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if std::mem::take(&mut self.text_break) {
            self.events.push(ChatEvent::TextDelta("\n\n".to_owned()));
        }
        self.has_text = true;
        self.events.push(ChatEvent::TextDelta(text.to_owned()));
    }

    fn begin_thinking(&mut self) {
        self.thinking_break = self.has_thinking;
    }

    fn thinking(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if std::mem::take(&mut self.thinking_break) {
            self.events
                .push(ChatEvent::ThinkingDelta("\n\n".to_owned()));
        }
        self.has_thinking = true;
        self.events.push(ChatEvent::ThinkingDelta(text.to_owned()));
    }

    fn tool(&mut self, id: &str, name: &str, detail: String, status: ToolStatus) {
        self.events.push(ChatEvent::ToolActivity(ToolActivity {
            id: id.to_owned(),
            name: name.to_owned(),
            detail,
            status,
        }));
    }

    fn usage(&mut self, usage: Usage) {
        // Failed attempts are reported with zeros.
        if usage != Usage::default() {
            self.events.push(ChatEvent::Usage(usage));
        }
    }

    fn fail(&mut self, message: &str) {
        let message = message.trim();
        self.error = Some(if message.is_empty() {
            "it gave no reason".to_owned()
        } else {
            message.to_owned()
        });
    }
}

/// How the output ended.
#[derive(Debug)]
pub(super) enum Ending {
    /// With an answer.
    Answer(Completion),
    /// The harness reported this error.
    Error(String),
    /// There was no answer at all.
    Nothing,
}

/// Reads the standard output of a harness.
pub(super) struct Parser {
    out: Output,
    format: Format,
}

enum Format {
    Text {
        decoder: TextDecoder,
        /// Whitespace that is only sent when more text follows.
        held: String,
    },
    Json {
        line: Vec<u8>,
        parser: Box<dyn JsonParser>,
    },
}

impl Parser {
    pub(super) fn new(format: OutputFormat) -> Self {
        let json = |parser: Box<dyn JsonParser>| Format::Json {
            line: Vec::new(),
            parser,
        };
        let format = match format {
            OutputFormat::Text => Format::Text {
                decoder: TextDecoder::default(),
                held: String::new(),
            },
            OutputFormat::Claude => json(Box::<claude::Claude>::default()),
            OutputFormat::Codex => json(Box::<codex::Codex>::default()),
            OutputFormat::Pi => json(Box::<pi::Pi>::default()),
            OutputFormat::OpenCode => json(Box::<opencode::OpenCode>::default()),
            OutputFormat::Gemini => json(Box::<gemini::Gemini>::default()),
        };
        Self {
            out: Output::default(),
            format,
        }
    }

    /// Add output and return the events in it.
    pub(super) fn feed(&mut self, chunk: &[u8]) -> Vec<ChatEvent> {
        match &mut self.format {
            Format::Text { decoder, held } => {
                held.push_str(&decoder.feed(chunk));
                let mut end = held.trim_end().len();
                if !self.out.has_text {
                    let start = held.len() - held.trim_start().len();
                    held.drain(..start);
                    end = held.trim_end().len();
                }
                let text: String = held.drain(..end).collect();
                self.out.text(&text);
            }
            Format::Json { line, parser } => {
                let mut rest = chunk;
                while let Some(end) = rest.iter().position(|&byte| byte == b'\n') {
                    line.extend_from_slice(&rest[..end]);
                    rest = &rest[end + 1..];
                    read_line(line, parser.as_mut(), &mut self.out);
                    line.clear();
                }
                line.extend_from_slice(rest);
                if line.len() > MAX_LINE {
                    line.clear();
                    self.out.fail("a line of its output is too long");
                    self.out.is_final = true;
                }
            }
        }
        std::mem::take(&mut self.out.events)
    }

    /// Whether the harness said its last word.
    pub(super) fn is_final(&self) -> bool {
        self.out.is_final
    }

    /// The output is over.
    pub(super) fn finish(mut self) -> (Vec<ChatEvent>, Ending) {
        if let Format::Json { line, parser } = &mut self.format {
            read_line(line, parser.as_mut(), &mut self.out);
        }
        let out = self.out;
        let ending = match out.error {
            Some(error) => Ending::Error(error),
            None if out.has_text || out.stop.is_some() => Ending::Answer(Completion {
                stop: out.stop.unwrap_or(StopReason::EndTurn),
                model: out.model,
            }),
            None => Ending::Nothing,
        };
        (out.events, ending)
    }
}

fn read_line(line: &[u8], parser: &mut dyn JsonParser, out: &mut Output) {
    let line = line.trim_ascii();
    if line.is_empty() {
        return;
    }
    match serde_json::from_slice::<Value>(line) {
        Ok(value) => parser.line(&value, out),
        // Plugins and wrappers print notes in between. The text may be private, so log its size.
        Err(_) => log::debug!("skipping {} bytes of output that is not JSON", line.len()),
    }
}

/// What a tool call is about, from its arguments: the most telling one, on one line.
fn tool_detail(input: &Value) -> String {
    const MAX: usize = 120;
    const TELLING: [&str; 11] = [
        "command",
        "cmd",
        "file_path",
        "filePath",
        "path",
        "pattern",
        "query",
        "url",
        "description",
        "prompt",
        "name",
    ];
    let Some(object) = input.as_object() else {
        return one_line(input.as_str().unwrap_or_default(), MAX);
    };
    let text = TELLING.iter().find_map(|key| match object.get(*key)? {
        Value::String(text) => Some(text.clone()),
        Value::Array(words) => {
            let words: Vec<_> = words.iter().filter_map(Value::as_str).collect();
            Some(words.join(" "))
        }
        _ => None,
    });
    match text {
        Some(text) => one_line(&text, MAX),
        None if object.is_empty() => String::new(),
        None => one_line(&input.to_string(), MAX),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Everything a transcript turns into, with deltas joined.
    #[derive(Debug, Default)]
    pub(super) struct Parsed {
        pub text: String,
        pub thinking: String,
        /// `name|detail|status`
        pub tools: Vec<String>,
        pub usage: Option<Usage>,
        pub deltas: usize,
    }

    pub(super) fn parse(format: OutputFormat, transcript: &str) -> (Parsed, Ending) {
        parse_chunks(format, transcript, transcript.len())
    }

    fn parse_chunks(format: OutputFormat, transcript: &str, size: usize) -> (Parsed, Ending) {
        let mut parser = Parser::new(format);
        let mut events = Vec::new();
        for chunk in transcript.as_bytes().chunks(size) {
            events.extend(parser.feed(chunk));
        }
        let (rest, ending) = parser.finish();
        events.extend(rest);
        let mut parsed = Parsed::default();
        for event in events {
            match event {
                ChatEvent::TextDelta(text) => {
                    parsed.text += &text;
                    parsed.deltas += 1;
                }
                ChatEvent::ThinkingDelta(text) => parsed.thinking += &text,
                ChatEvent::ToolActivity(tool) => {
                    let line = format!("{}|{}|{:?}", tool.name, tool.detail, tool.status);
                    parsed.tools.push(line);
                }
                ChatEvent::Usage(usage) => parsed.usage = Some(usage),
                other => panic!("{other:?}"),
            }
        }
        (parsed, ending)
    }

    pub(super) fn answer(ending: Ending) -> Completion {
        match ending {
            Ending::Answer(completion) => completion,
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn error(ending: Ending) -> String {
        match ending {
            Ending::Error(error) => error,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn plain_text_is_trimmed() {
        let transcript = "\n  \u{1b}[1mHello\u{1b}[0m, wörld.\n\nBye.  \n\n";
        for size in 1..transcript.len() {
            let (parsed, ending) = parse_chunks(OutputFormat::Text, transcript, size);
            assert_eq!(parsed.text, "Hello, wörld.\n\nBye.");
            assert_eq!(answer(ending).stop, StopReason::EndTurn);
        }
        assert!(matches!(
            parse(OutputFormat::Text, " \n").1,
            Ending::Nothing
        ));
    }

    #[test]
    fn json_lines_may_be_split_anywhere() {
        let transcript = include_str!("../../../tests/fixtures/claude_tool.jsonl");
        let (whole, _) = parse(OutputFormat::Claude, transcript);
        for size in [1, 7, 100, 4096] {
            let (parsed, _) = parse_chunks(OutputFormat::Claude, transcript, size);
            assert_eq!(parsed.text, whole.text);
            assert_eq!(parsed.tools, whole.tools);
        }
        let noisy = format!("Warning: something\n\n{transcript}");
        assert_eq!(parse(OutputFormat::Claude, &noisy).0.text, whole.text);
    }

    #[test]
    fn details_pick_the_telling_argument() {
        let detail = |text: &str| tool_detail(&serde_json::from_str(text).unwrap());
        assert_eq!(detail(r#"{"timeout":3,"command":"ls\n -l"}"#), "ls -l");
        assert_eq!(detail(r#"{"command":["git","log"]}"#), "git log");
        assert_eq!(detail(r#"{"x":1}"#), r#"{"x":1}"#);
        assert_eq!(detail("{}"), "");
        assert_eq!(detail("null"), "");
    }
}
