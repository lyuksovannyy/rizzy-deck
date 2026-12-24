//! Requests, events and descriptions shared by every backend.

use crate::AiError;
use serde::{Deserialize, Serialize};

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// The person using the deck.
    User,
    /// The model.
    Assistant,
}

/// One message of a chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Who wrote it.
    pub role: Role,
    /// The text, usually Markdown.
    pub content: String,
}

impl Message {
    /// A message from the user.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
        }
    }

    /// A message from the model.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
        }
    }
}

/// What to ask a backend.
///
/// Only `messages` is needed; everything else falls back to the settings. A value the backend has
/// no way to honor is left out of the request, see [`Capabilities`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatRequest {
    /// The conversation so far. The last message must be from the user.
    pub messages: Vec<Message>,
    /// Instructions for the model.
    pub system: Option<String>,
    /// The model. `None` uses the provider's.
    pub model: Option<String>,
    /// The longest answer, in tokens, thinking included.
    pub max_tokens: Option<u32>,
    /// The sampling temperature.
    pub temperature: Option<f32>,
}

impl ChatRequest {
    /// A request with one user message.
    pub fn ask(prompt: impl Into<String>) -> Self {
        Self::new(vec![Message::user(prompt)])
    }

    /// A request that continues a conversation.
    pub fn new(messages: Vec<Message>) -> Self {
        Self {
            messages,
            ..Self::default()
        }
    }

    /// Set the instructions.
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    /// Set the model.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Limit the length of the answer.
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// Set the sampling temperature.
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Reject what no backend accepts.
    pub(crate) fn validate(&self) -> Result<(), AiError> {
        let bad = |reason: &str| Err(AiError::InvalidRequest(reason.to_owned()));
        match self.messages.last() {
            None => return bad("there is no message"),
            Some(last) if last.role != Role::User => {
                return bad("the last message must be from the user");
            }
            Some(_) => {}
        }
        if self.messages[0].role != Role::User {
            return bad("the first message must be from the user");
        }
        if self.messages.iter().any(|m| m.content.trim().is_empty()) {
            return bad("a message is empty");
        }
        if self.max_tokens == Some(0) {
            return bad("max_tokens must be at least 1");
        }
        if self.temperature.is_some_and(|t| !(0.0..=2.0).contains(&t)) {
            return bad("the temperature must be between 0 and 2");
        }
        Ok(())
    }

    /// The model, unless it is blank.
    pub(crate) fn model(&self) -> Option<&str> {
        self.model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
    }

    /// The instructions, unless they are blank.
    pub(crate) fn system(&self) -> Option<&str> {
        self.system
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// One step of an answer.
///
/// A stream is any number of deltas, notes and usage reports, then exactly one [`Done`](Self::Done)
/// or [`Error`](Self::Error), which is the last event.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    /// More of the answer.
    TextDelta(String),
    /// More of the model's reasoning, or a progress note of a harness.
    ThinkingDelta(String),
    /// A harness used one of its tools.
    ToolActivity(ToolActivity),
    /// Tokens used so far. Each report replaces the one before.
    Usage(Usage),
    /// The answer is complete.
    Done(Completion),
    /// The answer failed. Text that already arrived stays valid but is incomplete.
    Error(AiError),
}

/// Where a tool call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolStatus {
    /// It began.
    Started,
    /// It ended.
    Finished,
    /// It ended with an error or was denied.
    Failed,
}

/// A note about a tool a harness ran by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolActivity {
    /// Identifies the call: `Started` and `Finished` of one call share it. May be empty.
    pub id: String,
    /// The tool, such as `Read` or `command`. Empty in a `Finished` whose start named it.
    pub name: String,
    /// What it works on: a command, a path, a query. One line, shortened.
    pub detail: String,
    /// Where the call is.
    pub status: ToolStatus,
}

/// Tokens and cost of one answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Tokens read, cached ones included.
    pub input_tokens: u64,
    /// Tokens written, thinking included.
    pub output_tokens: u64,
    /// The part of `input_tokens` that came from the provider's cache.
    pub cached_tokens: u64,
    /// The price in US dollars, if the backend reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// Why the model stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// The answer is finished.
    EndTurn,
    /// The token limit was reached; the answer is cut off.
    MaxTokens,
    /// The model or a safety filter declined. Holds the explanation, if there is one.
    Refusal(Option<String>),
    /// Something else, in the backend's words.
    Other(String),
}

/// The end of a successful answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// Why the model stopped.
    pub stop: StopReason,
    /// The model that answered, if the backend says so.
    pub model: Option<String>,
}

/// What a provider can honor and report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// [`ChatRequest::max_tokens`] is used.
    pub max_tokens: bool,
    /// [`ChatRequest::temperature`] is used.
    pub temperature: bool,
    /// May send [`ChatEvent::ToolActivity`].
    pub tools: bool,
    /// The answer arrives word by word rather than in whole paragraphs.
    pub streams_words: bool,
}

/// A model a provider offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// What to put into [`ChatRequest::model`](field@ChatRequest::model).
    pub id: String,
    /// The name to show. The same as `id` if there is no better one.
    pub name: String,
}

impl ModelInfo {
    pub(crate) fn new(id: impl Into<String>, name: Option<&str>) -> Self {
        let id = id.into();
        Self {
            name: name.unwrap_or(&id).to_owned(),
            id,
        }
    }
}

/// Collapse whitespace and cut to `max` characters, for one-line labels.
pub(crate) fn one_line(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        let extra = usize::from(count > 0);
        let len = word.chars().count();
        if count + extra + len > max {
            if count + extra < max {
                if extra > 0 {
                    out.push(' ');
                }
                // One place is for the ellipsis.
                out.extend(word.chars().take(max - count - extra - 1));
            }
            while out.ends_with(' ') {
                out.pop();
            }
            out.push('…');
            return out;
        }
        if extra > 0 {
            out.push(' ');
        }
        out.push_str(word);
        count += extra + len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_shortens() {
        assert_eq!(one_line("  a\n b  ", 10), "a b");
        assert_eq!(one_line("hello world", 8), "hello w…");
        assert_eq!(one_line("abcdefghij", 5), "abcd…");
        assert_eq!(one_line("abcde", 5), "abcde");
        assert_eq!(one_line("abcde f", 5), "abcde…");
        assert_eq!(one_line("äöüß", 3), "äö…");
    }

    #[test]
    fn requests_are_checked() {
        assert!(ChatRequest::ask("hi").validate().is_ok());
        assert!(ChatRequest::ask("  ").validate().is_err());
        assert!(ChatRequest::default().validate().is_err());
        assert!(
            ChatRequest::ask("hi")
                .with_max_tokens(0)
                .validate()
                .is_err()
        );
        assert!(
            ChatRequest::ask("hi")
                .with_temperature(f32::NAN)
                .validate()
                .is_err()
        );
        let prefill = vec![Message::user("hi"), Message::assistant("I")];
        assert!(ChatRequest::new(prefill).validate().is_err());
    }
}
